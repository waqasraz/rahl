# Midād OTA server. Build from this directory:
#   docker build -t midad-ota-server .

FROM rust:1-bookworm AS builder
WORKDIR /build

# Build the dependencies on their own first, so that a change to the server's
# code reuses this layer instead of recompiling every crate.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
    && echo 'fn main() {}' > src/main.rs \
    && touch src/lib.rs \
    && cargo build --release --locked \
    && rm -rf src

COPY src ./src
# Make sure cargo sees the real sources as newer than the placeholder build.
RUN touch src/main.rs src/lib.rs && cargo build --release --locked

FROM debian:bookworm-slim
# ca-certificates for an https GEOIP_URL; tzdata for the POSIX TZ strings
# that /v1/time reads from /usr/share/zoneinfo.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates tzdata \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /build/target/release/midad-ota-server /usr/local/bin/midad-ota-server

# Mount a persistent volume here. The server runs as root because Railway
# mounts volumes owned by root.
ENV DATA_DIR=/data
EXPOSE 8080
CMD ["/usr/local/bin/midad-ota-server"]
