use std::{net::SocketAddr, ops::ControlFlow};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use protocol::{DEFAULT_ADDR, MAX_REQUEST_BYTES, Request, Response, encode_line};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

#[derive(Parser)]
#[command(about = "Connect to a local Dynamite shard and read commands from stdin")]
struct StartupArgs {
    #[arg(long, default_value_t = DEFAULT_ADDR)]
    addr: SocketAddr,
}

#[derive(Parser)]
#[command(name = "dynamite-cli", no_binary_name = true)]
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
    /// Close the connection and exit.
    Exit,
}

pub(super) fn address() -> SocketAddr {
    StartupArgs::parse().addr
}

pub(super) async fn execute_line(
    connection: &mut BufReader<TcpStream>,
    line: &str,
) -> Result<ControlFlow<()>> {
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
    let request = match input.command {
        Command::Put { key, value } => Request::Put {
            key: key.into_bytes(),
            value: value.into_bytes(),
        },
        Command::Get { key } => Request::Get {
            key: key.into_bytes(),
        },
        Command::Delete { key } => Request::Delete {
            key: key.into_bytes(),
        },
        Command::Exit => return Ok(ControlFlow::Break(())),
    };
    let frame = encode_line(&request)?;
    if frame.len() > MAX_REQUEST_BYTES {
        eprintln!("Request exceeds the {MAX_REQUEST_BYTES}-byte limit");
        return Ok(ControlFlow::Continue(()));
    }
    connection
        .get_mut()
        .write_all(&frame)
        .await
        .context("Could not send request")?;
    let mut reply = Vec::new();
    connection
        .read_until(b'\n', &mut reply)
        .await
        .context("Could not read response")?;
    ensure!(
        reply.last() == Some(&b'\n'),
        "Shard disconnected before sending a complete response"
    );
    match serde_json::from_slice(&reply).context("Invalid response from shard")? {
        Response::Ok => println!("OK"),
        Response::Value { value } => println!("{}", String::from_utf8_lossy(&value)),
        Response::Missing => println!("(missing)"),
        Response::Error { message } => eprintln!("{message}"),
    }
    Ok(ControlFlow::Continue(()))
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
