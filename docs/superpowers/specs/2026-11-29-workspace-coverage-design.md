# Workspace coverage enforcement

Dynamite will require 100% line coverage and 100% region coverage for the workspace's instrumented production Rust code. LLVM counts source regions separately, so executing one expression on a line can leave another region on that line uncovered.

## Approach

Use `cargo-llvm-cov` with the existing workspace-wide Nextest suite and the LLVM tools for the pinned Rust toolchain. A line-only threshold would leave separately counted regions unverified. The selected gate rejects either an uncovered line or an uncovered region, using integer counts so the decision does not depend on display rounding. [cargo-llvm-cov coverage options](https://github.com/taiki-e/cargo-llvm-cov)

Use one command for local verification and a GitHub Actions check on Linux. Add the same command to `AGENTS.md` as a required check before completing every AI-assisted change. Run the CI check on pushes to `main` and pull requests targeting `main`. A failed threshold fails the check. This repository's direct-on-`main` workflow continues to apply.

```sh
cargo llvm-cov nextest --workspace --locked --no-cfg-coverage \
  --fail-uncovered-lines 0 --fail-uncovered-regions 0 --show-missing-lines
```

## Measurement and tests

- Count source-based coverage across all workspace crates and both production binaries. Include profiles from subprocesses launched by integration tests. Test harnesses and dependencies are outside the production metric. Use no production file exclusions or instrumentation opt-outs.
- Use Rust 1.100.1 with its matching `llvm-tools-preview` component, Nextest, and `cargo-llvm-cov`. Document how to install the coverage tools and rerun the check locally. Keep the existing formatting, Clippy, and Nextest checks and retain the process-kill durability test.
- Add behavioral tests for uncovered CLI, HTTP, startup, and storage paths. Use deterministic local fixtures for failures such as bind errors, invalid requests, and incompatible or corrupt stored state. Keep real AWS calls out of the suite.
- For errors that are hard to reproduce at the operating-system boundary, use focused tests around the error-handling logic where practical. Preserve production error handling and existing behavior. If a remaining counter cannot be exercised or accounted for, identify the specific compiler-reported region before proposing a change in scope.

## Acceptance

- The full locked suite passes. The coverage command reports zero uncovered lines and zero uncovered regions.
- A deliberately reduced test selection makes the same thresholds fail. Test both thresholds against the reduced report so each failure condition is verified independently.
- `AGENTS.md` requires a passing coverage check before an agent completes a change.
- The GitHub Actions workflow runs the same gate and displays the coverage summary in its logs.
