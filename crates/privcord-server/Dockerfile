# Build from the repository root:  docker build -t privcord-server -f crates/privcord-server/Dockerfile .
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p privcord-server

FROM debian:bookworm-slim
# Not root: the server needs no privileges (ports 1024 and up), and its data directory belongs to its own user.
RUN useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin privcord \
    && mkdir -p /data && chown privcord:privcord /data && chmod 700 /data \
    && apt-get update && apt-get install -y --no-install-recommends curl ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/privcord-server /usr/local/bin/privcord-server
USER privcord
VOLUME /data
WORKDIR /data
ENV PRIVCORD_CONFIG=/data/privcord-server.toml
# First run on an empty volume: `docker run --rm -v privcord-data:/data privcord-server init` writes the settings file,
# then run the container as usual (it refuses to start on an empty volume with nothing to serve).
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8787/healthz || exit 1
ENTRYPOINT ["privcord-server"]
CMD ["serve"]
