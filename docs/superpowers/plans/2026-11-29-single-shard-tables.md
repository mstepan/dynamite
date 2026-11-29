# Named tables on a single shard Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans or superpowers:subagent-driven-development to implement this plan. Steps use checkboxes.

**Goal**. Let DynamoDB clients create, discover, and delete named tables and use typed primary keys on one shard.

**Architecture**. A persistent catalog stores each schema and billing mode. Each table has a redb item table. Catalog and item changes share a transaction, and the HTTP layer handles the DynamoDB JSON contract.

**Tech stack**. Rust 1.100.1, Tokio, redb, serde, and the AWS SDK for Rust.

**Spec**. [Named tables on a single shard](../specs/2026-11-29-single-shard-tables-design.md)

## Global constraints

- Work on `main` and keep all storage in one local file. Open older-format shard files with their previous binary.
- Run blocking storage on Tokio's blocking pool and acknowledge mutations after commit.
- Keep the process-kill test and require full production line and region coverage.

## Review focus

- Fail opening an old shard while preserving its data.
- Return the next page without duplicating the cursor, including if the cursor table was deleted.
- Use exact decimal identity for equivalent representations and distinguish unequal 38-digit values.
- Disambiguate composite keys, even when raw binary contains zero bytes.
- Recreating a deleted table must never expose its previous items.

## Tasks

### Catalog, primary keys, and DynamoDB operations

- [x] Add HTTP tests in `core-db/tests/server.rs` for an empty shard, table lifecycle and pagination, composite Number/Binary keys, invalid schemas, and key validation. Confirm the old server fails the new behavior tests.
- [x] Add `core-db/src/dynamodb/keys.rs` for typed scalar validation, exact decimal normalization, and schema-ordered key encoding. Use this validation for every item request.
- [x] Add `core-db/src/dynamodb/tables.rs` for catalog metadata, create and list validation, and response descriptions. Keep plain names and explicit supported request fields.
- [x] Update `core-db/src/shard.rs` so catalog and item operations share their redb snapshot or write transaction and obsolete files fail on open. Route DynamoDB operations in `core-db/src/dynamodb.rs`.
- [x] Update existing HTTP fixtures to create their tables. Update the process-kill test to cover committed catalog and item changes. Verify core-db tests.

### CLI and workspace

- [x] Extend `cli/tests/e2e.rs` to create a named table with the SDK before invoking the local text client. Verify the named table survives restart and check local startup without a table fails.
- [x] Update local CLI table selection, move fixed defaults into the binaries, and remove `protocol` from the workspace, dependency lists, and lockfile.
- [x] Update the README with local startup, table creation, and a typed composite key example.

### Verification

- [x] Run formatting, locked Clippy, nextest, and the full line and region coverage gate.
- [x] Review behavior against the approved design and commit the verified change.
