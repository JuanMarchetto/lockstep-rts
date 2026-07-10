# Deploying a 1v1 game

Two pieces: a **static client** (the `dist/` folder — a `.wasm` plus three text
files) and a **relay** (the `relay` crate: a WebSocket server that pairs two
players in a room and forwards frames). The client already reads the relay URL
from the page query string, so no rebuild is needed to point it at a host:

```
https://<client-host>/?signal=wss://<relay-host>&room=<any-shared-name>
```

Both players open the same link. Same `room`, same relay → they are paired.
`signal` defaults to `ws://127.0.0.1:9345` (local dev) when omitted.

## Build the client

```
cargo build -p client --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/client.wasm dist/client.wasm
```

`dist/` is now a self-contained static site (serve it with any static host).

## Run the relay

```
cargo run -p relay --release -- 0.0.0.0:9345      # explicit address
PORT=8080 cargo run -p relay --release            # or bind $PORT on 0.0.0.0
```

The relay speaks plain `ws`. A browser served over `https` can only open
`wss`, so in production the relay must sit behind TLS — every option below
terminates TLS for you and forwards `wss` → `ws`.

## Option A — free, no accounts, test with a friend right now

Ephemeral tunnels expose your local relay and a local static server. Good for a
one-off match; the URLs die when you close the tunnels.

```
# terminal 1: the relay
cargo run -p relay --release -- 0.0.0.0:9345

# terminal 2: serve the client
cd dist && python3 -m http.server 8000

# terminal 3: tunnel the client  (cloudflared allows several quick tunnels)
cloudflared tunnel --url http://localhost:8000      # -> https://aaaa.trycloudflare.com

# terminal 4: tunnel the relay
cloudflared tunnel --url http://localhost:9345      # -> https://bbbb.trycloudflare.com
```

Share `https://aaaa.trycloudflare.com/?signal=wss://bbbb.trycloudflare.com&room=test`.
(`cloudflared` quick tunnels are anonymous and free; `ngrok` works too but its
free plan allows only one tunnel at a time, so you would host the client
elsewhere and tunnel just the relay.)

## Option B — persistent free hosting

`dist/` is committed, so a static host serves it with no build step. `client.wasm`
must be rebuilt and committed when the sim or client changes (the two commands
under "Build the client" above).

### 1. Client (static) — anyone can play vs the bot, no relay needed

**Cloudflare Pages** (or Netlify): create the project from this repo, set

- Build command: *(none)*
- Output / publish directory: `dist`

You get `https://<name>.pages.dev`. Opening it plays a solo game vs the bot —
so others can test the bot while you are away with just this, no relay. (GitHub
Pages also works but needs a paid plan for a private repo; Cloudflare Pages and
Netlify have no such limit.)

### 2. Relay (WebSocket) — for 1v1

`render.yaml` at the repo root is a Render Blueprint. In Render: **New + →
Blueprint → connect this repo**. It builds the root `Dockerfile`, injects
`$PORT` (the relay binds it), terminates TLS, and gives
`wss://<name>.onrender.com`. The relay answers `200` on `GET /` so Render's
health check passes.

Then share `https://<name>.pages.dev/?signal=wss://<name>.onrender.com&room=abc`.

(Koyeb / Railway take the same `Dockerfile`; Fly.io works too but is no longer
free. Verify current free allowances — they change often.)

### 3. Keeping the relay awake

Render's free tier sleeps after ~15 min idle (a first connection then waits ~30 s
to cold-start). To keep it warm, point a free uptime pinger at the relay's
`GET /` every 5 min:

- **UptimeRobot** (free): add an HTTP(s) monitor for `https://<name>.onrender.com/`,
  interval 5 min. It sees the `200` and the request itself wakes the service.

Do **not** use a GitHub Actions cron for this on a private repo — a ping every
10 min burns past the 2000 free Actions minutes/month. An external pinger does
not touch them.

## Notes

- The relay serves at most `MAX_CONNECTIONS` sockets and forwards frames
  verbatim; it holds no game state. Each room pairs exactly two peers.
- The transport is a plug: a WebRTC datachannel could replace the relay behind
  the same `Transport` trait without touching the client or the sim.
