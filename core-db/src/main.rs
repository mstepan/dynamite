mod dynamodb;
mod shard;
#[cfg(test)]
mod tests;

use std::{
    convert::Infallible,
    future::poll_fn,
    io,
    net::SocketAddr,
    path::PathBuf,
    pin::{Pin, pin},
    sync::Arc,
    task::{Context as TaskContext, Poll},
};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::watch,
    task::{JoinError, JoinSet},
};

use shard::Shard;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

type Shutdown<'a> = Pin<&'a mut dyn Future<Output = io::Result<()>>>;
type Accept = dyn FnMut(&mut TaskContext<'_>) -> Poll<io::Result<(TcpStream, SocketAddr)>>;

#[derive(Parser)]
#[command(about = "Serve a DynamoDB-compatible endpoint over HTTP")]
struct ShardStartupArgs {
    db_path: PathBuf,
    #[arg(long, default_value = "127.0.0.1:7345")]
    listen: SocketAddr,
    /// Allow --listen outside loopback. The endpoint accepts dummy credentials.
    #[arg(long)]
    allow_non_loopback: bool,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    run(
        ShardStartupArgs::parse(),
        pin!(tokio::signal::ctrl_c()),
        &|addr| println!("Listening on {addr}"),
    )
    .await
}

async fn run(
    args: ShardStartupArgs,
    mut signal: Shutdown<'_>,
    ready: &dyn Fn(SocketAddr),
) -> Result<()> {
    ensure!(
        args.listen.ip().is_loopback() || args.allow_non_loopback,
        "--listen must use a loopback address unless --allow-non-loopback is set"
    );

    let shard = tokio::select! {
        biased;
        result = &mut signal => return result.context("Could not listen for Ctrl+C"),
        shard = Shard::open(args.db_path) => Arc::new(shard.context("Could not open shard")?),
    };
    let (listener, addr) = TcpListener::bind(args.listen)
        .await
        .and_then(|listener| listener.local_addr().map(|addr| (listener, addr)))
        .with_context(|| format!("Could not listen on {}", args.listen))?;
    ready(addr);
    serve(shard, Box::new(move |cx| listener.poll_accept(cx)), signal).await
}

async fn serve(shard: Arc<Shard>, mut accept: Box<Accept>, mut signal: Shutdown<'_>) -> Result<()> {
    let (stop, shutdown) = watch::channel(());
    let mut connections = JoinSet::new();
    let result = loop {
        tokio::select! {
            biased;
            result = &mut signal => break result.context("Could not listen for Ctrl+C"),
            Some(result) = connections.join_next() => log_connection_task(result),
            accepted = poll_fn(&mut accept) => {
                let (connection, _) = match accepted.context("Could not accept connection") {
                    Ok(accepted) => accepted,
                    Err(error) => break Err(error),
                };
                let shard = Arc::clone(&shard);
                let mut shutdown = shutdown.clone();
                connections.spawn(async move {
                    let service = service_fn(|request| async {
                        Ok::<_, Infallible>(dynamodb::handle(&shard, request).await)
                    });
                    let connection = http1::Builder::new()
                        .serve_connection(TokioIo::new(connection), service);
                    tokio::select! {
                        biased;
                        _ = shutdown.changed() => {},
                        result = connection => {
                            if let Err(error) = result {
                                eprintln!("Connection closed: {error:#}");
                            }
                        }
                    }
                });
            }
        }
    };
    drop(accept);
    drop(stop);
    while let Some(result) = connections.join_next().await {
        log_connection_task(result);
    }
    result
}

fn log_connection_task(result: Result<(), JoinError>) {
    if let Err(error) = result {
        eprintln!("Connection task failed: {error}");
    }
}
