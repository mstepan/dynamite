mod command;

use std::{io, thread};

use anyhow::{Context, Result};
use dynamite::Shard;
use tokio::sync::mpsc;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let path = command::database_path();

    let shutdown = tokio::signal::ctrl_c();
    tokio::pin!(shutdown);
    let shard = tokio::select! {
        biased;
        signal = &mut shutdown => {
            signal?;
            return Ok(());
        }
        shard = Shard::open(path) => shard.context("Could not open shard")?,
    };

    let (send_cmd, mut receive_cmd) = mpsc::channel(1);
    // A terminal read may stay blocked after Ctrl+C, so keep it outside the runtime.
    thread::Builder::new()
        .name("dynamite-stdin".into())
        .spawn(move || {
            for line in io::stdin().lines() {
                let failed = line.is_err();
                if send_cmd.blocking_send(line).is_err() || failed {
                    break;
                }
            }
        })?;
    eprintln!("Shard open. Type help for commands.");

    loop {
        let line = tokio::select! {
            biased;
            signal = &mut shutdown => {
                signal?;
                break;
            }
            line = receive_cmd.recv() => line,
        };
        let Some(line) = line else { break };
        let line = line.context("Could not read command")?;
        if command::execute_line(&shard, &line).await?.is_break() {
            break;
        }
    }
    Ok(())
}
