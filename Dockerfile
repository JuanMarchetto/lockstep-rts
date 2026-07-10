# Relay server (the WebSocket room forwarder) for lockstep-rts 1v1.
# Builds only the `relay` crate. It binds $PORT on 0.0.0.0 — the contract most
# free PaaS hosts (Render, Koyeb, Railway, Fly) inject — with no CLI arg.
FROM rust:slim-bookworm AS build
WORKDIR /app
COPY . .
RUN cargo build -p relay --release

FROM debian:bookworm-slim
RUN useradd -m app
COPY --from=build /app/target/release/relay /usr/local/bin/relay
USER app
ENV PORT=8080
EXPOSE 8080
CMD ["relay"]
