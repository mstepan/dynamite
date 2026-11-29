# Dynamite

<img src="docs/images/dynamite.jpg" alt="Bundle of red dynamite sticks" width="420">

Dynamite is a DynamoDB-inspired database written in Rust. It runs one shard backed by `redb` and serves DynamoDB requests over HTTP. Standalone launches listen on loopback by default. The interactive CLI uses the official AWS SDK for Rust.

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

A fresh shard has no tables. Start the CLI from another terminal.

```sh
cargo run --bin dynamite-cli
```

Enter one command per line. Create and select a table before writing items.

```text
create-table examples
list-tables
use examples
put user:42 Ada Lovelace
get user:42
delete user:42
help
exit
```

`create-table` uses on-demand billing and a string partition key named `key`. Use `delete-table examples` to remove the table and all its items.

Keys are single text tokens and values can contain spaces. Enter `help put` for help with a specific command. Enter `exit` to leave the CLI or press Ctrl+C in the shard terminal to shut down the server. Use the same file path to reopen it.

To use a different loopback address, pass `--listen` to `dynamite-shard` and `--addr` to `dynamite-cli`.

## Run a shard in Docker

Build and start the shard with Docker Compose.

```sh
docker compose up -d --build
```

Other services on the Compose network can reach `http://dynamite:7345`. `docker compose down` stops the shard and keeps `/data/shard.db` in the named volume.

To run the shard with Docker directly, create a dedicated network and volume.

```sh
docker build -t dynamite .
docker network create dynamite-net
docker volume create dynamite-data
docker run -d --name dynamite --network dynamite-net \
  --mount source=dynamite-data,target=/data dynamite
```

Other containers on `dynamite-net` can use `http://dynamite:7345` as the DynamoDB endpoint. For clients on the host, add `-p 127.0.0.1:7345:7345` to `docker run` and use `http://127.0.0.1:7345`. Keep the Docker network limited to trusted containers because the endpoint accepts dummy credentials. Use `docker stop dynamite` for graceful shutdown.

## Connect with the AWS SDK for Rust

Dynamite supports `CreateTable`, `DescribeTable`, `ListTables`, `DeleteTable`, `PutItem`, `GetItem`, `UpdateItem`, and `DeleteItem`. Item writes support condition expressions and DynamoDB return values. `GetItem` supports projection expressions. Items can contain scalars, maps, lists, and sets. Base-table `Query` and sequential `Scan` support filters, projections, count-only reads, and SDK pagination. A table has a partition key and may have a sort key. Each can be String, Number, or Binary. The example creates a table with a String partition key and a Number sort key, then writes an item.
```rust
use aws_sdk_dynamodb::{Client, Config, config::{BehaviorVersion, Credentials, Region}};
use aws_sdk_dynamodb::types::{
    AttributeDefinition, AttributeValue, BillingMode, KeySchemaElement, KeyType,
    ScalarAttributeType,
};

let client = Client::from_conf(
    Config::builder()
        .behavior_version(BehaviorVersion::latest())
        .region(Region::new("us-east-1"))
        .credentials_provider(Credentials::new("local", "local", None, None, "local"))
        .endpoint_url("http://127.0.0.1:7345")
        .build(),
);
client.create_table()
    .table_name("events")
    .billing_mode(BillingMode::PayPerRequest)
    .key_schema(KeySchemaElement::builder()
        .attribute_name("account").key_type(KeyType::Hash).build()?)
    .key_schema(KeySchemaElement::builder()
        .attribute_name("sequence").key_type(KeyType::Range).build()?)
    .attribute_definitions(AttributeDefinition::builder()
        .attribute_name("account").attribute_type(ScalarAttributeType::S).build()?)
    .attribute_definitions(AttributeDefinition::builder()
        .attribute_name("sequence").attribute_type(ScalarAttributeType::N).build()?)
    .send().await?;

client.put_item()
    .table_name("events")
    .item("account", AttributeValue::S("user:42".into()))
    .item("sequence", AttributeValue::N("1".into()))
    .item("message", AttributeValue::S("created".into()))
    .send().await?;
```

The shard endpoint accepts dummy credentials. To connect the CLI to AWS DynamoDB, start it in AWS mode. The CLI uses the standard AWS region and credential configuration.

```sh
cargo run --bin dynamite-cli -- --aws
```

Use `use my-table` to select a table whose entire primary key is the string partition key `key`. If you create a table on AWS, wait for it to become active before running item commands.

## Shard file compatibility

Start this version with a new shard file. The ordered numeric sort-key encoding changes the shard format. Open older files with the binary that created them.

## Workspace

- [`core-db`](core-db/) runs the shard server and owns its storage.
- [`cli`](cli/) runs the interactive client.

Successful table and item mutations return after the storage transaction commits durably. The storage crash-recovery test kills a writer after it acknowledges mutations. The end-to-end test runs both binaries, restarts the shard, and verifies persistence through the CLI.

## Architecture direction

Future milestones will explore Raft for per-shard replication, a consistent hashing ring for routing, seed-node consensus for committing ring updates, and gossip for distributing committed ring versions.

- [Single-node storage design](docs/superpowers/specs/2026-11-29-single-node-storage-design.md)
- [Local shard CLI design](docs/superpowers/specs/2026-11-29-local-shard-cli-design.md)
- [Shard and client workspace design](docs/superpowers/specs/2026-11-29-shard-client-workspace-design.md)
- [DynamoDB item API design](docs/superpowers/specs/2026-11-29-dynamodb-item-api-design.md)
- [DynamoDB item types and expressions](docs/superpowers/specs/2026-11-29-item-expressions-design.md)
- [Base-table Query and Scan](docs/superpowers/specs/2026-11-29-query-and-scan-design.md)
- [Named tables on a single shard](docs/superpowers/specs/2026-11-29-single-shard-tables-design.md)
- [DynamoDB paper](https://www.usenix.org/system/files/atc22-elhemali.pdf)
