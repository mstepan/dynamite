# CLI table management

Start `dynamite-cli` without a table and manage tables from its existing stdin command loop. Remove the startup `--table` flag and the default AWS table. Keep local endpoint selection with `--addr` and explicit AWS mode with `--aws`.

## Approaches

The selected approach stores the current table in the CLI session. `use <table>` lets subsequent item commands keep their existing syntax, including multiword `put` values. Providing a table on each item command would make individual lines self-contained and add a table argument to every operation. Separate startup subcommands would give scripts individual process exit statuses and require a second command interface.

## Command behavior

| Command | Behavior |
| --- | --- |
| `create-table <table>` | Send `CreateTable` with on-demand billing and the string partition key `key`. Print `OK` when the endpoint accepts the request. |
| `list-tables` | Print table names one per line, following all pages. An empty list produces no output. |
| `delete-table <table>` | Send `DeleteTable`. On success, print `OK` and clear the selection if it names the deleted table. |
| `use <table>` | Select the name for this session and print `OK`. The next item operation checks the table through the configured endpoint. |

Table-management commands work before a table is selected. `put`, `get`, and `delete` without a selection report how to select a table. Creating a table leaves the selection as it was. API errors go to stderr and the session continues. AWS can accept creation before the table is ready for item operations.

The client uses the existing SDK and table APIs. The shard, storage format, and item command syntax stay the same. Tables with other key schemas remain available to SDK clients.

## Verification

Exercise table creation, listing, selection, item operations, deletion, and error recovery with the CLI and shard binaries. Keep the restart test and have it create its table through the CLI. Verify pagination with a controlled endpoint. Document the new startup and command sequence in the README. Run the workspace formatting, Clippy, Nextest, and production coverage checks.
