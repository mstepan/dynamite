# DynamoDB Item Types and Expressions Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans to implement this plan task by task.

**Goal** — Add SDK-compatible document values, projections, and atomic conditional writes.

**Architecture** — Keep the JSON item format and use the existing redb write transaction for read, condition, mutation, and durable commit. Share value and document path code between the item operations.

**Tech stack** — Pinned Rust, Serde, redb, Tokio, and cargo-nextest.

**Spec** — [Item types and expressions](../specs/2026-11-29-item-expressions-design.md)

## Tasks

1. Extend `core-db/src/dynamodb/keys.rs`. Write a server test that round trips a map, list, Boolean, Null, and all three sets. Extend `AttributeValue` and `normalize_item` to validate nested values and set members while preserving the primary-key encoding. Verify invalid sets and values leave existing data intact.
2. Introduce shared expression parsing and document traversal under `core-db/src/dynamodb/expressions/`. Exercise `ProjectionExpression` on a document with an aliased map key and a selected list element. Bind placeholders and implement path resolution, projection merging, condition evaluation, and update actions with typed values. Exercise malformed placeholders and overlapping paths.
3. Wire `UpdateItem` and conditional requests in `core-db/src/dynamodb.rs` and `core-db/src/shard.rs`. Add tests for conditional upserts, old and new return values, rejection of primary-key modifications, pre-update operand values, one winner under concurrency, and a restarted process reading an acknowledged update. Use the existing storage transaction so failures leave the stored item intact.
4. Update the supported API in `README.md`. Run `cargo fmt --all` and `cargo fmt --all --check`, then `cargo clippy --workspace --locked --all-targets -- -D warnings`, `cargo nextest run --workspace --locked`, and `cargo llvm-cov nextest --workspace --locked --no-cfg-coverage --fail-uncovered-lines 0 --fail-uncovered-regions 0 --show-missing-lines`. Use the uncovered-line and region reports to close gaps before handing off.
