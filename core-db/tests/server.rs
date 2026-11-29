use std::{net::SocketAddr, path::Path, process::Stdio, time::Duration};

use redb::{Database, TableDefinition};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::timeout,
};

const DEADLINE: Duration = Duration::from_secs(10);

async fn start_shard(path: &Path) -> (Child, SocketAddr) {
    start_shard_with_args(path, &["--listen", "127.0.0.1:0"]).await
}

async fn start_shard_with_args(path: &Path, args: &[&str]) -> (Child, SocketAddr) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_dynamite-shard"))
        .arg(path)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = timeout(DEADLINE, stdout.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    (
        child,
        ready
            .strip_prefix("Listening on ")
            .unwrap()
            .parse()
            .unwrap(),
    )
}

#[tokio::test]
async fn serves_requests_with_an_explicit_non_loopback_listener() {
    let dir = tempdir().unwrap();
    let (mut server, listen) = start_shard_with_args(
        &dir.path().join("shard.db"),
        &["--listen", "0.0.0.0:0", "--allow-non-loopback"],
    )
    .await;
    assert!(listen.ip().is_unspecified());
    let addr = SocketAddr::from(([127, 0, 0, 1], listen.port()));
    assert_eq!(
        call(addr, "ListTables", json!({})).await,
        (200, json!({"TableNames": []}))
    );
    stop_shard(&mut server).await;
}

async fn stop_shard(server: &mut Child) {
    #[cfg(unix)]
    {
        assert!(
            Command::new("kill")
                .args(["-INT", &server.id().unwrap().to_string()])
                .status()
                .await
                .unwrap()
                .success()
        );
        assert!(
            timeout(DEADLINE, server.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
    #[cfg(not(unix))]
    server.kill().await.unwrap();
}

async fn raw_call(addr: SocketAddr, request: &[u8]) -> (u16, Value) {
    timeout(DEADLINE, async {
        let mut connection = TcpStream::connect(addr).await.unwrap();
        connection.write_all(request).await.unwrap();
        let mut body = String::new();
        connection.read_to_string(&mut body).await.unwrap();
        let (headers, body) = body.split_once("\r\n\r\n").expect("HTTP response");
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap())
    })
    .await
    .expect("HTTP request timed out")
}

async fn call(addr: SocketAddr, operation: &str, body: Value) -> (u16, Value) {
    let body = body.to_string();
    http_call(addr, "POST /", operation, &body).await
}

async fn http_call(addr: SocketAddr, route: &str, operation: &str, body: &str) -> (u16, Value) {
    let request = format!(
        "{route} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/x-amz-json-1.0\r\nX-Amz-Target: DynamoDB_20120810.{operation}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    );
    raw_call(addr, request.as_bytes()).await
}

#[tokio::test]
async fn serves_dynamodb_item_requests() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    create_text_table(addr, "dynamite").await;
    let item = json!({"key": {"S": "name"}, "value": {"S": "Ada"}});
    let key = json!({"TableName": "dynamite", "Key": {"key": {"S": "name"}}});
    assert_eq!(
        call(
            addr,
            "PutItem",
            json!({"TableName": "dynamite", "Item": item})
        )
        .await,
        (200, json!({}))
    );
    let mut conditional = key.clone();
    conditional["ConditionExpression"] = Value::Null;
    let (status, failure) = call(addr, "DeleteItem", conditional).await;
    assert_eq!(status, 400);
    assert_eq!(failure["__type"], "ValidationException");
    assert_eq!(
        call(addr, "GetItem", key.clone()).await,
        (200, json!({"Item": item}))
    );
    for _ in 0..2 {
        assert_eq!(
            call(addr, "DeleteItem", key.clone()).await,
            (200, json!({}))
        );
    }
    assert_eq!(call(addr, "GetItem", key).await, (200, json!({})));
    let (status, failure) = call(
        addr,
        "GetItem",
        json!({"TableName": "other", "Key": {"key": {"S": "name"}}}),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(failure["__type"], "ResourceNotFoundException");

    let key = "é".repeat(1024);
    for (key, status) in [(key.clone(), 200), (key + "x", 400)] {
        assert_eq!(
            call(
                addr,
                "PutItem",
                json!({"TableName": "dynamite", "Item": {"key": {"S": key}}})
            )
            .await
            .0,
            status
        );
    }

    // The attribute names and the partition key take 13 bytes together.
    let value = "\0".repeat(400 * 1024 - 13);
    for (value, status) in [(value.clone(), 200), (value + "x", 400)] {
        let item = json!({"key": {"S": "limit"}, "value": {"S": value}});
        let (actual, response) = call(
            addr,
            "PutItem",
            json!({"TableName": "dynamite", "Item": item, "ReturnValues": "NONE"}),
        )
        .await;
        assert_eq!(actual, status);
        if status == 400 {
            assert_eq!(response["__type"], "ValidationException");
            assert_eq!(response["message"], "Item exceeds 400 KiB");
        }
    }
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn rejects_malformed_json_shapes_without_writing_items() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    create_text_table(addr, "dynamite").await;
    for (key, body) in [
        (
            "inner",
            json!({"TableName": "dynamite", "Item": {"key": ["inner"]}}),
        ),
        (
            "outer",
            json!(["dynamite", {"key": {"S": "outer"}}, null, null, null, null]),
        ),
        (
            "option",
            json!({"TableName": "dynamite", "Item": {"key": {"S": "option"}}, "ReturnValues": {"NONE": null}}),
        ),
        (
            "null-option",
            json!({"TableName": "dynamite", "Item": {"key": {"S": "null-option"}}, "ReturnValues": null}),
        ),
    ] {
        let (status, error) = call(addr, "PutItem", body).await;
        assert_eq!(status, 400, "{key} shape was accepted");
        assert_eq!(error["__type"], "ValidationException");
        let lookup = json!({"TableName": "dynamite", "Key": {"key": {"S": key}}});
        assert_eq!(call(addr, "GetItem", lookup).await, (200, json!({})));
    }
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn validates_requests_before_accessing_storage() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    create_text_table(addr, "dynamite").await;
    let key = json!({"key": {"S": "safe"}});
    assert_eq!(
        call(
            addr,
            "PutItem",
            json!({"TableName": "dynamite", "Item": key})
        )
        .await
        .0,
        200
    );
    for operation in ["PutItem", "GetItem", "DeleteItem"] {
        for body in ["[]", "{"] {
            let (status, error) = http_call(addr, "POST /", operation, body).await;
            assert_eq!(status, 400);
            assert_eq!(error["__type"], "ValidationException");
        }
    }
    for (operation, body, error_code) in [
        (
            "PutItem",
            json!({"TableName": "other", "Item": key}),
            "ResourceNotFoundException",
        ),
        (
            "DeleteItem",
            json!({"TableName": "other", "Key": key}),
            "ResourceNotFoundException",
        ),
        (
            "GetItem",
            json!({"TableName": "dynamite", "Key": {}}),
            "ValidationException",
        ),
        (
            "DeleteItem",
            json!({"TableName": "dynamite", "Key": {"other": {"S": "safe"}}}),
            "ValidationException",
        ),
        (
            "PutItem",
            json!({"TableName": "dynamite", "Item": {"key": {"S": "safe"}, "": {"S": "bad"}}}),
            "ValidationException",
        ),
        (
            "PutItem",
            json!({"TableName": "dynamite", "Item": key, "ReturnValues": "ALL_NEW"}),
            "ValidationException",
        ),
    ] {
        let (status, error) = call(addr, operation, body).await;
        assert_eq!(status, 400);
        assert_eq!(error["__type"], error_code);
    }
    for (route, operation) in [
        ("GET /", "GetItem"),
        ("POST /wrong", "GetItem"),
        ("POST /", "Scan"),
    ] {
        let (status, error) = http_call(addr, route, operation, "{}").await;
        assert_eq!(status, 400);
        assert_eq!(error["__type"], "UnknownOperationException");
    }
    let lookup = json!({"TableName": "dynamite", "Key": key});
    assert_eq!(
        call(addr, "GetItem", lookup).await,
        (200, json!({"Item": key}))
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn reports_corrupt_item_and_recovers_after_a_connection_error() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    let (mut server, addr) = start_shard(&path).await;
    create_text_table(addr, "dynamite").await;
    stop_shard(&mut server).await;
    let database = Database::open(&path).unwrap();
    let transaction = database.begin_write().unwrap();
    transaction
        .open_table(TableDefinition::<&[u8], &str>::new("items:dynamite"))
        .unwrap()
        .insert(b"\x00\x06broken".as_slice(), "{")
        .unwrap();
    transaction.commit().unwrap();
    drop(database);
    let (mut server, addr) = start_shard(&path).await;
    let mut stderr = BufReader::new(server.stderr.take().unwrap()).lines();
    let mut connection = TcpStream::connect(addr).await.unwrap();
    connection
        .write_all(b"POST / NOT-HTTP\r\n\r\n")
        .await
        .unwrap();
    let message = timeout(DEADLINE, stderr.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(message.contains("Connection closed"));

    let lookup = json!({"TableName": "dynamite", "Key": {"key": {"S": "broken"}}});
    let (status, error) = call(addr, "GetItem", lookup.clone()).await;
    assert_eq!(status, 500);
    assert_eq!(error["__type"], "InternalServerError");
    let mut conditional = lookup.clone();
    conditional["ConditionExpression"] = json!("attribute_exists(flag)");
    assert_eq!(call(addr, "DeleteItem", conditional).await.0, 500);
    assert_eq!(call(addr, "DeleteItem", lookup.clone()).await.0, 200);
    assert_eq!(call(addr, "GetItem", lookup).await, (200, json!({})));
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn startup_reports_an_occupied_listen_address() {
    let dir = tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let output = timeout(
        DEADLINE,
        Command::new(env!("CARGO_BIN_EXE_dynamite-shard"))
            .arg(dir.path().join("shard.db"))
            .args(["--listen", &addr])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(&format!("Could not listen on {addr}"))
    );
}

#[tokio::test]
async fn startup_reports_a_storage_open_error() {
    let dir = tempdir().unwrap();
    let output = timeout(
        DEADLINE,
        Command::new(env!("CARGO_BIN_EXE_dynamite-shard"))
            .arg(dir.path())
            .args(["--listen", "127.0.0.1:0"])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Could not open shard"));
    assert!(output.stdout.is_empty());
}

#[tokio::test]
async fn rejects_unbounded_or_incomplete_http_requests() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    create_text_table(addr, "dynamite").await;
    let mut request = format!("POST / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nX-Amz-Target: DynamoDB_20120810.PutItem\r\nTransfer-Encoding: chunked\r\n\r\n").into_bytes();
    let body = br#"{"TableName":"dynamite","Item":{"key":{"S":"oversized"}}}"#;
    let length = 3 * 1024 * 1024 + 1;
    request.extend_from_slice(format!("{length:x}\r\n").as_bytes());
    request.extend_from_slice(body);
    request.resize(request.len() + length - body.len(), b' ');
    request.extend_from_slice(b"\r\n0\r\n\r\n");
    assert_eq!(raw_call(addr, &request).await.0, 400);
    assert_eq!(
        call(
            addr,
            "GetItem",
            json!({"TableName": "dynamite", "Key": {"key": {"S": "oversized"}}})
        )
        .await,
        (200, json!({}))
    );

    #[cfg(unix)]
    {
        let mut partial = TcpStream::connect(addr).await.unwrap();
        partial.write_all(format!("POST / HTTP/1.1\r\nHost: {addr}\r\nX-Amz-Target: DynamoDB_20120810.GetItem\r\nContent-Length: 100\r\n\r\n{{").as_bytes()).await.unwrap();
        let mut idle = TcpStream::connect(addr).await.unwrap();
        assert!(
            Command::new("kill")
                .args(["-INT", &server.id().unwrap().to_string()])
                .status()
                .await
                .unwrap()
                .success()
        );
        assert!(
            timeout(DEADLINE, server.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        match timeout(DEADLINE, idle.read(&mut [0])).await.unwrap() {
            Ok(0) => {}
            // The listener can close before accepting a connection in its backlog.
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
            result => panic!("idle socket did not close: {result:?}"),
        }
    }
    #[cfg(not(unix))]
    server.kill().await.unwrap();
}

#[tokio::test]
async fn startup_help_does_not_open_a_shard() {
    let dir = tempdir().unwrap();
    let output = timeout(
        Duration::from_secs(10),
        Command::new(env!("CARGO_BIN_EXE_dynamite-shard"))
            .arg("--help")
            .current_dir(dir.path())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("<DB_PATH>"));
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

async fn create_text_table(addr: SocketAddr, name: &str) {
    let (status, response) = call(
        addr,
        "CreateTable",
        json!({
            "TableName": name,
            "BillingMode": "PAY_PER_REQUEST",
            "KeySchema": [{"AttributeName": "key", "KeyType": "HASH"}],
            "AttributeDefinitions": [{"AttributeName": "key", "AttributeType": "S"}]
        }),
    )
    .await;
    assert_eq!(status, 200, "{response}");
}

#[tokio::test]
async fn manages_named_tables_and_pages_from_a_deleted_cursor() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    assert_eq!(
        call(addr, "ListTables", json!({})).await,
        (200, json!({"TableNames": []}))
    );
    create_text_table(addr, "bravo").await;
    create_text_table(addr, "alpha").await;
    assert_eq!(
        call(addr, "ListTables", json!({"Limit": 1})).await,
        (
            200,
            json!({"TableNames": ["alpha"], "LastEvaluatedTableName": "alpha"})
        )
    );
    let (status, output) = call(addr, "DeleteTable", json!({"TableName": "alpha"})).await;
    assert_eq!(status, 200, "{output}");
    assert_eq!(output["TableDescription"]["TableStatus"], "DELETING");
    assert_eq!(
        call(
            addr,
            "ListTables",
            json!({"ExclusiveStartTableName": "alpha"})
        )
        .await,
        (200, json!({"TableNames": ["bravo"]}))
    );
    assert_eq!(
        call(addr, "DescribeTable", json!({"TableName": "alpha"}))
            .await
            .1["__type"],
        "ResourceNotFoundException"
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn addresses_composite_binary_and_decimal_keys_without_collisions() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    let schema = json!({
        "TableName": "records", "BillingMode": "PAY_PER_REQUEST",
        "KeySchema": [{"AttributeName": "bucket", "KeyType": "HASH"}, {"AttributeName": "id", "KeyType": "RANGE"}],
        "AttributeDefinitions": [{"AttributeName": "id", "AttributeType": "N"}, {"AttributeName": "bucket", "AttributeType": "B"}]
    });
    assert_eq!(call(addr, "CreateTable", schema.clone()).await.0, 200);
    assert_eq!(
        call(addr, "CreateTable", schema).await.1["__type"],
        "ResourceInUseException"
    );
    for id in [
        "1.0",
        "2",
        "99999999999999999999999999999999999999",
        "99999999999999999999999999999999999998",
    ] {
        assert_eq!(
            call(
                addr,
                "PutItem",
                json!({"TableName": "records", "Item": {
                    "bucket": {"B": "AP8="}, "id": {"N": id}, "data": {"S": id}
                }})
            )
            .await
            .0,
            200
        );
    }
    for (lookup, value) in [
        ("1e0", "1.0"),
        ("2", "2"),
        (
            "99999999999999999999999999999999999999",
            "99999999999999999999999999999999999999",
        ),
        (
            "99999999999999999999999999999999999998",
            "99999999999999999999999999999999999998",
        ),
    ] {
        let (status, response) = call(
            addr,
            "GetItem",
            json!({"TableName": "records", "Key": {
                "bucket": {"B": "AP8="}, "id": {"N": lookup}
            }}),
        )
        .await;
        assert_eq!(status, 200, "{response}");
        assert_eq!(response["Item"]["data"]["S"], value);
    }
    for key in [
        json!({"bucket": {"B": "AP8="}}),
        json!({"bucket": {"B": "AP8="}, "id": {"S": "1"}}),
        json!({"bucket": {"B": "?"}, "id": {"N": "1"}}),
        json!({"bucket": {"B": "AP8="}, "id": {"N": "1e400"}}),
    ] {
        assert_eq!(
            call(addr, "GetItem", json!({"TableName": "records", "Key": key}))
                .await
                .1["__type"],
            "ValidationException"
        );
    }
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn validates_table_options_before_creating_any_tables() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    let base = json!({
        "TableName": "records", "BillingMode": "PAY_PER_REQUEST",
        "KeySchema": [{"AttributeName": "key", "KeyType": "HASH"}],
        "AttributeDefinitions": [{"AttributeName": "key", "AttributeType": "S"}]
    });
    for (field, value) in [
        ("KeySchema", json!([["key", "HASH"]])),
        ("AttributeDefinitions", json!([["key", "S"]])),
        (
            "KeySchema",
            json!([{"AttributeName": "key", "KeyType": "RANGE"}]),
        ),
        (
            "KeySchema",
            json!([{"AttributeName": "", "KeyType": "HASH"}]),
        ),
        (
            "KeySchema",
            json!([{"AttributeName": "key", "KeyType": "HASH"}, {"AttributeName": "key", "KeyType": "RANGE"}]),
        ),
        ("AttributeDefinitions", json!([])),
        (
            "AttributeDefinitions",
            json!([{"AttributeName": "key", "AttributeType": "S"}, {"AttributeName": "key", "AttributeType": "S"}]),
        ),
        (
            "AttributeDefinitions",
            json!([{"AttributeName": "key", "AttributeType": "S"}, {"AttributeName": "extra", "AttributeType": "N"}]),
        ),
        ("BillingMode", json!("PROVISIONED")),
        (
            "ProvisionedThroughput",
            json!({"ReadCapacityUnits": 1, "WriteCapacityUnits": 1}),
        ),
        ("TableName", json!("ab")),
        ("TableName", json!("invalid/name")),
        ("GlobalSecondaryIndexes", json!([])),
    ] {
        let mut request = base.clone();
        request[field] = value;
        assert_eq!(
            call(addr, "CreateTable", request.clone()).await.1["__type"],
            "ValidationException",
            "{request}"
        );
    }
    let mut provisioned = base;
    provisioned.as_object_mut().unwrap().remove("BillingMode");
    for invalid in [
        json!([1, 2]),
        json!({"ReadCapacityUnits": 0, "WriteCapacityUnits": 2}),
        json!({"ReadCapacityUnits": 1, "WriteCapacityUnits": 0}),
    ] {
        provisioned["ProvisionedThroughput"] = invalid;
        assert_eq!(
            call(addr, "CreateTable", provisioned.clone()).await.1["__type"],
            "ValidationException"
        );
    }

    for (operation, request) in [
        ("ListTables", json!({"Limit": 0})),
        ("ListTables", json!({"Limit": 101})),
        ("ListTables", json!({"ExclusiveStartTableName": "/bad"})),
        ("ListTables", json!({"Other": 1})),
        ("DescribeTable", json!({"TableName": "*bad"})),
        ("DescribeTable", json!({})),
        ("DeleteTable", json!({"TableName": "#bad"})),
        ("DeleteTable", json!({})),
        ("PutItem", json!({"TableName": "!", "Item": {}})),
        ("GetItem", json!({"TableName": "ab", "Key": {}})),
        ("DeleteItem", json!({"TableName": "", "Key": {}})),
    ] {
        assert_eq!(
            call(addr, operation, request).await.1["__type"],
            "ValidationException",
            "{operation}"
        );
    }
    assert_eq!(
        call(addr, "DeleteTable", json!({"TableName": "records"}))
            .await
            .1["__type"],
        "ResourceNotFoundException"
    );
    assert_eq!(
        call(addr, "ListTables", json!({})).await,
        (200, json!({"TableNames": []}))
    );

    provisioned["ProvisionedThroughput"] = json!({"ReadCapacityUnits": 1, "WriteCapacityUnits": 2});
    let (status, output) = call(addr, "CreateTable", provisioned).await;
    assert_eq!(status, 200, "{output}");
    assert_eq!(
        output["TableDescription"]["ProvisionedThroughput"]["WriteCapacityUnits"],
        2
    );
    assert_eq!(
        output["TableDescription"]["BillingModeSummary"]["BillingMode"],
        "PROVISIONED"
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn deleted_tables_lose_their_items_and_leave_other_tables_intact() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    for name in ["first", "second"] {
        create_text_table(addr, name).await;
        assert_eq!(
            call(
                addr,
                "PutItem",
                json!({
                    "TableName": name, "Item": {"key": {"S": "same"}, "value": {"S": name}}
                })
            )
            .await
            .0,
            200
        );
    }
    assert_eq!(
        call(addr, "DeleteTable", json!({"TableName": "first"}))
            .await
            .0,
        200
    );
    let first = json!({"TableName": "first", "Key": {"key": {"S": "same"}}});
    assert_eq!(
        call(addr, "GetItem", first.clone()).await.1["__type"],
        "ResourceNotFoundException"
    );
    create_text_table(addr, "first").await;
    assert_eq!(call(addr, "GetItem", first).await, (200, json!({})));
    assert_eq!(
        call(
            addr,
            "GetItem",
            json!({"TableName": "second", "Key": {"key": {"S": "same"}}})
        )
        .await
        .1["Item"]["value"]["S"],
        "second"
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn validates_all_scalar_values_and_enforces_exact_decimal_identity() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    create_text_table(addr, "records").await;
    for invalid in [
        json!({"B": "%"}),
        json!({"N": "1e"}),
        json!({"N": "1.2.3"}),
        json!({"N": ""}),
        json!({"N": "1234567891123456789212345678931234567894"}),
        json!({"N": "1e-131"}),
    ] {
        let put = json!({"TableName": "records", "Item": {"key": {"S": "key"}, "extra": invalid}});
        assert_eq!(
            call(addr, "PutItem", put).await.1["__type"],
            "ValidationException",
            "{invalid}"
        );
    }
    let mut item = json!({
        "key": {"S": "key"}, "number": {"N": "-0"},
        "decimal": {"N": format!("+00123.45{}", "0".repeat(1000))},
        "binary": {"B": "AP8="}
    });
    assert_eq!(
        call(
            addr,
            "PutItem",
            json!({"TableName": "records", "Item": item})
        )
        .await
        .0,
        200
    );
    item["number"]["N"] = json!("0");
    item["decimal"]["N"] = json!("12345e-2");
    assert_eq!(
        call(
            addr,
            "GetItem",
            json!({"TableName": "records", "Key": {"key": {"S": "key"}}})
        )
        .await,
        (200, json!({"Item": item}))
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn separates_binary_key_components_with_embedded_zero_bytes() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    let schema = json!({
        "TableName": "records", "BillingMode": "PAY_PER_REQUEST",
        "KeySchema": [
            {"AttributeName": "partition", "KeyType": "HASH"},
            {"AttributeName": "sort", "KeyType": "RANGE"}
        ],
        "AttributeDefinitions": [
            {"AttributeName": "partition", "AttributeType": "B"},
            {"AttributeName": "sort", "AttributeType": "B"}
        ]
    });
    assert_eq!(call(addr, "CreateTable", schema).await.0, 200);
    // A zero-byte delimiter alone would conflate these two keys.
    let pairs = [("QQ==", "AEI="), ("QQA=", "Qg==")];
    for (index, (partition, sort)) in pairs.into_iter().enumerate() {
        let item = json!({
            "partition": {"B": partition}, "sort": {"B": sort}, "value": {"S": index.to_string()}
        });
        assert_eq!(
            call(
                addr,
                "PutItem",
                json!({"TableName": "records", "Item": item})
            )
            .await
            .0,
            200
        );
    }
    for (index, (partition, sort)) in pairs.into_iter().enumerate() {
        let key = json!({"partition": {"B": partition}, "sort": {"B": sort}});
        let (status, response) =
            call(addr, "GetItem", json!({"TableName": "records", "Key": key})).await;
        assert_eq!(status, 200, "{response}");
        assert_eq!(response["Item"]["value"]["S"], index.to_string());
    }
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn reports_missing_item_table_without_losing_its_catalog_entry() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    let (mut server, addr) = start_shard(&path).await;
    create_text_table(addr, "records").await;
    stop_shard(&mut server).await;

    let database = Database::open(&path).unwrap();
    let transaction = database.begin_write().unwrap();
    let items = TableDefinition::<&[u8], &str>::new("items:records");
    assert!(transaction.delete_table(items).unwrap());
    transaction.commit().unwrap();
    drop(database);

    let (mut server, addr) = start_shard(&path).await;
    let (status, output) = call(addr, "DeleteTable", json!({"TableName": "records"})).await;
    assert_eq!(status, 500);
    assert_eq!(output["__type"], "InternalServerError");
    assert_eq!(
        call(addr, "ListTables", json!({})).await,
        (200, json!({"TableNames": ["records"]}))
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn reads_and_writes_document_attributes() {
    let temp = tempfile::tempdir().unwrap();
    let (mut server, addr) = start_shard(&temp.path().join("doc.db")).await;
    create_text_table(addr, "documents").await;
    let key = json!({"key":{"S":"one"}});
    let item = json!({
        "key":{"S":"one"},
        "document":{"M":{"list":{"L":[{"BOOL":true},{"NULL":true}]}}},
        "strings":{"SS":["a","b"]},
        "numbers":{"NS":["1","2"]},
        "bytes":{"BS":["AA==","AQ=="]}
    });
    assert_eq!(
        call(
            addr,
            "PutItem",
            json!({"TableName":"documents","Item":item})
        )
        .await,
        (200, json!({}))
    );
    let invalid = json!({"key":{"S":"one"}, "numbers":{"NS":["1","1.0"]}});
    assert_eq!(
        call(
            addr,
            "PutItem",
            json!({"TableName":"documents","Item":invalid})
        )
        .await
        .0,
        400
    );
    assert_eq!(
        call(addr, "GetItem", json!({"TableName":"documents","Key":key})).await,
        (200, json!({"Item":item}))
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn projects_nested_document_paths() {
    let temp = tempfile::tempdir().unwrap();
    let (mut server, addr) = start_shard(&temp.path().join("doc.db")).await;
    create_text_table(addr, "documents").await;
    let item = json!({"key":{"S":"one"}, "doc":{"M":{"a.b":{"S":"selected"}, "list":{"L":[{"N":"1"},{"N":"2"}]}}}});
    assert_eq!(
        call(
            addr,
            "PutItem",
            json!({"TableName":"documents","Item":item})
        )
        .await
        .0,
        200
    );
    assert_eq!(
        call(
            addr,
            "GetItem",
            json!({
                "TableName":"documents", "Key":{"key":{"S":"one"}},
                "ProjectionExpression":"doc.#field, doc.#items[1], absent",
                "ExpressionAttributeNames":{"#field":"a.b","#items":"list"}
            })
        )
        .await,
        (
            200,
            json!({"Item":{"doc":{"M":{"a.b":{"S":"selected"},"list":{"L":[{"N":"2"}]}}}}})
        )
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn conditional_update_is_atomic_and_survives_restart() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("items.db");
    let (mut server, addr) = start_shard(&path).await;
    create_text_table(addr, "records").await;
    let request = json!({
        "TableName":"records", "Key":{"key":{"S":"one"}},
        "UpdateExpression":"SET #counter = :initial",
        "ConditionExpression":"attribute_not_exists(#counter)",
        "ExpressionAttributeNames":{"#counter":"counter"},
        "ExpressionAttributeValues":{":initial":{"N":"1"}},
        "ReturnValues":"ALL_NEW", "ReturnValuesOnConditionCheckFailure":"ALL_OLD"
    });
    let (first, second) = tokio::join!(
        call(addr, "UpdateItem", request.clone()),
        call(addr, "UpdateItem", request)
    );
    let (winner, loser) = if first.0 == 200 {
        (first, second)
    } else {
        (second, first)
    };
    let item = json!({"key":{"S":"one"},"counter":{"N":"1"}});
    assert_eq!(winner, (200, json!({"Attributes":item})));
    assert_eq!(loser.0, 400);
    assert_eq!(loser.1["__type"], "ConditionalCheckFailedException");
    assert_eq!(loser.1["Item"], item);
    stop_shard(&mut server).await;
    let (mut server, addr) = start_shard(&path).await;
    assert_eq!(
        call(
            addr,
            "GetItem",
            json!({"TableName":"records","Key":{"key":{"S":"one"}}})
        )
        .await,
        (200, json!({"Item":item}))
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn returns_requested_old_and_new_attributes_and_preserves_failed_items() {
    let temp = tempdir().unwrap();
    let (mut server, addr) = start_shard(&temp.path().join("items.db")).await;
    create_text_table(addr, "records").await;
    let item = json!({
        "key":{"S":"one"},
        "doc":{"M":{"a":{"N":"1"},"b":{"N":"2"}}},
        "flag":{"BOOL":true},
    });
    let key = json!({"key":{"S":"one"}});
    let mut put = json!({"TableName":"records", "Item":item, "ReturnValues":"ALL_OLD"});
    assert_eq!(call(addr, "PutItem", put.clone()).await, (200, json!({})));
    put["ConditionExpression"] = json!("attribute_exists(flag)");
    assert_eq!(
        call(addr, "PutItem", put).await,
        (200, json!({"Attributes":item}))
    );

    let mut update = json!({
        "TableName":"records", "Key":key, "UpdateExpression":"SET doc.a = :value",
        "ExpressionAttributeValues":{":value":{"N":"3"}}, "ReturnValues":"UPDATED_OLD",
    });
    assert_eq!(
        call(addr, "UpdateItem", update.clone()).await,
        (200, json!({"Attributes":{"doc":{"M":{"a":{"N":"1"}}}}}))
    );
    update["ReturnValues"] = json!("UPDATED_NEW");
    let new = json!({"M":{"a":{"N":"3"}}});
    assert_eq!(
        call(addr, "UpdateItem", update).await,
        (200, json!({"Attributes":{"doc":new}}))
    );
    assert_eq!(call(addr, "UpdateItem", json!({
        "TableName":"records", "Key":key, "UpdateExpression":"REMOVE doc.a", "ReturnValues":"NONE",
    })).await, (200, json!({})));
    let previous = json!({"key":{"S":"one"},"doc":{"M":{"b":{"N":"2"}}},"flag":{"BOOL":true}});
    assert_eq!(
        call(
            addr,
            "UpdateItem",
            json!({
                "TableName":"records","Key":key,"UpdateExpression":"SET flag = :flag",
                "ExpressionAttributeValues":{":flag":{"BOOL":true}},"ReturnValues":"ALL_OLD",
                "ReturnConsumedCapacity":"NONE",
            })
        )
        .await,
        (200, json!({"Attributes":previous}))
    );
    let updated = json!({"key":{"S":"one"},"doc":{"M":{"b":{"N":"2"}}},"flag":{"BOOL":true}});

    let mut delete = json!({
        "TableName":"records", "Key":key,
        "ConditionExpression":"attribute_not_exists(flag)",
        "ReturnValues":"ALL_OLD","ReturnValuesOnConditionCheckFailure":"NONE",
    });
    let (status, error) = call(addr, "DeleteItem", delete.clone()).await;
    assert_eq!(status, 400);
    assert_eq!(error["__type"], "ConditionalCheckFailedException");
    assert!(error.get("Item").is_none());
    delete["ConditionExpression"] = json!("attribute_exists(flag)");
    assert_eq!(
        call(addr, "DeleteItem", delete).await,
        (200, json!({"Attributes":updated}))
    );
    assert_eq!(
        call(
            addr,
            "UpdateItem",
            json!({"TableName":"records", "Key":key, "ReturnValues":"ALL_NEW"})
        )
        .await,
        (200, json!({"Attributes":key}))
    );
    assert_eq!(
        call(addr, "UpdateItem", json!({"TableName":"records", "Key":{"key":{"S":"two"}}, "UpdateExpression":"REMOVE doc.x", "ReturnValues":"ALL_NEW"})).await,
        (200, json!({}))
    );
    assert_eq!(
        call(
            addr,
            "GetItem",
            json!({"TableName":"records", "Key":{"key":{"S":"two"}}})
        )
        .await,
        (200, json!({}))
    );
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn rejects_invalid_item_expressions_without_mutation() {
    let temp = tempdir().unwrap();
    let (mut server, addr) = start_shard(&temp.path().join("items.db")).await;
    create_text_table(addr, "records").await;
    let item = json!({"key":{"S":"one"},"flag":{"BOOL":true}});
    let key = json!({"key":{"S":"one"}});
    assert_eq!(
        call(addr, "PutItem", json!({"TableName":"records","Item":item}))
            .await
            .0,
        200
    );
    for (operation, body) in [
        (
            "UpdateItem",
            json!({"TableName":"records","UpdateExpression":"REMOVE flag"}),
        ),
        (
            "GetItem",
            json!({"TableName":"records","Key":key,"ProjectionExpression":"flag, flag.x"}),
        ),
        (
            "GetItem",
            json!({"TableName":"records","Key":key,"ExpressionAttributeNames":{"#extra":"unused"}}),
        ),
        (
            "PutItem",
            json!({"TableName":"records","Item":item,"ConditionExpression":"attribute_exists("}),
        ),
        (
            "PutItem",
            json!({"TableName":"records","Item":item,"ReturnValues":"bad"}),
        ),
        (
            "DeleteItem",
            json!({"TableName":"records","Key":key,"ReturnValuesOnConditionCheckFailure":"bad"}),
        ),
        (
            "DeleteItem",
            json!({"TableName":"records","Key":key,"ConditionExpression":"flag ="}),
        ),
        (
            "DeleteItem",
            json!({"TableName":"records","Key":key,"ReturnConsumedCapacity":"TOTAL"}),
        ),
        (
            "PutItem",
            json!({"TableName":"records","Item":item,"ExpressionAttributeNames":{"#extra":"unused"}}),
        ),
        (
            "UpdateItem",
            json!({"TableName":"records","Key":key,"UpdateExpression":"SET a = :v","ExpressionAttributeValues":{":v":{"S":"x".repeat(400*1024 - 5)}}}),
        ),
        (
            "UpdateItem",
            json!({"TableName":"records","Key":key,"UpdateExpression":"REMOVE #key","ExpressionAttributeNames":{"#key":"key"}}),
        ),
        (
            "UpdateItem",
            json!({"TableName":"records","Key":key,"UpdateExpression":"SET flag = :flag, doc.a = :flag","ExpressionAttributeValues":{":flag":{"BOOL":false}}}),
        ),
        (
            "UpdateItem",
            json!({"TableName":"records","Key":key,"UpdateExpression":"SET flag = :undefined"}),
        ),
    ] {
        let (status, error) = call(addr, operation, body).await;
        assert_eq!(status, 400);
        assert_eq!(error["__type"], "ValidationException");
    }
    assert_eq!(
        call(addr, "GetItem", json!({"TableName":"records","Key":key})).await,
        (200, json!({"Item":item}))
    );
    stop_shard(&mut server).await;
}
