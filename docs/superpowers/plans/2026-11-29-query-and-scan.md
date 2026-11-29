# Base-table Query and Scan Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans.

**Goal** — Implement ordered, paginated base-table reads through the DynamoDB endpoint.

**Architecture** — Encode numbers in sort-key order and turn validated key conditions into redb range bounds. Both operations share page evaluation and the existing item expression code.

**Spec** — [Base-table Query and Scan](../specs/2026-11-29-query-and-scan-design.md)

1. Add a server test exercising numeric key ordering, forward and reverse pagination, and a deleted cursor. Update `keys.rs` and the shard format marker. Test negative values, zero, decimal equivalence, and exponent limits, and verify numbered point operations.
2. In `expressions/condition/key_conditions.rs`, convert the existing condition tree into a partition equality and optional sort-key range. Validate key types, name bindings, and query filters. Test comparison, prefix, closed interval, and invalid conditions.
3. Add `dynamodb/read_page.rs` for modern SDK request decoding, bounds, and page assembly. Add `Shard::read_page` to drive a redb range in one blocking read transaction. Test the pre-filter byte budget, empty filtered pages, count-only results, and cursor validation.
4. Verify Query and Scan using the AWS SDK. Update the README and run formatting, Clippy, the workspace suite, and the 100% production line and region coverage gate.
