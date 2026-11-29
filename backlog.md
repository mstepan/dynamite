# Backlog

- [ ] **Secondary indexes.** Support local and global secondary indexes in table creation and description, GSI creation and deletion through `UpdateTable`, and index-backed `Query` and `Scan`. Cover sparse entries, attribute projections, backfill during writes, and read consistency.
- [ ] **Batches and transactions.** Implement `BatchGetItem`, `BatchWriteItem`, `TransactGetItems`, and `TransactWriteItems`. Support partial batch results, request size limits, atomic transactions, cancellation errors, and idempotency tokens.
- [ ] **Raft consensus core and leader election.** Implement Raft-based leader election and a consistent core for cluster coordination.
- [ ] **Cluster consistent hash ring.** Store the external consistent hash ring within the cluster and use Raft to commit ring changes consistently across nodes.
- [ ] **Replication design.** Design synchronous and asynchronous replication and hinted handoff, including acknowledgement rules, failure handling, and recovery.
- [ ] **Internal consistent hash ring and shared-nothing sharding.** Design an internal consistent hash ring within each node/shard, with one worker thread per available CPU and an assigned internal hash range per thread. Follow the ScyllaDB-style shared-nothing approach to avoid contention between workers within a single shard. Define ownership of storage and requests and how work is routed between workers.
