use std::{env, io::Write, pin::pin, process::Stdio, sync::Arc, time::Duration};

use redb::{
    Database, MultimapTableDefinition, ReadableDatabase, ReadableTable, ReadableTableMetadata,
    TableDefinition,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::oneshot,
    time::timeout,
};

use super::Shard;

const LEGACY: TableDefinition<&[u8], &[u8]> = TableDefinition::new("items");
const PREVIOUS: TableDefinition<&[u8], &str> = TableDefinition::new("items");
const TABLE: &str = "records";

fn text_table() -> crate::dynamodb::Table {
    serde_json::from_value(json!({
        "key": {"partition": {"name": "key", "scalar": "S"}, "sort": null},
        "billing": "OnDemand"
    }))
    .unwrap()
}

fn key(value: &str) -> crate::dynamodb::Item {
    serde_json::from_value(json!({"key": {"S": value}})).unwrap()
}

fn item(key: &str, value: &str) -> crate::dynamodb::Item {
    serde_json::from_value(json!({"key": {"S": key}, "value": {"S": value}})).unwrap()
}

#[tokio::test]
async fn rejects_older_formats_without_changing_their_items() {
    let dir = tempdir().unwrap();
    let old = dir.path().join("legacy.db");
    let previous = dir.path().join("previous.db");
    let key = b"name".as_slice();

    let database = Database::create(&old).unwrap();
    let transaction = database.begin_write().unwrap();
    transaction
        .open_table(LEGACY)
        .unwrap()
        .insert(key, b"Ada".as_slice())
        .unwrap();
    transaction.commit().unwrap();
    drop(database);

    let database = Database::create(&previous).unwrap();
    let transaction = database.begin_write().unwrap();
    transaction
        .open_table(PREVIOUS)
        .unwrap()
        .insert(key, r#"{"key":{"S":"name"}}"#)
        .unwrap();
    transaction.commit().unwrap();
    drop(database);

    for path in [&old, &previous] {
        assert!(matches!(
            Shard::open(path).await,
            Err(super::Error::UnsupportedFormat)
        ));
    }
    let database = Database::open(old).unwrap();
    let table = database.begin_read().unwrap().open_table(LEGACY).unwrap();
    assert_eq!(table.get(key).unwrap().unwrap().value(), b"Ada");
    let database = Database::open(previous).unwrap();
    let table = database.begin_read().unwrap().open_table(PREVIOUS).unwrap();
    assert_eq!(
        table.get(key).unwrap().unwrap().value(),
        r#"{"key":{"S":"name"}}"#
    );
}

#[tokio::test]
async fn rejects_an_incompatible_items_table() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    let items = MultimapTableDefinition::<&str, &str>::new("items");
    let database = Database::create(&path).unwrap();
    let transaction = database.begin_write().unwrap();
    transaction.open_multimap_table(items).unwrap();
    transaction.commit().unwrap();
    drop(database);

    let error = Shard::open(&path).await.err().expect("incompatible schema");
    assert!(matches!(error, super::Error::UnsupportedFormat));
    let database = Database::open(&path).unwrap();
    assert!(
        database
            .begin_read()
            .unwrap()
            .open_multimap_table(items)
            .is_ok()
    );
}

#[tokio::test]
async fn reports_when_a_blocking_storage_task_panics() {
    let result = super::run_blocking(|| -> Result<(), _> { panic!("storage task panic") }).await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("storage task panic")
    );
}

#[tokio::test]
async fn reports_storage_failures_for_item_operations_and_listing() {
    let dir = tempdir().unwrap();
    let shard = Shard::open(dir.path().join("shard.db")).await.unwrap();
    shard.create("dynamite".into(), text_table()).await.unwrap();
    let transaction = shard.database.begin_write().unwrap();
    transaction
        .delete_table(super::items_table("items:dynamite"))
        .unwrap();
    let incompatible = MultimapTableDefinition::<&str, &str>::new("items:dynamite");
    transaction.open_multimap_table(incompatible).unwrap();
    transaction.commit().unwrap();

    let shard = Arc::new(shard);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, shutdown) = oneshot::channel();
    let signal = pin!(async {
        shutdown.await.unwrap();
        Ok(())
    });
    let server = crate::serve(
        shard.clone(),
        Box::new(move |cx| listener.poll_accept(cx)),
        signal,
    );
    let client = async {
        for (operation, field) in [
            ("GetItem", "Key"),
            ("PutItem", "Item"),
            ("DeleteItem", "Key"),
            ("ListTables", ""),
        ] {
            let body = if operation == "ListTables" {
                let transaction = shard.database.begin_write().unwrap();
                transaction.delete_table(super::CATALOG).unwrap();
                transaction.commit().unwrap();
                json!({})
            } else {
                json!({"TableName": "dynamite", field: {"key": {"S": "example"}}})
            }
            .to_string();
            let request = format!(
                "POST / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nX-Amz-Target: DynamoDB_20120810.{operation}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            let (headers, body) = response.split_once("\r\n\r\n").unwrap();
            assert!(
                headers.starts_with("HTTP/1.1 500"),
                "{operation}: {headers}"
            );
            assert_eq!(
                serde_json::from_str::<Value>(body).unwrap()["__type"],
                "InternalServerError"
            );
        }
        stop.send(()).unwrap();
    };
    let (result, ()) = timeout(Duration::from_secs(10), async {
        tokio::join!(server, client)
    })
    .await
    .unwrap();
    result.unwrap();
    assert!(
        shard
            .database
            .begin_read()
            .unwrap()
            .open_multimap_table(incompatible)
            .is_ok()
    );
}

#[tokio::test]
async fn opening_a_directory_returns_an_error() {
    let dir = tempdir().unwrap();
    assert!(Shard::open(dir.path()).await.is_err());
}

#[tokio::test]
async fn acknowledged_mutations_survive_writer_process_kill() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    let mut writer = Command::new(env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "shard::tests::writer_process",
            "--nocapture",
        ])
        .env("DYNAMITE_RESTART_TEST_PATH", &path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut output = BufReader::new(writer.stdout.take().unwrap()).lines();
    timeout(Duration::from_secs(15), async {
        while let Some(line) = output.next_line().await.unwrap() {
            if line.contains("DYNAMITE_WRITES_ACKNOWLEDGED") {
                return;
            }
        }
        panic!("writer exited before acknowledging its mutations");
    })
    .await
    .expect("writer did not acknowledge its mutations in time");
    assert!(writer.try_wait().unwrap().is_none());
    writer.kill().await.unwrap();

    let shard = Shard::open(&path).await.unwrap();
    assert_eq!(shard.list(None, 100).await.unwrap(), [TABLE]);
    for (name, value) in [("inserted", "value"), ("overwritten", "new")] {
        assert_eq!(
            shard.get(TABLE.into(), key(name)).await.unwrap(),
            Some(item(name, value))
        );
    }
    assert_eq!(shard.get(TABLE.into(), key("deleted")).await.unwrap(), None);
    assert!(matches!(
        shard.describe("removed".into()).await,
        Err(super::Error::NotFound)
    ));
}

#[tokio::test]
#[ignore = "child process for the restart test"]
async fn writer_process() {
    let Some(path) = env::var_os("DYNAMITE_RESTART_TEST_PATH") else {
        return;
    };
    let shard = Shard::open(path).await.unwrap();
    shard.create(TABLE.into(), text_table()).await.unwrap();
    shard.create("removed".into(), text_table()).await.unwrap();
    shard
        .write_item(
            "removed".into(),
            item("stale", "value"),
            super::Write::unconditional(false),
        )
        .await
        .unwrap();
    shard.delete_table("removed".into()).await.unwrap();
    for (name, value) in [
        ("inserted", "value"),
        ("overwritten", "old"),
        ("overwritten", "new"),
        ("deleted", "value"),
    ] {
        shard
            .write_item(
                TABLE.into(),
                item(name, value),
                super::Write::unconditional(false),
            )
            .await
            .unwrap();
    }
    shard
        .write_item(
            TABLE.into(),
            key("deleted"),
            super::Write::unconditional(true),
        )
        .await
        .unwrap();

    println!("DYNAMITE_WRITES_ACKNOWLEDGED");
    std::io::stdout().flush().unwrap();
    // Keep the database open until the parent kills us or closes its pipe.
    std::io::stdin().read_line(&mut String::new()).unwrap();
    drop(shard);
}

#[tokio::test]
async fn rejects_item_expression_shards_even_when_empty() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    let old_catalog = TableDefinition::<&str, &str>::new("catalog_v1");
    let database = Database::create(&path).unwrap();
    let write = database.begin_write().unwrap();
    write.open_table(old_catalog).unwrap();
    write.commit().unwrap();
    drop(database);

    assert!(matches!(
        Shard::open(&path).await,
        Err(super::Error::UnsupportedFormat)
    ));
    let database = Database::open(&path).unwrap();
    assert!(
        database
            .begin_read()
            .unwrap()
            .open_table(old_catalog)
            .unwrap()
            .is_empty()
            .unwrap()
    );
}
