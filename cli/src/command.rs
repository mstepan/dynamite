use std::{net::SocketAddr, ops::ControlFlow};

use anyhow::{Context, Result};
use aws_sdk_dynamodb::{Client, types::AttributeValue};
use clap::{Parser, Subcommand};

const KEY_ATTRIBUTE: &str = "key";
const VALUE_ATTRIBUTE: &str = "value";

#[derive(Parser)]
#[command(about = "Read item commands from stdin and send them to Dynamite or AWS DynamoDB")]
pub(super) struct CliStartupArgs {
    /// Use a different local loopback address (default: 127.0.0.1:7345).
    #[arg(long, conflicts_with = "aws")]
    pub(super) addr: Option<SocketAddr>,
    /// Use AWS DynamoDB with the standard AWS configuration and credentials.
    #[arg(long)]
    pub(super) aws: bool,
    /// Use the named table. In AWS mode, defaults to dynamite.
    #[arg(long, required_unless_present = "aws")]
    pub(super) table: Option<String>,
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
    /// Exit the CLI.
    Exit,
}

pub(super) async fn execute_line(
    client: &Client,
    table: &str,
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
    match input.command {
        Command::Put { key, value } => {
            client
                .put_item()
                .table_name(table)
                .item(KEY_ATTRIBUTE, AttributeValue::S(key))
                .item(VALUE_ATTRIBUTE, AttributeValue::S(value))
                .send()
                .await
                .context("PutItem failed")?;
            println!("OK");
        }
        Command::Get { key } => {
            let output = client
                .get_item()
                .table_name(table)
                .key(KEY_ATTRIBUTE, AttributeValue::S(key))
                .send()
                .await
                .context("GetItem failed")?;
            if let Some(item) = output.item() {
                let value = item
                    .get(VALUE_ATTRIBUTE)
                    .and_then(|value| value.as_s().ok())
                    .context("Item is missing its string `value` attribute")?;
                println!("{value}");
            } else {
                println!("(missing)");
            }
        }
        Command::Delete { key } => {
            client
                .delete_item()
                .table_name(table)
                .key(KEY_ATTRIBUTE, AttributeValue::S(key))
                .send()
                .await
                .context("DeleteItem failed")?;
            println!("OK");
        }
        Command::Exit => return Ok(ControlFlow::Break(())),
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
