use std::{ops::ControlFlow, path::PathBuf};

use anyhow::Result;
use clap::{Parser, Subcommand};
use dynamite::Shard;

#[derive(Parser)]
#[command(about = "Open a local Dynamite shard and read commands from stdin")]
struct Args {
    db_path: PathBuf,
}

#[derive(Parser)]
#[command(name = "dynamite", no_binary_name = true)]
struct Input {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Insert or replace a value.
    Put {
        #[arg(allow_hyphen_values = true)]
        key: String,
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Read the value for a key.
    Get {
        #[arg(allow_hyphen_values = true)]
        key: String,
    },
    /// Remove a key.
    Delete {
        #[arg(allow_hyphen_values = true)]
        key: String,
    },
    /// Close the shard and exit.
    Exit,
}

pub(super) fn database_path() -> PathBuf {
    Args::parse().db_path
}

pub(super) async fn execute_line(shard: &Shard, line: &str) -> Result<ControlFlow<()>> {
    let line = line.trim();
    if line.is_empty() {
        return Ok(ControlFlow::Continue(()));
    }
    let input = match Input::try_parse_from(command_args(line)) {
        Ok(input) => input,
        Err(error) => {
            error.print()?;
            return Ok(ControlFlow::Continue(()));
        }
    };
    match input.command.execute(shard).await {
        Ok(flow) => Ok(flow),
        Err(error) => {
            eprintln!("{error:#}");
            Ok(ControlFlow::Continue(()))
        }
    }
}

fn command_args(line: &str) -> impl Iterator<Item = &str> {
    let (command, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim_start();
    let (first, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    // shortcut: the last argument is free text, revisit tokenization for commands with more fields.
    [command, first, tail.trim_start()]
        .into_iter()
        .filter(|arg| !arg.is_empty())
}

impl Command {
    async fn execute(self, shard: &Shard) -> Result<ControlFlow<()>> {
        match self {
            Self::Put { key, value } => {
                shard.put(key.as_bytes(), value.as_bytes()).await?;
                println!("OK");
            }
            Self::Get { key } => match shard.get(key.as_bytes()).await? {
                Some(value) => println!("{}", String::from_utf8_lossy(&value)),
                None => println!("(missing)"),
            },
            Self::Delete { key } => {
                shard.delete(key.as_bytes()).await?;
                println!("OK");
            }
            Self::Exit => return Ok(ControlFlow::Break(())),
        }
        Ok(ControlFlow::Continue(()))
    }
}
