# Named tables on a single shard

## Scope

Applications can create, discover, and delete their own tables through the DynamoDB API. Each table has a named partition key and may have a named sort key. Both keys independently support String, Number, and Binary. The shard remains one loopback server with one redb database file. Fresh files start with zero tables.

This milestone adds `CreateTable`, `DescribeTable`, `ListTables`, and `DeleteTable`, and extends `PutItem`, `GetItem`, and `DeleteItem` to use the requested table's key schema. Query, scan, updates, batch operations, transactions, expressions, secondary indexes, and other service features need their own milestones. Replication, routing, and distributed storage are outside this work.

## Approaches

- Use a persistent catalog and one internal redb item table per DynamoDB table. The catalog provides schema and discovery. A single redb transaction can drop an internal table and remove its catalog entry together. This is the selected design.
- Use a persistent catalog and a shared item table keyed by table name and primary key. This also fits one file, but deleting a table requires removing every row in its key range and makes table boundaries part of every item key encoding.

## DynamoDB API

- `CreateTable` accepts a plain DynamoDB table name, exactly one `HASH` key followed by at most one `RANGE` key, and matching `AttributeDefinitions`. Validate key names, types and order, duplicate or unused definitions, and table names. An omitted `BillingMode` selects `PROVISIONED`, which requires positive read and write capacity units. `PAY_PER_REQUEST` disallows provisioned throughput. The shard stores and reports these settings as metadata without throttling. Reject unsupported options before writing. Return `TableDescription` with `ACTIVE` once the durable creation commits. A duplicate name returns `ResourceInUseException`. [CreateTable](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_CreateTable.html) · [KeySchemaElement](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_KeySchemaElement.html)
- `DescribeTable` returns `Table` with the name, status, key definitions, and applicable billing metadata. `ListTables` returns `TableNames` in ascending name order, supports limits from 1 through 100 with a default of 100, and starts strictly after `ExclusiveStartTableName`. Include `LastEvaluatedTableName` when more names are available. `DeleteTable` removes the table and its items before returning `TableDescription` with `DELETING`. Describe, delete, and item requests for missing tables return `ResourceNotFoundException`. Recreating a deleted name starts with an empty table. [DescribeTable](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_DescribeTable.html) · [ListTables](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_ListTables.html) · [DeleteTable](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_DeleteTable.html)
- `PutItem` replaces the whole item. `GetItem` and `DeleteItem` require exactly the declared key attributes. An absent item still yields an empty result for either operation. Validate both key types and require 1–2,048 bytes for a String or Binary partition key and 1–1,024 bytes for a String or Binary sort key. Decode Binary from base64 and use the decoded bytes as its identity. Parse Number as exact decimal, enforce DynamoDB's precision and range, and store a compact decimal spelling. Equivalent spellings such as `1`, `1.0`, and `1e0` address the same item. Support top-level String, Number, and Binary attributes and keep the 400 KiB item limit. Count decoded bytes for Binary and estimate Number size as one byte plus half the normalized significant digit count rounded up. Preserve the existing unconditional item operation options and strict request decoding. [DynamoDB constraints](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/Constraints.html) · [DynamoDB item sizes](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/CapacityUnitCalculations.html)

## Storage and file compatibility

Keep the catalog and item tables in the same redb file. Reserve an internal name prefix for item tables. Store items as DynamoDB JSON and use a collision-free binary primary key built from the partition key and optional sort key in schema order. Frame the partition component so all items in one partition can share a byte prefix. Preserve byte order for String and Binary sort keys. Decimal key identity must be canonical in this milestone. Numeric range ordering can be designed with `Query`.

Look up the schema and access its items in the same read snapshot or write transaction. Create and delete the catalog entry and item table in one transaction. This prevents a concurrent write from using the schema of a deleted table after the name is recreated. Run synchronous storage calls on Tokio's blocking pool and acknowledge mutations only after their durable commit.

Opening a fresh file creates the catalog. Opening a shard in an older format fails before readiness and leaves its data intact. Use a new file for this milestone. Reserve the former `items` slot with a format marker incompatible with older binaries to prevent accidental downgrade.

## CLI and workspace

Accept `--table` in local mode and require it for the local text client. Preserve the AWS-mode default and its credential configuration. Keep the existing text commands for tables with the String partition key `key` and the String attribute `value`. Use the AWS SDK directly to manage tables and work with other key schemas. Document table creation and provide an SDK example with a composite key.

Remove the `protocol` crate and its Cargo and README references. Each binary declares the default `127.0.0.1:7345` endpoint. The CLI owns its text attribute names, and the server uses the table catalog for schema names.

## Acceptance

- An official AWS SDK client creates and describes tables with supported key types, lists them across pages, and deletes them. The CLI reads and writes a caller-named local table with the text schema.
- Cover duplicate names, invalid schemas and options, exact decimal equality, decoded binary keys, mismatched key types, missing and extra key attributes, and distinct sort keys under one partition key. Verify that two tables can store the same primary key independently. Deleting and recreating a table must leave it empty.
- Keep the existing process restart test and extend persistence checks to acknowledged table creation and deletion, composite-key mutations, and rejection of older shard formats without modifying their data.
- Run the pinned Rust toolchain's formatting and Clippy checks, the full locked workspace nextest suite, and the required 100% production line and region coverage check.
