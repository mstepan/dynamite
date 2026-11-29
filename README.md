# Dynamite

<img src="docs/images/dynamite.jpg" alt="Bundle of red dynamite sticks" width="420">

Dynamite is a DynamoDB-inspired database written in Rust. It runs one local shard backed by `redb` and serves DynamoDB requests over loopback HTTP. The interactive CLI uses the official AWS SDK for Rust.

The long-term goal is for Dynamite to be a full replacement for AWS DynamoDB, so applications can use it with their existing DynamoDB clients and workflows.

## Getting started

The project pins Rust and Cargo 1.100.1 and uses the Rust 2024 edition. Install [rustup](https://rustup.rs/) and [cargo-nextest](https://nexte.st/docs/installation/pre-built-binaries/), then run these checks from the project root.

```sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo nextest run --workspace --locked
```

Install [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov) to run the workspace's coverage check. The pinned Rust toolchain includes the matching LLVM tools.

```sh
cargo install cargo-llvm-cov --version 0.9.1 --locked
cargo llvm-cov nextest --workspace --locked --no-cfg-coverage \
  --fail-uncovered-lines 0 --fail-uncovered-regions 0 --show-missing-lines
```

The coverage check fails if any instrumented production line or region is uncovered. GitHub Actions runs the same check on pushes and pull requests targeting `main`.

## Run a local shard

Start the shard in one terminal. It opens or creates `shard.db` and listens at `http://127.0.0.1:7345`.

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

Keys are single text tokens and values can contain spaces. Enter `help put` for help with a specific command. Enter `exit` to leave the CLI or press Ctrl+C in the shard terminal to shut down the server. Use the same file path to reopen it.

To use a different loopback address, pass `--listen` to `dynamite-shard` and `--addr` to `dynamite-cli`.

## Connect with the AWS SDK for Rust

Dynamite provides one preconfigured table named `dynamite` with a string partition key named `key`. This milestone supports unconditional `PutItem`, `GetItem`, and `DeleteItem` with string attributes. The CLI stores its text in the string attribute `value`. Table creation, discovery, and DynamoDB expressions are future milestones.

```rust
use aws_sdk_dynamodb::{Client, Config, config::{BehaviorVersion, Credentials, Region}};
use aws_sdk_dynamodb::types::AttributeValue;

let client = Client::from_conf(
    Config::builder()
        .behavior_version(BehaviorVersion::latest())
        .region(Region::new("us-east-1"))
        .credentials_provider(Credentials::new("local", "local", None, None, "local"))
        .endpoint_url("http://127.0.0.1:7345")
        .build(),
);
let reply = client.get_item()
    .table_name("dynamite")
    .key("key", AttributeValue::S("user:42".into()))
    .send()
    .await?;
```

The local endpoint relies on loopback access and accepts dummy credentials. To use the CLI with AWS, select an existing table whose entire primary key is the string partition key `key`. The CLI uses the standard AWS region and credential configuration. Omitting `--table` selects `dynamite`.

```sh
cargo run --bin dynamite-cli -- --aws --table my-table
```

## Upgrade an existing shard file

Back up the file before first opening it with the HTTP shard. The upgrade converts legacy UTF-8 key-value records to `key` and `value` string attributes in one durable transaction. An incompatible record aborts the upgrade and leaves the original records available. To run the old shard binary again, restore a pre-upgrade backup.

## Workspace

- [`core-db`](core-db/) runs the shard server and owns its storage.
- [`cli`](cli/) runs the interactive client.
- [`protocol`](protocol/) defines the default address and table schema names shared by both binaries.

Successful `put` and `delete` calls return after the storage transaction commits durably. The storage crash-recovery test kills a writer after it acknowledges mutations. The end-to-end test runs both binaries, restarts the shard, and verifies persistence through the CLI.

## Architecture direction

Future milestones will explore Raft for per-shard replication, a consistent hashing ring for routing, seed-node consensus for committing ring updates, and gossip for distributing committed ring versions.

- [Single-node storage design](docs/superpowers/specs/2026-11-29-single-node-storage-design.md)
- [Local shard CLI design](docs/superpowers/specs/2026-11-29-local-shard-cli-design.md)
- [Shard and client workspace design](docs/superpowers/specs/2026-11-29-shard-client-workspace-design.md)
- [DynamoDB item API design](docs/superpowers/specs/2026-11-29-dynamodb-item-api-design.md)
- [DynamoDB paper](https://www.usenix.org/system/files/atc22-elhemali.pdf)
