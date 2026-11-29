# Dynamite single-node storage

Dynamite starts as one shard on one node. The first milestone establishes the storage contract and verifies that successful mutations survive a process restart. It lives in the existing `dynamite` folder.

## Approach

The selected starting point is a single durable shard. A replicated shard would exercise failover earlier and require a consensus implementation and transport. A routing prototype would exercise key ownership earlier and leave write durability for a later milestone.

The proposed implementation is an embedded Rust library backed by one `redb` file. `redb` provides transactional writes and immediate durability. A custom write-ahead log would give Dynamite control of the on-disk format and require its own recovery and corruption handling. Keep the storage engine inside the shard implementation so its types stay out of the public API. [redb durability documentation](https://docs.rs/redb/latest/redb/enum.Durability.html)

Use Rust 2024 edition, pin Rust and Cargo to stable 1.100.1 for reproducible builds, and use Tokio 1.54.1 as the runtime. Run synchronous storage calls on Tokio's blocking pool. [Rust release](https://blog.rust-lang.org/2026/11/27/Rust-1.100.1/), [Tokio release](https://github.com/tokio-rs/tokio/releases/tag/tokio-1.54.1)

## Storage contract

- `open(path)` opens or creates the shard file.
- `put(key, value)` inserts or replaces a value. Keys and values are bytes.
- `get(key)` returns the stored value or `None` when the key is absent.
- `delete(key)` removes the value. Deleting an absent key succeeds.
- Each mutation acknowledges success after its transaction commits durably. An operation that encounters a storage error returns it to the caller.

## Acceptance

Start a child process, wait for it to report successful puts, an overwrite, and a delete, then terminate it without a graceful database shutdown. Reopen the same file and verify that the inserted and overwritten values survived and that the deleted key is absent. Exercise reads and deletion of a missing key through the public API.

Networking, Raft, the consistent hashing ring, seed-node consensus, and gossip are future milestones. This test covers process restart.
