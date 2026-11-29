# Local shard CLI implementation plan

Implement the [local shard CLI design](../specs/2026-11-29-local-shard-cli-design.md) in the existing Cargo package.

- Add process-level tests in `tests/cli.rs` for multiple commands, persistence after reopening, and SIGINT with stdin still open. Run them against the initial binary target before implementing the loop.
- Implement the Tokio command loop in `src/main.rs` using the existing shard API. Add `anyhow` and the Tokio features the binary needs. Update the README with the command syntax and `AGENTS.md` with the reviewed Git workflow.
- Run rustfmt, Clippy, and the full suite through cargo-nextest.
