# syntax=docker/dockerfile:1
ARG RUST_IMAGE=rust:slim-bookworm
ARG BUILD_SOURCE=build
FROM ${RUST_IMAGE} AS build
RUN apt-get update && apt-get install -y --no-install-recommends build-essential cmake pkg-config ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock README.md LICENSE ./
COPY crates crates
COPY config/config.example.toml config/
ARG COMPONENT=server
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    set -eu; case "$COMPONENT" in \
      server) features='--no-default-features --features postgres' ;; \
      agent) features='--features collect-deep-hardware' ;; \
      *) echo 'COMPONENT must be server or agent' >&2; exit 1 ;; \
    esac; \
    cargo build --locked --release -p monitor-agent --bin "monitor-$COMPONENT" $features; \
    install -Dm755 "target/release/monitor-$COMPONENT" /out/monitor

# Optional fast path for trusted Linux binaries built for the target architecture.
FROM scratch AS prebuilt
ARG COMPONENT=server
COPY --chmod=755 docker-bin/monitor-${COMPONENT} /out/monitor

FROM ${BUILD_SOURCE} AS artifact

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/* && \
    install -d -o 10001 -g 10001 /var/lib/service-watch
COPY --from=artifact /out/monitor /usr/local/bin/monitor
COPY LICENSE /usr/share/doc/service-watch/LICENSE
WORKDIR /var/lib/service-watch
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/monitor"]
CMD ["--config", "/etc/service-watch/config.toml"]
