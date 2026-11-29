# Base-table Query and Scan

Dynamite will support ordered queries and sequential scans through the existing DynamoDB HTTP endpoint. SDK clients can page through base-table results with `ExclusiveStartKey` and `LastEvaluatedKey`.

## Storage and fresh shard files

Use redb range iteration for both operations. `Query` seeks to a partition prefix and optional sort-key bounds, then iterates in the direction requested by `ScanIndexForward`. `Scan` walks the table in storage order and seeks past the supplied cursor. Both operations use a redb read transaction on Tokio's blocking pool. Each page sees committed data, and each subsequent page opens a fresh read transaction.

Keep the existing partition prefix and the raw byte ordering of String and Binary sort keys. Encode Number sort keys as an ordered sign class, biased scientific exponent, and right-padded digits. Reverse the magnitude bytes for negative numbers. Equivalent decimal values produce the same key, and byte ordering matches numeric ordering across negative, zero, and positive values. Point operations and continuation keys use the same encoder.

Item 2 starts with fresh shard files. Bump the shard format marker and reject every initialized older-format shard, including older shards with empty tables, with a clear error. The server opens or creates a shard at the supplied new path.

Sorting an entire numeric partition per request would preserve the existing encoding but would revisit the partition on every page. Ordered range iteration seeks directly to the requested partition, sort interval, and cursor.

## API and pagination

- `Query` requires partition-key equality and supports one optional sort-key predicate using equality, comparison, `BETWEEN`, or `begins_with` where the key type permits it. Validate predicates against the table schema and reject references to primary-key attributes in the query filter.
- Reuse expression bindings, filter evaluation, and projections. Support `Count`, `ScannedCount`, and the applicable `Select` modes, including `COUNT`. Accept both `ConsistentRead` values.
- Apply `Limit` and the 1 MiB evaluation budget after key selection and before filtering or projection. Measure each full item with the shared logical item-size calculation used by writes, including decoded binary lengths. If the next item would exceed the byte budget, leave it for the next page. Return the complete primary key of the last evaluated item when a page stops at either budget, including an exact `Limit` boundary. A filtered page can be empty and still have a continuation key. Treat a valid cursor as an exclusive positional bound, including after its item is deleted. A `Query` cursor must match the requested partition and any sort-key predicate.
- The scope is base-table `Query` and sequential `Scan` with modern expressions. Secondary index reads, segmented Scan, legacy request fields, and consumed-capacity accounting belong to later compatibility work.

[AWS Query API](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_Query.html) · [AWS Scan API](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_Scan.html)

## Acceptance

Use the AWS SDK and wire-level tests to verify numeric ordering in both directions, String and Binary bounds, filtered empty pages, deleted continuation keys, count-only responses, and the pre-filter byte budget. Verify point lookups, updates, and deletes against the new encoding, rejection of an older shard file, and persistence across process restart. Run the full workspace suite, formatting, Clippy, and the 100% production line and region coverage gate.
