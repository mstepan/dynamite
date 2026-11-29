# DynamoDB item types and expressions

Dynamite applications can use document values, project attributes, and perform atomic conditional writes through their existing DynamoDB SDK clients. This milestone covers `PutItem`, `GetItem`, `DeleteItem`, and `UpdateItem`.

## Approach

Share document paths, expression tokenization, and typed values across operations. Per-operation parsers would give each operation its own implementation of alias resolution and document traversal and duplicate work for later query filters. Keep the shared code limited to the expression features used by this milestone.

## Item and expression behavior

- Extend the existing AWS JSON item representation with Boolean, Null, Map, List, and the three scalar set types. Validate recursively, enforce document depth and item size, and retain exact decimal and binary semantics. Preserve the current primary-key types and byte encoding so existing shard files open directly.
- Bind expression name and value placeholders, validate document paths and expression syntax, and surface invalid requests as `ValidationException`. Support documented modern condition operators and functions, projections, and update actions. Update operands read the pre-update item. An update can create an item from the supplied primary key. An update that only removes attributes leaves a missing item absent. The primary-key attributes cannot be modified.
- A mutation reads its old item, evaluates its condition, applies the requested change, and captures return values inside one redb write transaction on Tokio's blocking pool. On condition failure, return `ConditionalCheckFailedException` and include the old item when requested and present. On success, acknowledge after durable commit. Project a `GetItem` result from a single committed read.
- Implement the operation-specific `ReturnValues` and `ReturnValuesOnConditionCheckFailure` modes. The `UPDATED_OLD` and `UPDATED_NEW` responses project the modified paths against the corresponding item snapshot. The current capacity and item collection metrics options retain their existing defaults and constraints. Legacy expression parameters and the second milestone's `Query` and `Scan` belong to separate work.

## Acceptance

Exercise document round trips, nested projections, updates against the pre-update item, decimal arithmetic, bad expressions, key protection, and old and new return values. Confirm one winner for concurrent conditional writes and verify acknowledged updates after a process restart. Run the full workspace test suite, formatting and Clippy checks, and require full production line and region coverage.
