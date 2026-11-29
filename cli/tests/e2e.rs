use std::{
    env::consts::EXE_SUFFIX,
    net::SocketAddr,
    path::Path,
    process::{Output, Stdio},
    time::Duration,
};

use aws_sdk_dynamodb::{
    Client,
    config::{BehaviorVersion, Credentials, Region},
    primitives::Blob,
    types::{
        AttributeDefinition, AttributeValue, BillingMode, KeySchemaElement, KeyType,
        ScalarAttributeType, TableStatus,
    },
};
use serde_json::Value;
use tempfile::tempdir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    process::{Child, Command},
    time::timeout,
};

const TEXT_TABLE: &str = "text-records";
const DEADLINE: Duration = Duration::from_secs(10);

fn sdk(addr: SocketAddr) -> Client {
    Client::from_conf(
        aws_sdk_dynamodb::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("us-east-1"))
            .credentials_provider(Credentials::new("sdk-test", "sdk-test", None, None, "test"))
            .endpoint_url(format!("http://{addr}"))
            .build(),
    )
}

fn attribute(name: &str, kind: ScalarAttributeType) -> AttributeDefinition {
    AttributeDefinition::builder()
        .attribute_name(name)
        .attribute_type(kind)
        .build()
        .unwrap()
}

fn key_element(name: &str, role: KeyType) -> KeySchemaElement {
    KeySchemaElement::builder()
        .attribute_name(name)
        .key_type(role)
        .build()
        .unwrap()
}

async fn create_text_table(client: &Client) {
    client
        .create_table()
        .table_name(TEXT_TABLE)
        .attribute_definitions(attribute("key", ScalarAttributeType::S))
        .key_schema(key_element("key", KeyType::Hash))
        .billing_mode(BillingMode::PayPerRequest)
        .send()
        .await
        .unwrap();
}

fn shard() -> Command {
    // Workspace-wide tests build both binaries beside one another.
    let path = Path::new(env!("CARGO_BIN_EXE_dynamite-cli"))
        .with_file_name(format!("dynamite-shard{EXE_SUFFIX}"));
    assert!(
        path.is_file(),
        "Missing {}. Run Nextest with --workspace.",
        path.display()
    );
    let mut command = Command::new(path);
    command.kill_on_drop(true);
    command
}

async fn start_shard(path: &Path) -> (Child, SocketAddr) {
    let mut child = shard()
        .arg(path)
        .args(["--listen", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = timeout(DEADLINE, stdout.next_line())
        .await
        .unwrap()
        .unwrap();
    let addr = ready.expect("shard exited before announcing its address");
    (
        child,
        addr.strip_prefix("Listening on ").unwrap().parse().unwrap(),
    )
}

fn cli(addr: SocketAddr) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dynamite-cli"));
    command
        .args(["--addr", &addr.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn run_cli(addr: SocketAddr, input: &[u8]) -> Output {
    let mut child = cli(addr).spawn().unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(input)
        .await
        .unwrap();
    timeout(DEADLINE, child.wait_with_output())
        .await
        .unwrap()
        .unwrap()
}

async fn stop_shard(child: &mut Child) {
    #[cfg(unix)]
    {
        let status = Command::new("kill")
            .args(["-INT", &child.id().unwrap().to_string()])
            .status()
            .await
            .unwrap();
        assert!(status.success());
        assert!(
            timeout(DEADLINE, child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
    #[cfg(not(unix))]
    child.kill().await.unwrap();
}

#[tokio::test]
async fn cli_commands_survive_a_server_restart() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    let (mut server, addr) = start_shard(&path).await;
    let output = run_cli(addr, b"help put\ncreate-table text-records\nuse text-records\nput name Ada  Lovelace\nget name\ninvalid\nput remove me\ndelete remove\nget remove\nexit\n").await;
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("put <KEY> <VALUE>"));
    assert!(stdout.ends_with("OK\nOK\nOK\nAda  Lovelace\nOK\nOK\n(missing)\n"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid"));
    stop_shard(&mut server).await;

    let (mut server, addr) = start_shard(&path).await;
    let output = run_cli(addr, b"use text-records\nget name\nget remove\n").await;
    assert!(output.status.success());
    assert_eq!(output.stdout, b"OK\nAda  Lovelace\n(missing)\n");
    let client = sdk(addr);
    for (key, expected) in [("name", Some("Ada  Lovelace")), ("remove", None)] {
        let output = client
            .get_item()
            .table_name(TEXT_TABLE)
            .key("key", AttributeValue::S(key.into()))
            .send()
            .await
            .unwrap();
        assert_eq!(
            output
                .item()
                .map(|item| item["value"].as_s().unwrap().as_str()),
            expected
        );
    }
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn cli_manages_tables_in_a_session() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    let output = run_cli(
        addr,
        b"list-tables\n\
          put name Ada\nget name\ndelete name\n\
          create-table text-records\ncreate-table text-records\nlist-tables\n\
          use text-records\nput name Ada\ncreate-table -other-records\nget name\n\
          use -other-records\nget name\nuse text-records\n\
          delete-table -other-records\nget name\n\
          delete-table missing-table\nget name\n\
          delete-table text-records\nget name\nlist-tables\n",
    )
    .await;
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "OK\ntext-records\nOK\nOK\nOK\nAda\nOK\n(missing)\nOK\nOK\nAda\nAda\nOK\n"
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.matches("Select a table with `use <table>`").count(),
        4
    );
    for (operation, exception) in [
        ("CreateTable failed", "ResourceInUseException"),
        ("DeleteTable failed", "ResourceNotFoundException"),
    ] {
        assert!(
            stderr
                .lines()
                .any(|line| line.contains(operation) && line.contains(exception))
        );
    }
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn cli_delete_table_help_preserves_a_table_named_help() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    let output = run_cli(
        addr,
        b"create-table -- --help\ndelete-table --help\nlist-tables\n",
    )
    .await;
    assert!(output.status.success(), "{:?}", output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("delete-table <TABLE>"), "{stdout}");
    assert!(stdout.ends_with("--help\n"), "{stdout}");
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn cli_and_sdk_share_the_table() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    create_text_table(&sdk(addr)).await;
    let client = sdk(addr);
    client
        .put_item()
        .table_name(TEXT_TABLE)
        .item("key", AttributeValue::S("from-sdk".into()))
        .item("value", AttributeValue::S("SDK value".into()))
        .item("extra", AttributeValue::S("extra attribute".into()))
        .send()
        .await
        .unwrap();
    client
        .put_item()
        .table_name(TEXT_TABLE)
        .item("key", AttributeValue::S("no-value".into()))
        .send()
        .await
        .unwrap();

    let key = "x".repeat(2049);
    let input = format!(
        " \nuse text-records\nget no-value\nput {key} invalid\nget {key}\ndelete {key}\nget from-sdk\nput from-sdk new value\nexit\n"
    );
    let output = run_cli(addr, input.as_bytes()).await;
    assert!(output.status.success());
    assert_eq!(output.stdout, b"OK\nSDK value\nOK\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("string `value`"));
    for operation in ["PutItem failed", "GetItem failed", "DeleteItem failed"] {
        assert!(
            stderr
                .lines()
                .any(|line| line.contains(operation) && line.contains("ValidationException"))
        );
    }

    let item = client
        .get_item()
        .table_name(TEXT_TABLE)
        .key("key", AttributeValue::S("from-sdk".into()))
        .consistent_read(true)
        .send()
        .await
        .unwrap()
        .item
        .unwrap();
    assert_eq!(item["value"], AttributeValue::S("new value".into()));
    assert!(!item.contains_key("extra"));
    let error = client
        .get_item()
        .table_name("other")
        .key("key", AttributeValue::S("from-sdk".into()))
        .send()
        .await
        .unwrap_err()
        .into_service_error();
    assert!(error.is_resource_not_found_exception());
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn cli_reports_invalid_utf8_on_stdin() {
    let output = run_cli("127.0.0.1:1".parse().unwrap(), b"\xff\n").await;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Could not read command"));
}

#[cfg(unix)]
#[tokio::test]
async fn cli_reports_a_broken_output_pipe() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    create_text_table(&sdk(addr)).await;
    let mut child = cli(addr).spawn().unwrap();
    drop(child.stdout.take());
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"help\nuse text-records\nlist-tables\nexit\n")
        .await
        .unwrap();
    let output = timeout(DEADLINE, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(
        String::from_utf8_lossy(&output.stderr)
            .matches("Broken pipe")
            .count(),
        3
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn client_exit_keeps_shard_available() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    create_text_table(&sdk(addr)).await;
    let mut client = cli(addr).spawn().unwrap();
    let mut stdin = client.stdin.take().unwrap();
    stdin.write_all(b"exit\n").await.unwrap();
    let output = timeout(DEADLINE, client.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success());
    drop(stdin);

    let output = run_cli(addr, b"use text-records\nget missing\n").await;
    assert!(output.status.success());
    assert_eq!(output.stdout, b"OK\n(missing)\n");
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn shard_rejects_non_loopback_addresses() {
    let dir = tempdir().unwrap();
    let output = timeout(
        DEADLINE,
        shard()
            .arg(dir.path().join("shard.db"))
            .args(["--listen", "0.0.0.0:0"])
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("loopback"));
}

#[tokio::test]
async fn aws_configuration_requires_explicit_mode() {
    let dir = tempdir().unwrap();
    let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let aws = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = local.local_addr().unwrap().to_string();
    let endpoint = format!("http://{}", aws.local_addr().unwrap());
    for (args, listener, identity, table) in [
        (
            vec!["--addr", addr.as_str()],
            &local,
            "dynamite-local",
            TEXT_TABLE,
        ),
        (vec!["--aws"], &aws, "fake-access-key", "existing-table"),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_dynamite-cli"))
            .args(args)
            .env("AWS_ACCESS_KEY_ID", "fake-access-key")
            .env("AWS_SECRET_ACCESS_KEY", "fake-secret-key")
            .env_remove("AWS_SESSION_TOKEN")
            .env("AWS_REGION", "us-east-1")
            .env("AWS_ENDPOINT_URL_DYNAMODB", &endpoint)
            .env("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS", "false")
            .env("AWS_CONFIG_FILE", dir.path().join("config"))
            .env(
                "AWS_SHARED_CREDENTIALS_FILE",
                dir.path().join("credentials"),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(format!("use {table}\nput name Ada\nexit\n").as_bytes())
            .await
            .unwrap();
        let (authorization, body) = timeout(DEADLINE, capture_request(listener, "200 OK", "{}"))
            .await
            .unwrap();
        assert!(authorization.contains(&format!("Credential={identity}/")));
        assert_eq!(body["TableName"], table);
        let output = timeout(DEADLINE, child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"OK\nOK\n");
    }

    for args in [
        vec!["--aws", "--addr", &addr],
        vec!["--addr", &addr, "--table", TEXT_TABLE],
        vec!["--addr", "0.0.0.0:7345"],
    ] {
        let output = timeout(
            DEADLINE,
            Command::new(env!("CARGO_BIN_EXE_dynamite-cli"))
                .args(args)
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!output.status.success());
    }
}

#[tokio::test]
async fn cli_lists_all_table_pages() {
    let endpoint = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = endpoint.local_addr().unwrap();
    let serve = async {
        let (_, first) = capture_request(
            &endpoint,
            "200 OK",
            r#"{"TableNames":["alpha"],"LastEvaluatedTableName":"alpha"}"#,
        )
        .await;
        assert_eq!(first, serde_json::json!({}));
        let (_, second) = capture_request(&endpoint, "200 OK", r#"{"TableNames":["beta"]}"#).await;
        assert_eq!(second["ExclusiveStartTableName"], "alpha");
        capture_request(
            &endpoint,
            "400 Bad Request",
            r#"{"__type":"AccessDeniedException","message":"List access denied"}"#,
        )
        .await;
    };
    let (output, served) = tokio::join!(
        run_cli(addr, b"list-tables\nlist-tables\nuse beta\nexit\n"),
        timeout(DEADLINE, serve),
    );
    assert!(output.status.success(), "{:?}", output);
    served.unwrap();
    assert_eq!(output.stdout, b"alpha\nbeta\nOK\n");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("ListTables failed"));
    assert!(stderr.contains("List access denied"));
}

async fn capture_request(listener: &TcpListener, status: &str, response: &str) -> (String, Value) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut stream = BufReader::new(stream);
    let mut authorization = String::new();
    let mut length = None;
    loop {
        let mut line = String::new();
        assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            match name.to_ascii_lowercase().as_str() {
                "authorization" => authorization = value.trim().to_owned(),
                "content-length" => length = Some(value.trim().parse().unwrap()),
                _ => {}
            }
        }
    }
    let mut body = vec![0; length.unwrap()];
    stream.read_exact(&mut body).await.unwrap();
    stream.get_mut().write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/x-amz-json-1.0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).as_bytes()).await.unwrap();
    (authorization, serde_json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn sdk_manages_tables_and_composite_items() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    let (mut server, addr) = start_shard(&path).await;
    let client = sdk(addr);
    let name = "typed-records";
    let created = client
        .create_table()
        .table_name(name)
        .attribute_definitions(attribute("account", ScalarAttributeType::N))
        .attribute_definitions(attribute("record", ScalarAttributeType::B))
        .key_schema(key_element("account", KeyType::Hash))
        .key_schema(key_element("record", KeyType::Range))
        .billing_mode(BillingMode::PayPerRequest)
        .send()
        .await
        .unwrap();
    assert_eq!(
        created.table_description().unwrap().table_status(),
        Some(&TableStatus::Active)
    );
    let table = client
        .describe_table()
        .table_name(name)
        .send()
        .await
        .unwrap();
    assert_eq!(table.table().unwrap().key_schema().len(), 2);
    assert_eq!(
        client.list_tables().send().await.unwrap().table_names(),
        [name]
    );

    let account = AttributeValue::N("-123.4500".into());
    let record = AttributeValue::B(Blob::new([0, 255]));
    client
        .put_item()
        .table_name(name)
        .item("account", account)
        .item("record", record.clone())
        .item("data", AttributeValue::S("persisted".into()))
        .send()
        .await
        .unwrap();
    stop_shard(&mut server).await;

    let (mut server, addr) = start_shard(&path).await;
    let client = sdk(addr);
    let item = client
        .get_item()
        .table_name(name)
        .key("account", AttributeValue::N("-1.2345e2".into()))
        .key("record", record)
        .send()
        .await
        .unwrap();
    assert_eq!(
        item.item().unwrap()["data"],
        AttributeValue::S("persisted".into())
    );

    let deleted = client.delete_table().table_name(name).send().await.unwrap();
    assert_eq!(
        deleted.table_description().unwrap().table_status(),
        Some(&TableStatus::Deleting)
    );
    assert!(
        client
            .list_tables()
            .send()
            .await
            .unwrap()
            .table_names()
            .is_empty()
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn sdk_reads_update_attributes_and_conditional_failure_items() {
    use aws_sdk_dynamodb::types::{ReturnValue, ReturnValuesOnConditionCheckFailure};

    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    let client = sdk(addr);
    create_text_table(&client).await;
    let update = || {
        client
            .update_item()
            .table_name(TEXT_TABLE)
            .key("key", AttributeValue::S("record".into()))
            .condition_expression("attribute_not_exists(flag)")
            .update_expression("SET flag = :flag")
            .expression_attribute_values(":flag", AttributeValue::Bool(true))
            .return_values(ReturnValue::UpdatedNew)
            .return_values_on_condition_check_failure(ReturnValuesOnConditionCheckFailure::AllOld)
    };
    let response = update().send().await.unwrap();
    assert_eq!(
        response.attributes().unwrap().get("flag"),
        Some(&AttributeValue::Bool(true))
    );
    let error = update().send().await.unwrap_err().into_service_error();
    let aws_sdk_dynamodb::operation::update_item::UpdateItemError::ConditionalCheckFailedException(
        error,
    ) = error
    else {
        panic!("expected a typed conditional failure");
    };
    assert_eq!(
        error.item().unwrap().get("flag"),
        Some(&AttributeValue::Bool(true))
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn sdk_paginates_query_and_scan() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    let client = sdk(addr);
    client
        .create_table()
        .table_name(TEXT_TABLE)
        .attribute_definitions(attribute("pk", ScalarAttributeType::S))
        .attribute_definitions(attribute("sk", ScalarAttributeType::N))
        .key_schema(key_element("pk", KeyType::Hash))
        .key_schema(key_element("sk", KeyType::Range))
        .billing_mode(BillingMode::PayPerRequest)
        .send()
        .await
        .unwrap();
    for (n, included) in [("2", true), ("-1", false), ("1", true)] {
        client
            .put_item()
            .table_name(TEXT_TABLE)
            .item("pk", AttributeValue::S("records".into()))
            .item("sk", AttributeValue::N(n.into()))
            .item("flag", AttributeValue::Bool(included))
            .send()
            .await
            .unwrap();
    }
    let mut query = client
        .query()
        .table_name(TEXT_TABLE)
        .key_condition_expression("pk = :pk")
        .filter_expression("flag = :kept")
        .expression_attribute_values(":pk", AttributeValue::S("records".into()))
        .expression_attribute_values(":kept", AttributeValue::Bool(true))
        .projection_expression("sk")
        .limit(1)
        .into_paginator()
        .items()
        .send();
    for expected in ["1", "2"] {
        let item = query.try_next().await.unwrap().unwrap();
        assert_eq!(item.get("sk"), Some(&AttributeValue::N(expected.into())));
        assert_eq!(item.len(), 1);
    }
    assert!(query.try_next().await.unwrap().is_none());
    let mut scan = client
        .scan()
        .table_name(TEXT_TABLE)
        .limit(1)
        .into_paginator()
        .items()
        .send();
    for _ in 0..3 {
        assert!(scan.try_next().await.unwrap().is_some());
    }
    assert!(scan.try_next().await.unwrap().is_none());
    stop_shard(&mut server).await;
}
