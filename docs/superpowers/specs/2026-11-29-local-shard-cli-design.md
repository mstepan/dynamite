# Local shard CLI

Run `cargo run -- <db-path>` to open one shard and keep it available for commands on standard input. The binary uses the existing `Shard` API, Tokio, and `anyhow` at the entry point.

The selected approach is a persistent command loop. It supports `put <key> <value>`, `get <key>`, `delete <key>`, `help`, and `exit`. Keys are single text tokens and values may contain spaces. The shell prints `OK` for mutations and `(missing)` for missing keys. Invalid commands report an error and leave the session running.

Ctrl+C, `exit`, and end of input close the shard. A write already in progress finishes before shutdown. Read terminal input on a dedicated thread so waiting for a line cannot hold up process shutdown.

Exercise the binary with multiple commands in one session, reopen its file, and verify that Ctrl+C exits successfully while stdin is still open.
