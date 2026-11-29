# Backlog

- [ ] **Secondary indexes.** Support local and global secondary indexes in table creation and description, GSI creation and deletion through `UpdateTable`, and index-backed `Query` and `Scan`. Cover sparse entries, attribute projections, backfill during writes, and read consistency.
- [ ] **Batches and transactions.** Implement `BatchGetItem`, `BatchWriteItem`, `TransactGetItems`, and `TransactWriteItems`. Support partial batch results, request size limits, atomic transactions, cancellation errors, and idempotency tokens.
