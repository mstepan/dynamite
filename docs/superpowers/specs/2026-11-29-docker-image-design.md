# Docker image for the Dynamite shard

Package `dynamite-shard` in a two-stage Dockerfile for local development. Containers on a dedicated Docker bridge network can use the shard by container name. Developers can optionally publish port 7345 on host loopback for clients running outside Docker.

## Approaches

- Keep the shard loopback-only and use host networking. This requires host-network support and leaves ordinary Docker port publishing unavailable.
- Use a bridge network and have the image explicitly opt into listening on the container's network interface. This is the selected approach. Peer containers can reach the shard without publishing a host port.

## Build and runtime

- Build only the `dynamite-shard` binary in a Linux musl builder. Use the Rust version pinned in `rust-toolchain.toml` and build the release binary with `--locked`. Copy the statically linked binary into `FROM scratch` and run it directly.
- Use `/data/shard.db` as the image's default database path and document mounting a named volume at `/data`. Run the shard as a numeric, unprivileged user with write access to the image's data directory. Set Docker's stop signal to `SIGINT` so `docker stop` uses the shard's existing graceful-shutdown path.
- Keep `127.0.0.1:7345` as the standalone default. Require a separate `--allow-non-loopback` flag for a non-loopback `--listen` address. The image opts in with `--listen 0.0.0.0:7345`. The endpoint accepts dummy credentials, so the documented network should contain trusted containers and the host publishing example should bind `127.0.0.1` explicitly.

## Verification

Keep rejection coverage for a non-loopback address without the flag. Test the opt-in through the executable. Build the image and verify DynamoDB requests from a peer container and through a loopback-published host port. Stop and recreate the container with the same volume, then verify a table created before shutdown is still present. Run the repository's format, Clippy, nextest, and full line and region coverage checks.
