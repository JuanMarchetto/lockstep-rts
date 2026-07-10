# SPEC E3 — 1v1 multiplayer in the browser

Two browsers (or native builds) play the same match through the `lockstep` crate. E3 ships a **WebSocket room relay** as the first real transport; the session layer is transport-agnostic by construction (SPEC-E2), so a WebRTC datachannel transport can replace it later without touching game or session code.

Why not WebRTC now: the client is a miniquad/macroquad wasm build loaded by miniquad's own JS glue; WebRTC crates (matchbox) require wasm-bindgen's generated loader — the two cannot share a binary. A relay over plain WebSockets works in both worlds today, keeps the reliable+ordered contract the session expects, and matches how many shipped RTS games actually run their traffic. Peer-to-peer is a transport swap, not a redesign.

## Scope

In: a `net` crate adapting a WebSocket relay to `lockstep::Transport`, the `relay` room server, room-based pairing, the seed/version handshake, client integration (lobby, desync/stall/peer-left banners), native + wasm builds.

Out: matchmaking, more than 2 players, reconnection, spectators (replays already cover watching), TLS, auth.

Known limitation of the dev relay: a peer that dies without closing its socket (pulled cable, killed process) holds its seat until the OS gives up on the TCP connection, and its opponent sits in "waiting for opponent". An idle timeout is the wrong fix — a lobby waits indefinitely by design, and a backgrounded browser tab stops rendering — so a real deployment wants a WebSocket ping with a tuned deadline, not a timer on inactivity.

## Components

- `relay` (bin crate): a tiny room server. `ws://host:9345/<room>`; the first two sockets in a room are paired.

  **Relay→client framing is tagged**, so a hostile peer can never forge a control frame:

  ```
  [0x00] ++ payload   data forwarded from the counterpart
  [0xFE, seat]        hello — the seat this client was assigned (0 hosts)
  [0xFC]              paired — both peers present; the host may now Start
  [0xFD]              gone — the counterpart left
  ```

  Client→relay frames are raw lockstep bytes; the relay never reads them. Anything else a client receives (unknown tag, empty frame, seat > 1) is dropped as invalid. A third socket joining an occupied room is refused.

  Bounds: 32 KiB max WebSocket message, 256-frame outbound backlog per connection, 64 concurrent sockets. A peer that stops draining is evicted rather than buffered. No persistence, no auth, no TLS — a dev/demo relay.
- `net` (lib crate): `WsTransport` implementing `lockstep::Transport`.
  - Native: `tungstenite` over a non-blocking `TcpStream`; no async runtime.
  - wasm: a miniquad JS plugin (`js/net_shim.js`, vendored next to `mq_js_bundle.js`) exposing connect/state/send/recv over the browser `WebSocket`, bridged with `sapp-jsutils`. The same plugin exposes `location.search` so the client can read `?room=`.
  - The hello frame resolves `local_player()`; the gone frame surfaces as a synthetic `Bye` from the remote player (the Transport contract from SPEC-E2). Sends before the socket opens are buffered in the transport.
- Client integration: `--room NAME [--signal ws://…]` natively, `?room=NAME[&signal=…]` on wasm. Default signal endpoint: `ws://127.0.0.1:9345`.

## Session flow

1. Both clients connect to the relay room and render "waiting for opponent — room NAME" while pumping the transport.
2. When the hello assigns player 0 and the paired frame arrives, that client hosts: it draws the seed from entropy (the one permitted randomness, outside the deterministic boundary) and calls `start_local(seed)`; `SessionConfig` carries `app_version = SIM_VERSION` and `content_hash = data_hash()`.
3. Both sides construct `Sim::new(seed)` on `Started` and enter the shared render/input loop (identical to vs-bot mode; the bot is simply absent and the opponent's commands arrive through the session).
4. Loop coupling: the existing tick accumulator asks for ticks; the client steps the sim only through `try_step` turns (ticks_per_turn 2, input_delay 2, hash_period 20). Local commands are `encode_batch`-ed and `submit_local`-ed; an empty payload means "no commands" and is never decoded. Every hash-period tick the client calls `report_hash`.
5. Stall (peer slow/gone): the sim freezes on the current tick, HUD shows "waiting for opponent". `PeerLeft` ends the match with a banner. `Desync` shows both hashes and freezes input — a desync is a bug, never something to play through. `VersionMismatch`/`ConfigMismatch` render which side is stale.

## Command bytes on the wire

A turn's payload is `sim_core::replay::encode_batch` of that turn's local commands — the replay record codec, no second serializer. Remote payloads that fail `decode_batch`, or remote commands whose `player` field is not the remote's player id, freeze the match like a desync (cheating guard: peers only speak for themselves, enforced above the sim). Payloads are capped by `lockstep::MAX_PAYLOAD`; commands past the cap ride the next turn rather than faulting the match — a stall makes clicks pile up, and the local player should not lose the game for it.

Any client that faults (desync, protocol violation, decode failure) calls `Session::leave`, so the healthy peer sees `PeerLeft` instead of stalling on a partner that will never speak again.

## Testing

- Relay room logic (pairing, hello assignment, forwarding, refusal, gone frames) is factored free of sockets and unit-tested; the socket loop is a thin shell.
- `net` role/framing logic (hello parse, buffering before open, synthetic Bye) is unit-tested against a fake socket; the session semantics above it are already covered by Gate G3.
- Live QA (scripted, not CI): `relay` + two headless browser tabs in one room — both reach the in-match state, commands flow both ways, HUD debug hashes agree. CI builds `net` and `client` for native and wasm32 and runs the unit layer; it opens no sockets.
