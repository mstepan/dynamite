mod command;

use std::{
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    ops::ControlFlow,
};

use anyhow::{Context, Result, ensure};
use aws_sdk_dynamodb::{
    Client, Config,
    config::{BehaviorVersion, Credentials, Region},
};
use clap::Parser;

const DEFAULT_ADDR: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 7345));
const AWS_DEFAULT_TABLE: &str = "dynamite";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = command::CliStartupArgs::parse();
    let table = args.table.as_deref().unwrap_or(AWS_DEFAULT_TABLE);
    let client = if args.aws {
        let config = aws_config::load_defaults(BehaviorVersion::latest()).await;
        eprintln!("Using AWS DynamoDB table {table}. Type help for commands.");
        Client::new(&config)
    } else {
        let addr = args.addr.unwrap_or(DEFAULT_ADDR);
        ensure!(
            addr.ip().is_loopback(),
            "--addr must use a loopback address"
        );
        let endpoint = format!("http://{addr}");
        let config = Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("us-east-1"))
            .credentials_provider(Credentials::new(
                "dynamite-local",
                "dynamite-local",
                None,
                None,
                "Dynamite",
            ))
            .endpoint_url(&endpoint)
            .build();
        eprintln!("Using Dynamite at {endpoint}. Type help for commands.");
        Client::from_conf(config)
    };

    for line in io::stdin().lines() {
        let line = line.context("Could not read command")?;
        match command::execute_line(&client, table, &line).await {
            Ok(ControlFlow::Break(())) => break,
            Ok(ControlFlow::Continue(())) => {}
            Err(error) => eprintln!("{error:#}"),
        }
    }
    Ok(())
}
