# Dynamite

<img src="docs/images/dynamite.jpg" alt="Bundle of red dynamite sticks" width="420">

Dynamite is a DynamoDB-inspired database written in Rust. It runs one local key-value shard backed by `redb`. A separate interactive CLI connects over loopback TCP using newline-delimited JSON.

The long-term goal is for Dynamite to be a full replacement for AWS DynamoDB, so applications can use it with their existing DynamoDB clients and workflows. The first compatibility milestone targets item reads and writes on one preconfigured table.

## Getting started

The project pins Rust and Cargo 1.100.1 and uses the Rust 2024 edition. Install [rustup](https://rustup.rs/) and [cargo-nextest](https://nexte.st/docs/installation/pre-built-binaries/), then run these checks from the project root.

```sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo nextest run --workspace --locked
```

## Run a local shard

Start the shard in one terminal. It opens or creates `shard.db` and listens on `127.0.0.1:7345`.

```sh
cargo run --bin dynamite-shard -- shard.db
```

Connect from another terminal and enter one command per line.

```sh
cargo run --bin dynamite-cli
```

```text
put user:42 Ada Lovelace
get user:42
delete user:42
help
exit
```

Keys are single text tokens and values can contain spaces. Enter `help put` for help with a specific command. The client's `exit` command closes only its connection. Press Ctrl+C in the shard terminal to shut down the server. Use the same file path to reopen it.

To use a different loopback address, pass `--listen` to `dynamite-shard` and `--addr` to `dynamite-cli`.

## Workspace

- [`core-db`](core-db/) runs the shard server and owns its storage.
- [`cli`](cli/) runs the interactive client.
- [`protocol`](protocol/) defines the JSON messages shared by both binaries.

Successful `put` and `delete` calls return after the storage transaction commits durably. The storage crash-recovery test kills a writer after it acknowledges mutations. The end-to-end test runs both binaries, restarts the shard, and verifies persistence through the CLI.

## Architecture direction

Future milestones will explore Raft for per-shard replication, a consistent hashing ring for routing, seed-node consensus for committing ring updates, and gossip for distributing committed ring versions.

- [Single-node storage design](docs/superpowers/specs/2026-11-29-single-node-storage-design.md)
- [Local shard CLI design](docs/superpowers/specs/2026-11-29-local-shard-cli-design.md)
- [Shard and client workspace design](docs/superpowers/specs/2026-11-29-shard-client-workspace-design.md)
- [DynamoDB item API design](docs/superpowers/specs/2026-11-29-dynamodb-item-api-design.md)
- [DynamoDB paper](https://www.usenix.org/system/files/atc22-elhemali.pdf)
