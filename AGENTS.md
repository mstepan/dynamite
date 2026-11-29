# Dynamite contributor instructions

## Design workflow

- Use Superpowers for design and implementation planning. Do not use OpenSpec for this repository.
- Save Superpowers designs in `docs/superpowers/specs/` and implementation plans in `docs/superpowers/plans/`. Follow the existing `YYYY-MM-DD-<topic>.md` naming convention, with `-design` appended to design filenames.
- Work one milestone at a time. Review architecture choices with the user before implementing them so they can adjust the design as the database evolves.

## Git workflow

- Make changes directly on `main`.
- Use meaningful commit messages. Reviewed and approved changes may be pushed to `origin`.

## Rust and verification

- Use the Rust and Cargo version pinned in `rust-toolchain.toml` and Tokio as the async runtime. Run synchronous storage calls on Tokio's blocking pool.
- Define library errors with `thiserror`. Executable `main` functions may return `anyhow::Result<()>`.
- Use rustfmt for formatting (`cargo fmt --all`) and check formatting with `cargo fmt --all --check`.
- Use Clippy for static analysis with `cargo clippy --workspace --locked --all-targets -- -D warnings`.
- Use cargo-nextest for test runs. Run the full suite with `cargo nextest run --workspace --locked`.
- Before completing every AI-assisted change, require 100% production line and region coverage. Run `cargo llvm-cov nextest --workspace --locked --no-cfg-coverage --fail-uncovered-lines 0 --fail-uncovered-regions 0 --show-missing-lines` and require it to pass.
- Keep the process restart test when changing persistence or the point at which a mutation returns success.
