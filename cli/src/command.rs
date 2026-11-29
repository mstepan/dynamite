use std::{
    io::{self, Write},
    net::SocketAddr,
    ops::ControlFlow,
};

use anyhow::{Context, Result};
use aws_sdk_dynamodb::{
    Client,
    types::{
        AttributeDefinition, AttributeValue, BillingMode, KeySchemaElement, KeyType,
        ScalarAttributeType,
    },
};
use clap::{Parser, Subcommand};

const KEY_ATTRIBUTE: &str = "key";
const VALUE_ATTRIBUTE: &str = "value";

#[derive(Parser)]
#[command(about = "Read commands from stdin and send them to Dynamite or AWS DynamoDB")]
pub(super) struct CliStartupArgs {
    /// Use a different local loopback address (default: 127.0.0.1:7345).
    #[arg(long, conflicts_with = "aws")]
    pub(super) addr: Option<SocketAddr>,
    /// Use AWS DynamoDB with the standard AWS configuration and credentials.
    #[arg(long)]
    pub(super) aws: bool,
}

#[derive(Parser)]
#[command(name = "dynamite-cli", no_binary_name = true)]
struct Input {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a table with a string partition key named `key`.
    CreateTable {
        #[arg(allow_hyphen_values = true)]
        table: String,
    },
    /// List all tables.
    ListTables,
    /// Delete a table and its items.
    DeleteTable {
        #[arg(allow_hyphen_values = true)]
        table: String,
    },
    /// Select the table for item commands.
    Use {
        #[arg(allow_hyphen_values = true)]
        table: String,
    },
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
    table: &mut Option<String>,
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
    let selected_table = || {
        table
            .as_deref()
            .context("Select a table with `use <table>`")
    };
    match input.command {
        Command::CreateTable { table } => {
            client
                .create_table()
                .table_name(table)
                .attribute_definitions(
                    AttributeDefinition::builder()
                        .attribute_name(KEY_ATTRIBUTE)
                        .attribute_type(ScalarAttributeType::S)
                        .build()
                        .expect("the CLI sets both attribute definition fields"),
                )
                .key_schema(
                    KeySchemaElement::builder()
                        .attribute_name(KEY_ATTRIBUTE)
                        .key_type(KeyType::Hash)
                        .build()
                        .expect("the CLI sets both key schema fields"),
                )
                .billing_mode(BillingMode::PayPerRequest)
                .send()
                .await
                .context("CreateTable failed")?;
        }
        Command::ListTables => {
            let mut names = client.list_tables().into_paginator().items().send();
            while let Some(name) = names.try_next().await.context("ListTables failed")? {
                writeln!(io::stdout(), "{name}")?;
            }
            return Ok(ControlFlow::Continue(()));
        }
        Command::DeleteTable { table: name } => {
            client
                .delete_table()
                .table_name(&name)
                .send()
                .await
                .context("DeleteTable failed")?;
            if table.as_ref() == Some(&name) {
                *table = None;
            }
        }
        Command::Use { table: name } => {
            *table = Some(name);
        }
        Command::Put { key, value } => {
            client
                .put_item()
                .table_name(selected_table()?)
                .item(KEY_ATTRIBUTE, AttributeValue::S(key))
                .item(VALUE_ATTRIBUTE, AttributeValue::S(value))
                .send()
                .await
                .context("PutItem failed")?;
        }
        Command::Get { key } => {
            let output = client
                .get_item()
                .table_name(selected_table()?)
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
            return Ok(ControlFlow::Continue(()));
        }
        Command::Delete { key } => {
            client
                .delete_item()
                .table_name(selected_table()?)
                .key(KEY_ATTRIBUTE, AttributeValue::S(key))
                .send()
                .await
                .context("DeleteItem failed")?;
        }
        Command::Exit => return Ok(ControlFlow::Break(())),
    }
    writeln!(io::stdout(), "OK")?;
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
