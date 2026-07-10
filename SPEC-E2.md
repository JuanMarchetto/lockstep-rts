# SPEC E2 — the `lockstep` crate

Extract the deterministic lockstep session layer into a standalone, game-agnostic crate. The game (sim-core) is the first consumer; crates.io is the second. The crate never depends on sim-core.

## Scope

In: turn scheduling, input delay, a wire protocol, a transport trait, hash cross-checking, desync detection, an in-memory pair transport for tests.

Out (YAGNI until a consumer needs them): reconnection, host migration, spectators, lag compensation, more than one remote peer per session (the scheduler is N-player; the E2 session handshake is 1v1).

## Model

- The game simulates in fixed **ticks**. The session groups ticks into **turns** of `ticks_per_turn` (default 2 at 20 Hz → 10 input rounds/s).
- A player's input for a turn is an **opaque byte string** (possibly empty). The game owns encoding/decoding; the crate schedules and moves bytes. Determinism duties stay with the game: same inputs at same ticks ⇒ same state.
- Input submitted during turn `T` is scheduled for turn `T + input_delay` (default 2 turns → 200 ms of network budget). Turns `0..input_delay` are pre-filled empty for every player, so both peers start unblocked.
- **Anti-deadlock rule**: the input for turn `T + input_delay` is sent at the moment turn `T` steps. Peers therefore never wait on each other to *send*; maximum skew between peers is `input_delay` turns.
- A turn steps only when every player's input for it is present. Within a turn, the game applies command batches ordered by player id at the turn's first tick.

## API shape

```rust
pub type PlayerId = u8;

pub struct TurnConfig {
    pub ticks_per_turn: u32, // default 2
    pub input_delay: u32,    // turns, default 2
    pub hash_period: u32,    // ticks between hash reports, default 20
}

pub struct SessionConfig {
    pub local_player: PlayerId,
    pub n_players: u8, // E2 sessions are 1v1; the scheduler itself is N-player
    pub turn: TurnConfig,
    pub app_version: u16,  // compared against the remote Start
    pub content_hash: u64,
}

pub trait Transport {
    fn send(&mut self, msg: &[u8]);          // reliable, ordered, broadcast
    fn poll(&mut self) -> Option<Vec<u8>>;   // next received message
}
// Contract: implementations buffer sends until the link is up, and surface
// a detected disconnect as a synthetic Bye frame from poll(). The session
// itself owns no clock and no socket state.

pub struct Session<T: Transport> { /* scheduler + transport + hash table */ }

impl<T: Transport> Session<T> {
    pub fn new(cfg: SessionConfig, transport: T) -> Session<T>;
    pub fn start_local(&mut self, seed: u64);               // host side
    pub fn submit_local(&mut self, bytes: &[u8]) -> bool;   // accumulate until next step; false if over MAX_PAYLOAD
    pub fn pump(&mut self);                             // drain transport into tables
    pub fn try_step(&mut self) -> Option<TurnInputs>;   // Some ⇒ execute one turn
    pub fn report_hash(&mut self, tick: u32, hash: u64);
    pub fn leave(&mut self);                               // announce departure (idempotent)
    pub fn drain_events(&mut self) -> Vec<Event>;
    pub fn next_turn(&self) -> u32;
    pub fn config(&self) -> SessionConfig;
}

pub enum Event {
    Started { seed: u64 },
    Stalled { turn: u32, waiting_on: PlayerId },   // edge-triggered per blocking (turn, player)
    Desync { tick: u32, ours: u64, theirs: u64 },
    VersionMismatch { ours: (u16, u64), theirs: (u16, u64) },
    ConfigMismatch { field: &'static str, ours: u32, theirs: u32 },
    ProtocolViolation { reason: &'static str },
    PeerLeft { player: PlayerId },
}
```

`SessionConfig` is programmer input, not wire input: `Session::new` asserts `n_players ≥ 2`, `local_player < n_players`, `1 ≤ input_delay < MAX_AHEAD`, `ticks_per_turn ≥ 1`, `hash_period ≥ 1`. Each violation otherwise deadlocks or panics later — `input_delay = 0` makes turn 0 wait on input it can only send by stepping turn 0.

`TurnInputs` carries the turn number and `(PlayerId, Vec<u8>)` pairs sorted by player id. The transport contract is reliable + ordered (WebRTC reliable datachannel, TCP, or the in-memory test pair); the protocol still tolerates duplicates and never panics on garbage.

## Wire protocol (little-endian, strict decode)

```
tag u8:
  0 Input      { player u8, turn u32, len u16, payload [len]u8 }
  1 HashReport { player u8, tick u32, hash u64 }
  2 Start      { protocol u16, player u8, seed u64, app_version u16, content_hash u64,
                 n_players u8, ticks_per_turn u32, input_delay u32, hash_period u32 }
  3 Bye        { player u8 }
```

The transport is message-oriented (one `send` = one frame); stream transports must add their own framing before this layer.

Rules, mirroring the replay format discipline:

- Decode of untrusted bytes returns typed errors, never panics (property-tested: arbitrary bytes, mutated valid frames).
- Bounds: `len ≤ 16 KiB`, `turn ≤ MAX_TURN` (2^30 — a session lifetime bound: years of play). The scheduler additionally accepts inputs at most `MAX_AHEAD` (256) turns past the pending turn, bounding table memory against a hostile or runaway sender. Violations surface as `ProtocolViolation`, the frame is dropped.
- Every frame's `player` must be a valid id below `n_players` and never the local id (peers only speak for themselves); otherwise `ProtocolViolation`.
- Duplicate `Input` for a `(player, turn)` already stored: identical payload is ignored, different payload is a `ProtocolViolation`. Redeliveries for already-stepped turns are silently dropped.
- `HashReport.tick` must be a multiple of `hash_period`; anything else is a `ProtocolViolation` (keeps the cross-check table honest).

## Start handshake

- **The peer with `local_player == 0` hosts.** `start_local` on any other session is a `ProtocolViolation` no-op. `Start` frames must carry `player == 0`; a `Start` arriving at the host is a `ProtocolViolation` ("both peers claimed host").
- A session is **idle** until started: `try_step` returns `None` and nothing is sent. `Input`/`HashReport` received while idle are `ProtocolViolation`s (an honest host's `Start` precedes everything on an ordered transport).
- The guest validates `app_version`/`content_hash` (mismatch → `VersionMismatch`) and `n_players`/`ticks_per_turn`/`input_delay`/`hash_period` (mismatch → `ConfigMismatch` naming the field). On either refusal the guest sends `Bye` — the host sees `PeerLeft` instead of stalling undiagnosed — and never steps.
- A repeated `Start` identical to the accepted one is ignored; one differing in any field is a `ProtocolViolation` (the first stands).
- There is no start timeout in the crate (it owns no clock); the consumer times out on the absence of `Started`.

## Desync detection

The game calls `report_hash(tick, state_hash)` every `hash_period` ticks. The session broadcasts the report and stores the peer's. First tick where both sides reported and the hashes differ → `Event::Desync` once; the session keeps stepping (the consumer decides whether to halt — the demo client shows a banner and freezes).

Hash reports are bounded: the table retains the most recent 64 unmatched reports per side; older unmatched entries are discarded oldest-first.

## Gate G3 — lockstep conformance

Two `Session`s joined by an in-memory pair transport with an arbitrary (proptest-driven) delivery schedule, each driving its own `Sim` with the scripted bots, must produce a per-tick state-hash stream identical to a single directly-ticked `Sim` over the same seed and bot pair — for the full match. The integration test lives in `sim-runner/tests/` (the crate itself stays sim-free).

## Crate layout

```
lockstep/
  src/lib.rs      # crate docs, re-exports
  src/turn.rs     # TurnConfig, TurnScheduler (pure, transport-free)
  src/wire.rs     # Msg encode/decode + bounds
  src/session.rs  # Session, Event, Transport, PairTransport (test helper, pub)
```

`#![forbid(unsafe_code)]`, `#![deny(clippy::float_arithmetic)]`, no non-dev dependencies.

## Test plan (TDD order)

1. `turn.rs`: readiness (steps only with all inputs), delay arithmetic, pre-filled early turns, duplicate handling, stall reporting.
2. `wire.rs`: roundtrip identity (property), arbitrary/mutated bytes never panic, bounds enforced.
3. `session.rs`: pair over in-memory transport — start handshake, version mismatch refusal, pipelined stepping under arbitrary interleavings (proptest), desync event on injected hash divergence, no self-deadlock.
4. Gate G3 integration in `sim-runner/tests/lockstep_match.rs`.
