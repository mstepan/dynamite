mod dynamodb;
mod shard;

use std::{convert::Infallible, net::SocketAddr, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use protocol::DEFAULT_ADDR;
use tokio::{net::TcpListener, sync::watch, task::JoinSet};

use shard::Shard;

#[derive(Parser)]
#[command(about = "Serve a DynamoDB-compatible endpoint over loopback HTTP")]
struct Args {
    db_path: PathBuf,
    #[arg(long, default_value_t = DEFAULT_ADDR)]
    listen: SocketAddr,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(
        args.listen.ip().is_loopback(),
        "--listen must use a loopback address"
    );

    let signal = tokio::signal::ctrl_c();
    tokio::pin!(signal);
    let shard = tokio::select! {
        biased;
        result = &mut signal => return result.context("Could not listen for Ctrl+C"),
        shard = Shard::open(args.db_path) => Arc::new(shard.context("Could not open shard")?),
    };
    let listener = TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("Could not listen on {}", args.listen))?;
    println!("Listening on {}", listener.local_addr()?);

    let (stop, shutdown) = watch::channel(());
    let mut connections = JoinSet::new();
    let result = loop {
        tokio::select! {
            biased;
            result = &mut signal => break result.context("Could not listen for Ctrl+C"),
            Some(result) = connections.join_next() => {
                if let Err(error) = result {
                    eprintln!("Connection task failed: {error}");
                }
            }
            accepted = listener.accept() => {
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
    drop(listener);
    drop(stop);
    while let Some(result) = connections.join_next().await {
        if let Err(error) = result {
            eprintln!("Connection task failed: {error}");
        }
    }
    result
}
