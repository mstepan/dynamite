# Mimalloc design

Use mimalloc as the Rust global allocator for `dynamite-cli` and `dynamite-shard`. Each executable owns its allocator declaration and inherits the `mimalloc` dependency from the workspace manifest.

## Approaches

Mimalloc provides a drop-in Rust global allocator and follows the project's Rust application guidance. Jemalloc offers the same integration through `tikv-jemallocator`. The approved choice is mimalloc for both binaries.

Verify both binaries link mimalloc, pass the existing workspace checks, and preserve the shard's static Alpine build. Runtime performance and memory usage require workload measurements.
