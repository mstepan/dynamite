FROM rust:1.100.0-alpine AS builder
WORKDIR /src
COPY rust-toolchain.toml ./
RUN rustc --version
COPY Cargo.toml Cargo.lock ./
COPY core-db/ core-db/
COPY cli/ cli/
# Apply static linking to the shard target while keeping host proc macros loadable.
RUN target="$(rustc --print host-tuple)" \
    && RUSTFLAGS="-C target-feature=+crt-static" \
        cargo build --release --locked --target "$target" -p core-db --bin dynamite-shard \
    && cp "target/$target/release/dynamite-shard" /dynamite-shard \
    && mkdir /data

FROM scratch
COPY --from=builder /dynamite-shard /dynamite-shard
COPY --from=builder --chown=65532:65532 /data/ /data/
USER 65532:65532
EXPOSE 7345
STOPSIGNAL SIGINT
ENTRYPOINT ["/dynamite-shard"]
CMD ["/data/shard.db", "--listen", "0.0.0.0:7345", "--allow-non-loopback"]
