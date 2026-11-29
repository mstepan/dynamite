# DynamoDB item API

Dynamite's long-term goal is to be a full replacement for AWS DynamoDB. The first compatibility milestone lets the official AWS SDK for Rust use Dynamite as an endpoint for basic item operations. The same SDK powers the interactive CLI against either Dynamite or AWS DynamoDB.

## Approach

Start with one preconfigured table, as selected. This exercises the real SDK and the DynamoDB wire protocol with the shard's existing durable read and write primitives. An initial milestone with `CreateTable` and `DescribeTable` would also need a durable table catalog and table lifecycle semantics. Table provisioning and discovery belong in a later milestone.

## Shard endpoint

- Serve HTTP `POST /` over loopback at the existing address, using DynamoDB's AWS JSON 1.0 request and response format and `X-Amz-Target` operation names. Retire the newline-delimited JSON protocol. Keep the existing listener option, readiness output, and Ctrl+C behavior. The endpoint accepts locally signed SDK requests with dummy credentials. The listener stays on loopback, where callers share access to the table. [DynamoDB wire protocol](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/Programming.LowLevelAPI.html)
- Expose one table named `dynamite` with a string partition key named `key`. Allow other string attributes, including the CLI's `value` attribute. Require a nonempty partition key of at most 2,048 UTF-8 bytes and enforce DynamoDB's 400 KiB string item size limit. Apply a 3 MiB HTTP body limit to accommodate escaped JSON strings. [DynamoDB constraints](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/Constraints.html)
- Implement unconditional `PutItem`, `GetItem`, and `DeleteItem`. A put replaces the whole item, a missing read omits `Item`, and deleting a missing item succeeds. Accept either `ConsistentRead` value and read committed data in both cases. Support the default `NONE` settings for return values and capacity options. Reject unsupported request parameters before applying mutations, including condition expressions. [PutItem](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_PutItem.html) · [GetItem](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_GetItem.html) · [DeleteItem](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_DeleteItem.html)
- Return AWS JSON errors that the SDK can decode. Use `ValidationException` for invalid item shapes and unsupported parameters, `ResourceNotFoundException` for a different table, and `InternalServerError` for storage failures. Return an operation error for unsupported targets. [DynamoDB error handling](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/Programming.Errors.html)

## Storage and upgrade

Keep `redb`, Tokio's blocking pool for storage work, and immediate durability for mutations. Store item attributes as JSON strings in the internal `items` table, keyed by the UTF-8 partition key bytes. On first open of a legacy file, rename its byte-valued `items` table to an archive and copy its records into the new string-valued `items` table as `key` and `value` string attributes. Make the rename and copy one durable transaction. If a legacy record contains non-UTF-8 bytes or breaches the new key or item limits, abort the upgrade and report the incompatible file before serving.

The new value type makes an older shard binary fail when it opens the upgraded `items` table. This prevents it from serving stale data. To return to the old binary, restore a pre-upgrade backup. The archived table contains the data at upgrade time.

## CLI

- Use `aws-sdk-dynamodb` for `put`, `get`, and `delete`. Preserve the command syntax, multiword values, `OK`, `(missing)`, `help`, and `exit`. `get` prints the string `value` and reports a command error if an existing item lacks that string attribute.
- Default to local Dynamite with fixed dummy credentials and a local SDK region, and keep `--addr` for a different loopback address. Use `--aws` to select real AWS credentials and region from the standard SDK configuration chain. An optional `--table` in AWS mode selects an existing table with the same key schema and defaults to `dynamite`. Disallow combining `--aws` and `--addr`. [AWS SDK for Rust endpoint configuration](https://docs.aws.amazon.com/sdk-for-rust/latest/dg/endpoints.html)

## Acceptance

- Run the interactive CLI and a separate official Rust SDK client against the same shard. Verify reads of the other client's writes, full item replacement, deletes, missing reads, and AWS error decoding. Confirm that an unsupported conditional mutation leaves the stored item intact.
- Restart the shard on the same file and verify acknowledged writes and deletes through the SDK. Keep the existing storage crash-recovery test. Exercise migration from a legacy file, including the safe failure path for unrepresentable data. Confirm that the legacy table definition is rejected after a successful upgrade.
- Verify the loopback restriction and Ctrl+C with an idle connection. Verify that the CLI defaults to local credentials and requires `--aws` to use the AWS configuration. Run the repository's formatting, Clippy, and nextest checks on the pinned toolchain.
