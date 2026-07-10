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

**Client (static):** Cloudflare Pages, Netlify, or GitHub Pages — all host a
static folder for free with `https`. Point the build at `dist/` (build command
none, output directory `dist`). GitHub Pages on a private repo needs a paid
plan, so use a public `gh-pages` branch containing only `dist/`, or use
Cloudflare Pages / Netlify (no such restriction).

**Relay (WebSocket server):** a `Dockerfile` at the repo root builds it and runs
`relay` binding `$PORT`. Any container host that injects `$PORT` and terminates
TLS works:

- **Render** (free web service): connect the repo, it builds the Dockerfile,
  gives a `wss://<name>.onrender.com` URL. Caveat: the free tier spins the
  service down after ~15 min idle, so the first connection after a pause waits
  ~30 s for a cold start. Fine for casual testing.
- **Koyeb / Railway**: same shape (Dockerfile, injected `$PORT`, `wss` URL).
  Check the current free allowance — these change often.
- **Fly.io**: works via the Dockerfile but no longer has an always-free tier;
  it is pay-as-you-go with a small trial.

Free tiers move around — verify the current limits before relying on one. For a
quick session with one friend, Option A is the least friction.

## Notes

- The relay serves at most `MAX_CONNECTIONS` sockets and forwards frames
  verbatim; it holds no game state. Each room pairs exactly two peers.
- The transport is a plug: a WebRTC datachannel could replace the relay behind
  the same `Transport` trait without touching the client or the sim.
