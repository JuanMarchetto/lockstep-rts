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

- Every match is a shareable link.
- Scrub to any timestamp of any replay.
- Live spectating by URL, no account.
- No deep RTS has this; desktop games can't copy it.

Marginal cost ~zero: the determinism that lockstep already requires provides it.

## Status (2026-07-09)

**Gate G1 closed**: identical `state_hash` tick by tick across native x86, wasmtime, Chrome, Firefox and Safari (CI matrix, all green).

**E1 playable slice implemented** (see SPEC-E1.md): procedural symmetric maps, flow-field pathfinding (400 units at 0.2 ms/tick — Gate G2 met 12x over), villager economy (gather / drop-off / construction / production / pop), armor-class combat with the counter triangle, age-up research, per-player fog of war, scripted AI bots, and a playable client versus the bot (197 KB brotli wasm). The flagship golden is a complete 28,000-tick bot-vs-bot match — 55 KB replay, hash-verified across all five environments. 120+ tests.

Pending in E1: art identity (currently deliberate flat shapes; G-arte gate), audio, AttackMove, formation polish.

## Workspace

| Crate | Role |
|---|---|
| `fxmath` | Fixed-point vector math (I16F16, integer-exact magnitudes) |
| `pathing` | Nav grid, bucket-queue Dijkstra integration fields, flow fields, steering separation |
| `sim-data` | All balance as RON data: units, buildings, game rules |
| `sim-core` | Pure deterministic simulation: terrain, entities, economy, combat, fog, replay format |
| `bots` | Scripted AI reading the player-visible state, emitting regular commands |
| `sim-runner` | Headless CLI (`record` / `run` / `verify`), compiles to native and wasm32-wasip1 |
| `client` | Playable macroquad client: selection, smart commands, build ghost, minimap, fog |

## Documentation

| File | Content |
|---|---|
| `SPEC-E0.md` | E0 technical spec: fixed-point types, replay format v0, state hash, CI |

Product/strategy design documents are maintained privately; technical specs are published per stage as they are implemented.

## Next actions

1. Writeup #1 ("same replay, same hash, every browser") with the green CI matrix as evidence.
2. Art identity decision (G-arte gate), then client polish.
3. E2 — extract the `lockstep` crate (turn scheduler, transport trait) for crates.io.
4. E3 — 1v1 multiplayer over WebRTC datachannels.
