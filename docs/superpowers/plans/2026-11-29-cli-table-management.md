# CLI Table Management Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans to implement this plan. Steps use checkboxes.

**Goal.** Create, list, delete, and select tables from the existing CLI session.

**Architecture.** The CLI holds an optional table name in its stdin loop. It sends table and item operations through the existing SDK client in either endpoint mode.

**Tech stack.** Rust 1.100.1, Tokio, Clap, and the AWS SDK for Rust.

**Spec.** [CLI table management](../specs/2026-11-29-cli-table-management-design.md)

## Global constraints

- Work directly on `main`. Keep server and storage behavior outside this milestone.
- Preserve multiword put values and the restart test. Require full production line and region coverage.

## Review focus

- Report item commands without a selection and continue reading stdin.
- Preserve the selection when creating a table or when deleting a different table.
- Clear the selection after deleting the selected table. Preserve it on API failure.
- Accept table names that start with a hyphen and keep `delete-table --help` safe.
- Follow list pagination and report list API failures.
- Keep AWS opt-in and verify table creation and subsequent reads through a shard restart.

## Implement and verify

- [x] Update `cli/tests/e2e.rs` to start without `--table`. Add `cli_manages_tables_in_a_session` to cover the empty list, missing selection, duplicate creation, switching tables, deletion, and continued command handling. Have `cli_commands_survive_a_server_restart` create and select its table through CLI commands. Add `cli_lists_all_table_pages` using the existing HTTP test listener pattern to check the request cursor and the list error. Run the new tests against the old CLI and verify it rejects startup without a table.
- [x] Remove the startup table argument from `cli/src/main.rs` and `cli/src/command.rs`. Pass `&mut Option<String>` to `execute_line`. Dispatch `CreateTable`, `ListTables`, and `DeleteTable` through the SDK, and assign the session selection in `Use`. Tell users to run `use <table>` before item commands. Print `OK` for mutations and selection, and stream all table names from the paginator.
- [x] Update `README.md` with the local create, list, select, and delete workflow and AWS startup instructions.
- [x] Run `cargo fmt --all`, `cargo fmt --all --check`, `cargo clippy --workspace --locked --all-targets -- -D warnings`, `cargo nextest run --workspace --locked`, and `cargo llvm-cov nextest --workspace --locked --no-cfg-coverage --fail-uncovered-lines 0 --fail-uncovered-regions 0 --show-missing-lines`. Review the diff against the approved design. Verify the broken-output regression found in review.
