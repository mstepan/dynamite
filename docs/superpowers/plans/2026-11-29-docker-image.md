# Docker image implementation plan

> **For agentic workers:** Use superpowers:executing-plans and track steps with checkboxes.

**Goal:** Run the Dynamite shard on a Docker bridge network with optional host port publishing.

**Architecture:** The image opts into a non-loopback listener. A musl builder produces a static shard binary for the scratch runtime.

**Tech stack:** Rust, Cargo, Tokio, redb, Docker, musl.

**Spec:** [Docker image design](../specs/2026-11-29-docker-image-design.md).

## Constraints

Use the pinned toolchain, the locked workspace, and `main`. Keep the existing local listener policy unless the caller explicitly opts in. Preserve the database restart tests and require full production line and region coverage.

## 1. Make the container listen address opt-in

- [x] In `core-db/tests/server.rs`, add an executable test that launches with `--listen 0.0.0.0:0 --allow-non-loopback`, checks the reported wildcard address, calls `ListTables` over loopback at the assigned port, and stops the process. Keep the existing test for rejection without the flag. Run the new test against the old binary and confirm it fails before readiness.
- [x] In `core-db/src/main.rs`, add `ShardStartupArgs::allow_non_loopback` with a false default and require it when the listen IP is outside loopback. Update the startup fixtures in `core-db/src/tests.rs`. Run the opt-in and rejection tests.

## 2. Package and verify the image

- [x] Add `Dockerfile` and `.dockerignore` at the repository root. Build `dynamite-shard` in release mode on musl using `rust-toolchain.toml`. The scratch stage runs the shard with an unprivileged UID, a writable `/data` directory, `SIGINT` shutdown, and `0.0.0.0:7345` as the opt-in listen address.
- [x] In `README.md`, document the image build, a named bridge network and volume, and optional `-p 127.0.0.1:7345:7345`. Explain that peers on the network can access the endpoint and that it accepts dummy credentials.
- [x] Build the image. Create a table from a peer container without publishing a host port, stop the shard and confirm a zero exit status, then recreate it with the same volume and a loopback port mapping. List the table over the published port.
- [x] Run the repository's rustfmt, Clippy, nextest, and LLVM coverage commands. Review the diff against the design before handoff.
