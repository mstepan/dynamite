# Shard and client workspace implementation plan

Implement the approved [workspace design](../specs/2026-11-29-shard-client-workspace-design.md) on `main`.

- Move storage into a private `core-db/src/shard.rs` module, with direct storage tests alongside it. Keep the shard server as a binary target and its startup test as an integration test. Keep the CLI and its end-to-end tests under `cli`.
- Define the tagged JSON messages in `protocol/src/lib.rs`. Keep frame reading, the shard listener, and shutdown in `core-db/src/main.rs`. Keep interactive commands in `cli/src/command.rs`.
- Update the README and contributor commands for the workspace. Run rustfmt, Clippy, and Nextest across the workspace.
