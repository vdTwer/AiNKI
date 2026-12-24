# syntax=docker/dockerfile:1
FROM rust:1.100-slim-trixie AS build
WORKDIR /src

# Build dependencies first so code changes don't rebuild them.
# The workspace's other members (ainki-core, which the server links, and
# core-wasm, the editor's WebAssembly, built in web/) come in as stubs.
COPY Cargo.toml Cargo.lock ./
COPY core/Cargo.toml core/Cargo.toml
COPY core-wasm/Cargo.toml core-wasm/Cargo.toml
RUN mkdir src core/src core-wasm/src && echo 'fn main() {}' > src/main.rs \
    && touch core/src/lib.rs core-wasm/src/lib.rs \
    && cargo build --release --locked -p ainki \
    && rm -rf src core/src

COPY migrations migrations
COPY build.rs build.rs
COPY core/src core/src
COPY src src
# Shown on the settings page; the deploy passes the commit it builds.
ARG AINKI_BUILD=
ENV AINKI_BUILD=$AINKI_BUILD
RUN touch src/main.rs core/src/lib.rs && cargo build --release --locked -p ainki

FROM debian:trixie-slim
# CA certificates: AiNKI fetches OAuth client metadata over HTTPS.
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
RUN useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin ainki \
    && mkdir -p /data && chown ainki:ainki /data
COPY --from=build /src/target/release/ainki /usr/local/bin/ainki
USER ainki
ENV AINKI_DATA_DIR=/data \
    AINKI_BIND=0.0.0.0:8080
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD ["ainki", "healthcheck"]
CMD ["ainki"]
