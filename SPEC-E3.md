# SPEC E3 — 1v1 multiplayer over WebRTC

Two browsers (or native builds) play the same match through the `lockstep` crate over matchbox WebRTC datachannels. No accounts, no dedicated game server: a signaling server brokers the peer connection, then traffic is peer-to-peer.

## Scope

In: a `net` crate adapting matchbox to `lockstep::Transport`, room-based pairing, the seed/version handshake, client integration (lobby wait state, in-match desync banner), native + wasm builds.

Out: matchmaking, more than 2 players, reconnection, spectators (replays already cover watching), TURN relay configuration (LAN/same-network and most home NATs work with the default STUN).

## Pairing and roles

- A match lives in a **room**: wasm reads `?room=NAME` from the URL, native takes `--room NAME`. Both peers connect to the signaling server and join the room.
- matchbox delivers peer ids (UUIDs). With exactly two peers, both sort the two ids lexicographically: **the lower id is player 0 and the session host**. Deterministic, no negotiation round.
- The host picks the seed (from entropy — the one place randomness is allowed, it happens before the deterministic boundary) and sends `Start { seed, app_version: SIM_VERSION, content_hash: data_hash() }` through the lockstep session. The guest refuses on mismatch and shows which side is stale.

## Transport

`net::MatchboxTransport` wraps `matchbox_socket::WebRtcSocket` with a single **reliable, ordered** channel — the contract `lockstep::Transport` expects. `send` broadcasts to the sole remote peer; `poll` drains the socket's receive queue. Socket maintenance (`update_peers`) happens inside `poll`; peer disconnect surfaces as a `PeerLeft` event through the session's `Bye`/timeout path.

The signaling server URL defaults to `ws://127.0.0.1:3536/<room>` (a locally run `matchbox_server`) and is overridable via `?signal=` / `--signal`. The demo deliberately ships without a public default server.

## Client integration

- Mode select: a room argument switches the client from vs-bot to multiplayer; everything else (rendering, input, HUD) is shared.
- Lobby: after joining the room the client renders a "waiting for opponent — room NAME" screen, pumping the socket until the second peer arrives and `Started { seed }` fires; then both construct `Sim::new(seed)` and enter the normal loop.
- Loop coupling (the tick accumulator is unchanged): each frame the client pumps the session; when the accumulator owes a tick and the current turn's inputs are available, it steps; locally issued commands go to `submit_local` as replay-encoded bytes instead of straight into `sim.tick`. Every `hash_period` ticks it calls `report_hash`.
- If the session stalls (peer behind / gone), the sim freezes on the current tick and the HUD shows "waiting for opponent"; `PeerLeft` ends the match with a banner. `Desync` shows a red banner with both hashes and freezes input — a desync is a bug, never something to play through.

## Command bytes on the wire

A turn's local input payload is the concatenated strict encoding of that turn's `PlayerCommand`s — the exact record encoding the replay format uses (shared codec in sim-core, no second serializer). Decode failures from the remote count as `ProtocolViolation` and freeze the match like a desync. Payloads are capped by `lockstep::MAX_PAYLOAD`; the client drops (and logs) local commands past the cap — at 16 KiB per 100 ms that bound is unreachable by honest play.

## Testing

- `net` framing/role logic (peer-id ordering → player id, handshake sequencing) is pure and unit-tested; socket I/O is a thin edge.
- The lockstep session semantics are already covered by Gate G3 (SPEC-E2) over the in-memory pair — the matchbox adapter adds no scheduling logic.
- Live WebRTC is exercised by a scripted local QA run: `matchbox_server` + two headless browser tabs in one room; assert both reach the in-match state and their HUD debug hashes agree while commands flow. CI builds `net` for native and wasm32 but does not open sockets.
