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

E0 implemented (see SPEC-E0.md): deterministic `sim-core` built with strict TDD (54 tests), replay format v0 with hash sidecars, headless `sim-runner`, macroquad client (136 KB brotli wasm) and the Gate G1 CI matrix.

**Verified locally**: the 1,000-tick golden replay produces identical `state_hash` values tick by tick on native x86, wasmtime, Chrome and Firefox. Safari runs in CI on macOS.

## Workspace

| Crate | Role |
|---|---|
| `sim-core` | Pure deterministic simulation: fixed-point math, seeded RNG, commands, movement, state hash, replay format |
| `sim-runner` | Headless CLI (`record` / `run` / `verify`), compiles to native and wasm32-wasip1 |
| `client` | macroquad renderer: 20 Hz sim, 60 fps interpolated render, click-to-move |

## Documentation

| File | Content |
|---|---|
| `SPEC-E0.md` | E0 technical spec: fixed-point types, replay format v0, state hash, CI |

Product/strategy design documents are maintained privately; technical specs are published per stage as they are implemented.

## Next actions

1. Gate G1: green CI matrix across the 5 environments. ✅ (2026-07-09)
2. Writeup #1 ("same replay, same hash, every browser") with the green CI matrix as evidence.
3. E1 — pathing (flow fields), economy, combat.
