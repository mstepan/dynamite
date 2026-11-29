# Workspace coverage implementation plan

> **For agentic workers:** Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task by task. Track each step with its checkbox.

**Goal** Require zero uncovered production lines and regions for every AI-assisted change and in GitHub Actions.

**Architecture** Nextest runs the workspace and its instrumented child binaries on the pinned toolchain. LLVM reports line and region counts. Local and CI verification use the same command.

**Tech stack** Rust 1.100.1, `llvm-tools-preview`, cargo-nextest, cargo-llvm-cov, and GitHub Actions on Linux.

**Spec** [Approved workspace coverage design](../specs/2026-11-29-workspace-coverage-design.md)

## Global constraints

- Use the pinned Rust toolchain and `--workspace --locked`. Include every instrumented production crate and binary, with no production exclusions or coverage-only builds of production code.
- Preserve the CLI, HTTP, and storage behavior. Keep the process-kill durability test and avoid live AWS calls in tests.
- Keep existing renames to `ShardStartupArgs` and `CliStartupArgs`. They were reviewed independently. Work directly on `main`.

## Review focus

- Invalid requests must not mutate storage, including bad inputs specific to each operation.
- Unreadable stored items and storage failures must return the established internal error response and leave the server able to handle subsequent requests.
- Bind failures, HTTP connection errors, and shutdown must remain deterministic without sleeps or reliance on externally occupied ports.
- Coverage must include the shard and CLI binaries launched by integration tests, even when the storage suite also builds the shard as a test binary.
- A passing test run with insufficient coverage must fail each threshold independently.

## Task 1. Close the coverage gaps

**Files** `cli/tests/e2e.rs`, `core-db/tests/server.rs`, `core-db/src/shard/tests.rs`, and any minimal changes in the production modules needed to exercise existing error handling.

**Interfaces** Keep `Shard::open`, `Shard::get`, `Shard::put`, `Shard::delete`, `dynamodb::handle`, and `command::execute_line` callable through their existing signatures. Keep the public CLI and HTTP interfaces unchanged.

- [x] Run the gate command from the spec. Expect a failing threshold with the existing suite. Capture `cargo llvm-cov report --json` and use its file summaries and region start positions to locate uncovered expressions. Record both counter totals. The initial reference is 40 uncovered lines and 79 uncovered regions.
- [x] Extend CLI tests. Put blank input before a successful command and assert it adds no output. Send `get` and `delete` with an oversized key and assert both display `ValidationException` while the following valid command succeeds. Exercise an input read failure with a child process and a deterministic input error, such as invalid UTF-8. Assert the executable reports `Could not read command` and exits unsuccessfully.
- [x] Extend HTTP tests. Assert the specific `ValidationException` for unsupported return settings, wrong key shape, absent partition key, empty attribute names, and oversized items. Exercise malformed and non-object bodies for all three operations. Assert that wrong routes and unsupported targets produce `UnknownOperationException` and that valid reads after these errors still succeed.
- [x] Extend startup and storage tests. Hold a test-owned loopback listener open and assert the shard reports its bind failure. Send an invalid HTTP request and assert the connection error leaves the server running. Seed a wrong-kind `redb` table and assert open fails without altering it. Seed unreadable item JSON and verify the SDK or raw wire sees `InternalServerError`. Use a focused test around blocking task failure and listener/task error handling for failures that require a deterministic injection point.
- [x] Rerun ordinary tests and coverage after each test group. For remaining regions at error propagation sites, use narrow, shared error handlers or deterministic fault seams where tests need them. Test both success and failure of newly factored paths. Preserve contextual messages and commit durability. Use the report to distinguish unexercised paths from function instantiation or source mapping artifacts before changing code.
- [x] Run the gate and inspect the per-file results. Expect all production binaries in the report and exactly zero uncovered lines and regions. If any remaining compiler region cannot be addressed within the approved design, record its location and behavior for review before changing scope.

## Task 2. Make the gate automatic

**Files** New `.github/workflows/coverage.yml`, `rust-toolchain.toml`, `AGENTS.md`, and `README.md`.

**Interface** Use the spec's coverage command in each verification entry point.

```sh
cargo llvm-cov nextest --workspace --locked --no-cfg-coverage \
  --fail-uncovered-lines 0 --fail-uncovered-regions 0 --show-missing-lines
```

- [x] Add `llvm-tools-preview` to the pinned toolchain. Add a Linux GitHub Actions job that installs `cargo-nextest` and `cargo-llvm-cov` and runs the coverage command for pushes to `main` and pull requests targeting `main`.
- [x] Add the command to `AGENTS.md` under Rust and verification. Require it to pass before completing every AI-assisted change. Document setup and local use in the README.
- [x] Run a reduced Nextest selection in a separate coverage target directory. Use `cargo llvm-cov report` there with `--fail-uncovered-lines 0` and `--fail-uncovered-regions 0` in separate invocations. Confirm both fail on the same incomplete report and keep the full-suite coverage data isolated.
- [x] Run `cargo fmt --all --check`, `cargo clippy --workspace --locked --all-targets -- -D warnings`, `cargo nextest run --workspace --locked`, and the full coverage command. Require all four to exit successfully. Check the workflow syntax and confirm its gate matches the local command.
- [x] Commit the verified coverage changes on `main` so newly published policy and CI land together with the passing suite.
