# klenba server image: `docker build -t klenba-server .`
# Data lives in the /data volume; run `init` once, then `serve` (the default).

FROM rust:1.98.1 AS build
WORKDIR /src
COPY . .
# Downloaded crates and build output persist in BuildKit's cache between builds, so a
# rebuild only recompiles what changed. `target` is a cache mount, not part of the
# image, so the binary is copied out in the same step.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p klenba-server \
    && cp target/release/klenba-server /klenba-server

FROM debian:trixie-slim
# Trusted certificate authorities, for HTTPS to an S3 bucket such as Cloudflare R2.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin klenba \
    && mkdir /data && chown klenba:klenba /data
COPY --from=build /klenba-server /usr/local/bin/klenba-server
USER klenba
ENV KLENBA_DATA_DIR=/data \
    KLENBA_LISTEN=0.0.0.0:8080
VOLUME /data
EXPOSE 8080
# Asks the server beside it whether it can reach its database; `docker ps` shows the
# answer. It reads the same settings, so it finds the server where it listens.
HEALTHCHECK --interval=30s --timeout=10s --start-period=10s --retries=3 \
    CMD ["klenba-server", "health"]
ENTRYPOINT ["klenba-server"]
CMD ["serve"]
