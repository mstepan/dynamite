mod command;

use std::io;

use anyhow::{Context, Result, ensure};
use tokio::{io::BufReader, net::TcpStream};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let addr = command::address();
    ensure!(
        addr.ip().is_loopback(),
        "--addr must use a loopback address"
    );
    let connection = TcpStream::connect(addr)
        .await
        .with_context(|| format!("Could not connect to shard at {addr}"))?;
    let mut connection = BufReader::new(connection);
    eprintln!("Connected to {addr}. Type help for commands.");

    for line in io::stdin().lines() {
        let line = line.context("Could not read command")?;
        if command::execute_line(&mut connection, &line)
            .await?
            .is_break()
        {
            break;
        }
    }
    Ok(())
}
