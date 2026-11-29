# Shard and client workspace

Dynamite will run one local shard as a standalone process. A separate interactive CLI will exercise the same `put`, `get`, and `delete` operations through a real network connection. The shard retains its `redb` file format and durable write acknowledgments.

## Approach

Use loopback TCP with newline-delimited JSON, as selected. TCP works across platforms and lets tests ask the OS for a free port. A Unix domain socket would provide a filesystem address and require platform-specific connection and socket lifecycle handling.

Create a Cargo workspace with three packages. `core-db` owns the `dynamite-shard` server and its private storage module. `cli` owns `dynamite-cli` and its interactive commands. Both binaries depend on the shared `protocol` library crate. Client programs use the wire protocol to reach the shard. The workspace-wide end-to-end suite builds both executables and runs them as separate processes.

## Local interface

- Start the shard with `cargo run --bin dynamite-shard -- shard.db`. It opens the database and listens on `127.0.0.1:7345` by default. `--listen` overrides the loopback address, and port `0` selects an available port. The server prints its bound address after it is ready.
- Start the client with `cargo run --bin dynamite-cli`. Its `--addr` option selects a loopback endpoint and defaults to the server's default address. Keep the interactive `put`, `get`, `delete`, `help`, and `exit` commands and multiword values. Exiting the client closes its connection.
- Send one JSON request per line and return one JSON response per request. Use tagged request and response types for `put`, `get`, `delete`, success, missing values, and errors. Encode keys and values as byte arrays so requests and responses can carry the full range of bytes supported by storage.
- Bound request buffering to 1 MiB per line including the newline. A malformed complete request gets an error response. An oversized frame or EOF before the newline closes that connection.
- On Ctrl+C, the server stops accepting connections and cancels pending socket reads and writes. It waits for already-started storage operations before releasing the shard, so idle clients or clients that stop reading responses cannot hold up shutdown.

## Acceptance

Keep the existing storage and crash-recovery tests. Add an end-to-end test that launches both binaries, waits for a ready address, checks `put`, `get`, `delete`, and client exit, then restarts the shard with the same file and verifies persisted values and deletions. Exercise server shutdown with an idle connection and verify that the listener rejects non-loopback addresses. Run rustfmt, Clippy, and the workspace test suite with cargo-nextest.
