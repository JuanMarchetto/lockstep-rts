# lockstep-rts

A **deterministic lockstep RTS engine in Rust + WASM**, demonstrated by an original real-time strategy game that runs instantly in the browser — no install, no account. Game name: TBD.

## Project framing

The narrative order is fixed:

1. **The claim**: a deterministic lockstep multiplayer RTS engine in Rust/WASM — checksum-verified replays, matches-as-URLs, netcode with pluggable transports.
2. **The evidence**: an original classic-style RTS (villager economy, age progression, unit counter triangle) running in your browser tab.
3. **The distribution**: technical writeups + a standalone `lockstep` crate on crates.io — no mature crate covers deterministic lockstep for WASM today.

The game is the engine's demo, never the other way around.

## The differentiating property: a match is a URL

With a deterministic sim, a replay = seed + input log = a few KB. Everything below falls out for free:

- A finished match is already a few-KB replay file (seed + inputs, hash-verified).
- Roadmap: matches as shareable links, scrubbing to any timestamp, live spectating by URL.
- No deep RTS ships this; desktop games can't copy it.

Marginal cost ~zero: the determinism that lockstep already requires provides it.

## Status (2026-07-17)

**Gate G1 closed**: identical `state_hash` tick by tick across native x86, wasmtime, Chrome, Firefox and Safari (CI matrix, all green).

**E1 playable slice** (SPEC-E1.md): procedural symmetric maps, flow-field pathfinding (400 units at 0.2 ms/tick — Gate G2 met 12x over), villager economy, armor-class combat with the counter triangle, attack-move, age-up research, per-player fog of war, scripted AI bots, and a playable client versus the bot. The flagship golden is a complete 28,000-tick bot-vs-bot match — 55 KB replay, hash-verified across all five environments.

**E2 — the `lockstep` crate** (SPEC-E2.md): game-agnostic session layer — turn scheduling with input delay, strict wire protocol, pluggable `Transport`, hash cross-checking with desync events. **Gate G3 closed**: the full bot-vs-bot match driven through two sessions over a jittered transport reproduces the direct sim's hash stream tick for tick.

**E3 — browser 1v1** (SPEC-E3.md): two browsers (or native builds) play the same match through a WebSocket room relay (`relay` crate, `?room=` URLs); the transport is a plug — WebRTC is a swap, not a redesign. Verified live: two headless tabs, one relay, continuous cross-checked hashes, no desync.

**E4 — economic and defensive depth** (SPEC-E4.md): farms (renewable food, so long matches no longer starve on finite berries) and garrison (units shelter in the town center or towers; an occupied town center fires back). Both reuse the existing resource and combat paths, each with its own SIM_VERSION bump and regenerated golden.

**E5 — match resolution** (SPEC-E5.md): army massing, crowd pathing and transient garrison, so bot-vs-bot matches end decisively. **E6 (partial)**: buildable walls (villager hotkey G); gates remain a draft in SPEC-E6.md. Current `SIM_VERSION`: 14.

207 tests (plus 6 release-gated). Client polish: function-readable art (each unit carries its weapon), wheel zoom, hover tooltips, a clickable command panel, difficulty levels (`?bot=easy|hard`), and fresh random maps per solo game (`?seed=N` pins one). Pending: art identity (G-arte gate), audio, larger-army chokepoint pathing.

## Workspace

| Crate | Role |
|---|---|
| `fxmath` | Fixed-point vector math (I16F16, integer-exact magnitudes) |
| `pathing` | Nav grid, bucket-queue Dijkstra integration fields, flow fields, steering separation |
| `sim-data` | All balance as RON data: units, buildings (incl. farms, garrison), game rules |
| `sim-core` | Pure deterministic simulation: terrain, entities, economy, combat, fog, garrison, replay format |
| `bots` | Scripted AI reading the player-visible state, emitting regular commands |
| `sim-runner` | Headless CLI (`record` / `run` / `verify`), compiles to native and wasm32-wasip1 |
| `lockstep` | Deterministic lockstep sessions: turns, input delay, wire protocol, desync detection |
| `net` | WebSocket relay transport: tungstenite natively, a miniquad JS shim on wasm |
| `relay` | Dev room relay: pairs two peers per room, forwards frames verbatim |
| `client` | Playable macroquad client: vs-bot or 1v1 via `--room` / `?room=` |

## Documentation

| File | Content |
|---|---|
| `SPEC-E0.md` | E0: fixed-point types, replay format, state hash, CI matrix |
| `SPEC-E1.md` | E1: terrain, pathing, economy, combat, fog, bots, client |
| `SPEC-E2.md` | E2: the lockstep crate — turns, wire protocol, Gate G3 |
| `SPEC-E3.md` | E3: browser 1v1 over the WebSocket room relay |
| `SPEC-E4.md` | E4: farms and garrison |
| `SPEC-E5.md` | E5: match resolution — massing, crowd pathing, transient garrison |
| `SPEC-E6.md` | E6 (draft): walls and gates — walls shipped, gates pending |

Product/strategy design documents are maintained privately; technical specs are published per stage as they are implemented.

## Playing

```
cargo run -p client --release                          # vs bot, fresh random map
cargo run -p client --release -- --bot hard --seed 7   # pick difficulty and pin the map
```

1v1 over the relay:

```
cargo run -p relay --release                 # ws://127.0.0.1:9345
cargo run -p client --release -- --room a1   # player 1
cargo run -p client --release -- --room a1   # player 2
```

For browsers: serve `dist/` and open `http://localhost:PORT/` (add `?room=a1` in two tabs for 1v1, `?bot=hard`, `?seed=N`).

## Next actions

1. Writeup #1 ("same replay, same hash, every browser") with the green CI matrix as evidence.
2. Art identity decision (G-arte gate), then client polish.
3. Publish `lockstep` to crates.io once the API survives a second consumer.
4. WebRTC datachannel transport (swap behind the same `Transport` trait).

## License

Dual-licensed under MIT or Apache-2.0, at your option. See LICENSE-MIT and LICENSE-APACHE.
