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
    let mut child = Command::new(env!("CARGO_BIN_EXE_dynamite-shard"))
        .arg(path)
        .args(["--listen", "127.0.0.1:0"])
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
            json!({"TableName": "dynamite", "Item": key, "ReturnValues": "ALL_OLD"}),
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
    let database = Database::create(&path).unwrap();
    let transaction = database.begin_write().unwrap();
    transaction
        .open_table(TableDefinition::<&[u8], &str>::new("items"))
        .unwrap()
        .insert(b"broken".as_slice(), "{")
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
