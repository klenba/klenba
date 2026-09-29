# klenba server image: `docker build -t klenba-server .`
# Data lives in the /data volume; run `init` once, then `serve` (the default).

FROM rust:1.98.1 AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p klenba-server

FROM debian:trixie-slim
RUN useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin klenba \
    && mkdir /data && chown klenba:klenba /data
COPY --from=build /src/target/release/klenba-server /usr/local/bin/klenba-server
USER klenba
ENV KLENBA_DATA_DIR=/data \
    KLENBA_LISTEN=0.0.0.0:8080
VOLUME /data
EXPOSE 8080
ENTRYPOINT ["klenba-server"]
CMD ["serve"]
