# Dynamite

Dynamite is a DynamoDB-inspired database written in Rust. It runs one local key-value shard, stores byte keys and values in a `redb` file, and uses Tokio for its async API.

## Getting started

The project pins Rust and Cargo 1.100.1 and uses the Rust 2024 edition. Install [rustup](https://rustup.rs/) and [cargo-nextest](https://nexte.st/docs/installation/pre-built-binaries/), then run these checks from the project root.

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo nextest run --locked
```

## Run a local shard

Run `cargo run -- shard.db` to open or create a shard. Enter one command per line.

```text
put user:42 Ada Lovelace
get user:42
delete user:42
help
exit
```

Keys are single text tokens and values can contain spaces. Enter `help put` for help with a specific command. Use `cargo run -- --help` for startup options. Press Ctrl+C, enter `exit`, or close stdin to shut down the shard. Use the same file path to reopen it.

## Embed a shard

Add this checkout as a Cargo path dependency. The example also uses `anyhow` and Tokio with its `macros` and `rt` features enabled.

```rust
use dynamite::Shard;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let shard = Shard::open("shard.db").await?;
    shard.put(b"user:42", b"Ada").await?;
    assert_eq!(shard.get(b"user:42").await?, Some(b"Ada".to_vec()));

    shard.delete(b"user:42").await?;
    assert_eq!(shard.get(b"user:42").await?, None);
    Ok(())
}
```

Successful `put` and `delete` calls return after the storage transaction commits durably. The restart test kills a writer process after it acknowledges its mutations, then reopens the database and checks the inserted, overwritten, and deleted values.

## Architecture direction

Future milestones will explore Raft for per-shard replication, a consistent hashing ring for routing, seed-node consensus for committing ring updates, and gossip for distributing committed ring versions.

- [Single-node storage design](docs/superpowers/specs/2026-11-29-single-node-storage-design.md)
- [Local shard CLI design](docs/superpowers/specs/2026-11-29-local-shard-cli-design.md)
- [DynamoDB paper](https://www.usenix.org/system/files/atc22-elhemali.pdf)
