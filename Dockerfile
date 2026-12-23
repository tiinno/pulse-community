FROM rust:alpine3.24@sha256:8dff9d92dbf2ec89a5f1dca2cc9f1e8fff245268023e8697a1c219c5c175f31d AS source
RUN apk add --no-cache musl-dev
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY agent/Cargo.toml ./agent/
COPY agent/src ./agent/src
COPY src ./src

FROM source AS test-tools
RUN rustup component add rustfmt clippy

FROM test-tools AS checks
COPY tests/*.rs ./tests/
ARG CHECK_RUN
RUN --mount=type=cache,id=community-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=community-debug,target=/build/target,sharing=locked \
    touch src/main.rs agent/src/lib.rs tests/*.rs && cargo fmt --all --check && cargo clippy --workspace --locked --all-targets -- -D warnings && cargo test --workspace --locked

FROM source AS build
RUN --mount=type=cache,id=community-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=community-release,target=/build/target,sharing=locked \
    touch src/main.rs agent/src/lib.rs && cargo build --locked --release && cp target/release/tiinno-pulse /pulse

FROM alpine:3.24@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf AS runtime
RUN apk upgrade --no-cache && mkdir -p /var/lib/pulse/logs /var/lib/pulse/broker /run/pulse-engine \
    && chown 65534:65534 /var/lib/pulse/logs \
    && chown 65532:65532 /var/lib/pulse/broker && chmod 0700 /var/lib/pulse/broker \
    && chown 65532:0 /run/pulse-engine && chmod 0710 /run/pulse-engine
COPY --from=build /pulse /usr/local/bin/tiinno-pulse
USER 65534:65534
EXPOSE 9817
HEALTHCHECK --interval=30s --timeout=4s --start-period=10s CMD ["/usr/local/bin/tiinno-pulse", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/tiinno-pulse"]
