# Single-node storage implementation plan

The approved design defines a one-node, one-shard async key-value store. Keep the `redb` file and transactions behind `Shard`, and run each blocking operation on Tokio's blocking pool. Use Rust 2024, Rust and Cargo 1.100.1, and Tokio 1.54.1.

## Durable shard

- Add the Cargo manifest, toolchain pin, lockfile, and build output ignore rule at the project root.
- Write integration tests in `tests/shard.rs` against `Shard::open(path)`, `put(&self, key: &[u8], value: &[u8])`, `get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Error>`, and `delete(&self, key: &[u8])`. Open returns `Result<Shard, Error>`. Put and delete return `Result<(), Error>`. Verify that missing and binary keys work, and that opening a directory returns an error. Verify a child process's acknowledged insert, overwrite, and delete after killing the child and reopening its database file. Run the tests before implementing the library.
- Implement the async API in `src/lib.rs` using one byte-keyed `redb` table and immediate transactions. Create the table during open and copy read results before leaving the blocking task. Keep storage dependencies out of public signatures.
- Verify with `cargo fmt --all --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo nextest run --locked` on the pinned toolchain.
