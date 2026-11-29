# DynamoDB item API implementation plan

> **For agentic workers:** Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task by task. Track each step with its checkbox.

**Goal** Use the official AWS SDK for Rust in the CLI and make the Dynamite shard a compatible endpoint for basic item operations on one preconfigured table.

**Architecture** The shard handles DynamoDB AWS JSON 1.0 over HTTP/1.1, validates each operation, and passes durable writes to `Shard`. The CLI uses an SDK client in both modes and defaults to local Dynamite.

**Tech stack** Rust 1.100.1, Tokio, redb, Hyper, Serde, `aws-sdk-dynamodb`, and `aws-config`.

**Spec** [Approved DynamoDB item API design](../specs/2026-11-29-dynamodb-item-api-design.md)

## Global constraints

- Work directly on `main`. Keep synchronous storage work on Tokio's blocking pool. Acknowledge mutations after immediate durable commit and retain the process-kill test.
- Bind the shard to loopback, defaulting to `127.0.0.1:7345`. Keep `--listen`, port `0`, the `Listening on <address>` readiness line, and Ctrl+C shutdown.
- Expose `dynamite`, its string partition key `key`, other string attributes, and the three approved operations. Enforce 2,048 UTF-8 bytes for the partition key, 400 KiB for the item, and 3 MiB for the HTTP body.
- Resolve dependencies with the pinned toolchain and check in `Cargo.lock`. Run tests without live AWS credentials or network calls to AWS.

## Review focus

- A legacy file with a valid row followed by an invalid row still opens under its original schema after the failed upgrade.
- An upgraded file rejects the legacy table definition. Reopening with the new shard never reimports an item deleted since migration.
- An oversized chunked body and an incomplete body cannot mutate storage or keep the shard alive during shutdown.
- Unsupported condition fields are rejected even when a caller supplies `null`. Existing items remain intact.
- Environment credentials and endpoint overrides affect only explicit AWS mode. Local mode signs with its own dummy credentials.

## Task 1. Serve the DynamoDB item API and upgrade legacy files

**Files** `Cargo.toml`, `Cargo.lock`, `protocol/src/lib.rs`, `core-db/Cargo.toml`, `core-db/src/main.rs`, new `core-db/src/dynamodb.rs`, `core-db/src/shard.rs`, `core-db/src/shard/tests.rs`, and `core-db/tests/server.rs`.

**Interfaces** `Shard::open` stays async. Change `Shard::put(&self, key: &[u8], value: &str) -> Result<(), shard::Error>` and `Shard::get(&self, key: &[u8]) -> Result<Option<String>, shard::Error>`. Keep the current `delete` signature. Expose `dynamodb::handle(shard: &Shard, request: hyper::Request<hyper::body::Incoming>) -> hyper::Response<http_body_util::Full<hyper::body::Bytes>>` as an async function. Add `TABLE_NAME`, `KEY_ATTRIBUTE`, and `VALUE_ATTRIBUTE` to `protocol/src/lib.rs` alongside `DEFAULT_ADDR`.

- [x] In `shard/tests.rs`, seed a byte-valued `items` table directly using `redb`. In `upgrades_legacy_items_once`, assert the mapped JSON has `key` and `value`, the old table definition fails, and an item deleted after conversion is absent on reopen. In `failed_upgrade_preserves_the_legacy_table`, seed a valid row followed by a non-UTF-8 row, assert open fails, and confirm both original values remain byte-for-byte intact.
- [x] In `core-db/tests/server.rs`, add `serves_dynamodb_item_requests`. Run the binary and assert that an HTTP `PutItem` returns `200 {}`, `GetItem` returns the same typed string attributes, and two `DeleteItem` calls both return `200 {}`. Assert that a subsequent `GetItem` omits `Item` and an unknown table returns `ResourceNotFoundException`. Also assert that a 2,048-byte UTF-8 key succeeds, a 2,049-byte key fails, and `ConditionExpression: null` returns `ValidationException` without deleting the saved item.
- [x] Add `rejects_unbounded_or_incomplete_http_requests`. Exercise a chunked request over the body cap and a partial request followed by Ctrl+C. Assert that the oversized request leaves its item absent, a fresh connection can still read, and the partial request cannot hold up process exit. Keep the startup help check.
- [x] Run `cargo nextest run -p core-db -E 'test(upgrades_legacy_items_once) | test(failed_upgrade_preserves_the_legacy_table) | test(serves_dynamodb_item_requests) | test(rejects_unbounded_or_incomplete_http_requests)'`. Confirm failures identify the missing upgrade or HTTP behavior.
- [x] In `shard.rs`, use `TableDefinition<&[u8], &str>` for `items`. Detect the byte-valued table using its prior definition and rename it to `legacy_items` before opening the typed destination. Validate UTF-8, key length, and item size with the same rules as HTTP. Convert each legacy pair to DynamoDB string attributes in the same immediate-durability transaction as the rename. Propagate other storage errors and leave the archive intact. Adapt the existing storage assertions, including the process-kill test, to the string-valued storage API.
- [x] In `dynamodb.rs`, match `POST /` and `DynamoDB_20120810.{PutItem,GetItem,DeleteItem}`. Use Hyper and `http-body-util::Limited` to cap both fixed and chunked bodies before JSON decoding. Use operation-specific Serde request shapes with unknown fields rejected and string attributes represented as `{"S":"..."}`. Accept explicit `NONE` for supported return settings and booleans for `ConsistentRead`. Return typed AWS JSON errors with a stable error name and message. Look up table, item shape, and parameters before calling storage. Return `{}` for mutations and missing reads, or `{"Item": ...}` for a present read.
- [x] In `main.rs`, replace the line handler with Hyper's HTTP/1.1 connection service using `hyper-util`'s `TokioIo`. Keep the listener and its `JoinSet`. Drop connection futures on shutdown so idle clients, partial body uploads, and blocked response writes cannot delay exit. Storage jobs that have started own the database handle until completion, and Tokio waits for blocking jobs before exiting.
- [x] Run `cargo nextest run -p core-db --locked`. Confirm the HTTP, migration, shutdown, and process-kill assertions pass. Commit the transport switch together with Task 2 so the CLI and shard stay compatible on `main`.

## Task 2. Switch the CLI to the SDK and verify interoperability

**Files** `Cargo.toml`, `Cargo.lock`, `cli/Cargo.toml`, `cli/src/main.rs`, `cli/src/command.rs`, `cli/tests/e2e.rs`, `protocol/Cargo.toml`, `protocol/src/lib.rs`, and `README.md`.

**Interfaces** Parse CLI flags in `StartupArgs` with `addr: Option<SocketAddr>`, `aws: bool`, and `table: Option<String>`. Use `execute_line(client: &aws_sdk_dynamodb::Client, table: &str, line: &str) -> anyhow::Result<ControlFlow<()>>` as the async REPL entry point. The `protocol` crate supplies `DEFAULT_ADDR`, `TABLE_NAME`, `KEY_ATTRIBUTE`, and `VALUE_ATTRIBUTE`.

- [x] In `cli/tests/e2e.rs`, extend `cli_commands_survive_a_server_restart` to verify an independent `aws_sdk_dynamodb::Client` reads the CLI's `name` item after restart and sees no `remove` item. Add `cli_and_sdk_share_the_table` to assert that the CLI can read an SDK-written `value`, a subsequent CLI put removes a previously stored extra attribute, and an SDK read of the wrong table decodes `ResourceNotFoundException`. Check that a service error stays local to the command so a following command still runs.
- [x] Add `aws_configuration_requires_explicit_mode`. Use local mock HTTP listeners and fake environment credentials with a service endpoint override. Assert local mode sends its dummy access key to the `--addr` endpoint and AWS mode sends the fake environment access key and the selected table name to the override endpoint. Assert `--aws --addr`, local `--table`, and a non-loopback `--addr` fail. Keep the CLI exit and shard loopback tests. The server tests now cover the old raw TCP tests' shutdown and request isolation behavior.
- [x] Add the SDK dependencies. Run `cargo nextest run --workspace -E 'test(cli_commands_survive_a_server_restart) | test(cli_and_sdk_share_the_table) | test(aws_configuration_requires_explicit_mode)'` and verify that the old CLI fails the new tests.
- [x] In `main.rs`, construct the local service config directly with `http://{addr}`, region `us-east-1`, and a fixed dummy access key and secret. Validate that `addr.ip().is_loopback()`. In AWS mode, call `aws_config::defaults(BehaviorVersion::latest()).load().await`, build the service client from that config, and use `--table` or `dynamite`. Apply the argument constraints through Clap.
- [x] In `command.rs`, translate `put`, `get`, and `delete` into `AttributeValue::S` and the SDK's corresponding calls. Preserve multiword values and output. For a present item without a string `value`, report a command error. Continue after per-command SDK and item errors. Remove the line protocol types and their unused Serde dependencies once both binaries use HTTP. Use the shared address and schema definitions from Task 1 in the CLI.
- [x] Update the README with the default endpoint and schema, a short SDK example using local dummy credentials, the `--aws --table` example and required existing AWS key schema, and the migration and backup policy. Document the three supported operations and local limitations.
- [x] Run `cargo fmt --all`, `cargo fmt --all --check`, `cargo clippy --workspace --locked --all-targets -- -D warnings`, and `cargo nextest run --workspace --locked`. Verify the full suite and commit the CLI changes.
