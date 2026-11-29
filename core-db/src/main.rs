mod shard;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use protocol::{DEFAULT_ADDR, MAX_REQUEST_BYTES, Request, Response, encode_line};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::JoinSet,
};

use shard::Shard;

#[derive(Parser)]
#[command(about = "Serve a local Dynamite shard over loopback TCP")]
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
                let shutdown = shutdown.clone();
                connections.spawn(async move {
                    if let Err(error) = serve(&shard, connection, shutdown).await {
                        eprintln!("Connection closed: {error:#}");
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

async fn serve(
    shard: &Shard,
    mut connection: TcpStream,
    mut shutdown: watch::Receiver<()>,
) -> Result<()> {
    let (read, mut write) = connection.split();
    let mut reader = BufReader::new(read);
    let mut line = Vec::new();

    loop {
        line.clear();
        let mut frame = (&mut reader).take(MAX_REQUEST_BYTES as u64);
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            result = frame.read_until(b'\n', &mut line) => { result?; }
        }
        if line.last() != Some(&b'\n') {
            break;
        }

        let response = match serde_json::from_slice(&line) {
            Ok(request) => apply(shard, request)
                .await
                .unwrap_or_else(|error| Response::Error {
                    message: error.to_string(),
                }),
            Err(error) => Response::Error {
                message: format!("Invalid request: {error}"),
            },
        };
        let reply = encode_line(&response)?;
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            result = write.write_all(&reply) => result?,
        }
    }
    Ok(())
}

async fn apply(shard: &Shard, request: Request) -> Result<Response, shard::Error> {
    let response = match request {
        Request::Put { key, value } => {
            shard.put(&key, &value).await?;
            Response::Ok
        }
        Request::Get { key } => match shard.get(&key).await? {
            Some(value) => Response::Value { value },
            None => Response::Missing,
        },
        Request::Delete { key } => {
            shard.delete(&key).await?;
            Response::Ok
        }
    };
    Ok(response)
}
