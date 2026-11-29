use std::{env, io::Write, path::Path, pin::pin, process::Stdio, sync::Arc, time::Duration};

use redb::{Database, MultimapTableDefinition, ReadableDatabase, ReadableTable, TableDefinition};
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

fn seed_legacy(path: &Path, rows: &[(&[u8], &[u8])]) {
    let database = Database::create(path).unwrap();
    let transaction = database.begin_write().unwrap();
    {
        let mut table = transaction.open_table(LEGACY).unwrap();
        for &(key, value) in rows {
            table.insert(key, value).unwrap();
        }
    }
    transaction.commit().unwrap();
}

#[tokio::test]
async fn upgrades_legacy_items_once() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    seed_legacy(&path, &[(b"name", b"Ada")]);

    let shard = Shard::open(&path).await.unwrap();
    let item = shard.get(b"name").await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&item).unwrap(),
        json!({"key": {"S": "name"}, "value": {"S": "Ada"}}),
    );
    shard.delete(b"name").await.unwrap();
    drop(shard);

    let database = Database::open(&path).unwrap();
    assert!(matches!(
        database.begin_read().unwrap().open_table(LEGACY),
        Err(redb::TableError::TableTypeMismatch(_))
    ));
    drop(database);
    assert!(
        Shard::open(&path)
            .await
            .unwrap()
            .get(b"name")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn failed_upgrade_preserves_the_legacy_table() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    seed_legacy(&path, &[(b"a", b"valid"), (b"z", b"\xff")]);

    assert!(Shard::open(&path).await.is_err());
    let database = Database::open(&path).unwrap();
    let table = database.begin_read().unwrap().open_table(LEGACY).unwrap();
    assert_eq!(
        table.get(b"a".as_slice()).unwrap().unwrap().value(),
        b"valid"
    );
    assert_eq!(
        table.get(b"z".as_slice()).unwrap().unwrap().value(),
        b"\xff"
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
    assert!(error.to_string().contains("multimap"));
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
async fn rejects_unrepresentable_legacy_keys() {
    for (key, expected) in [
        (b"\xff".as_slice(), "invalid UTF-8"),
        (b"".as_slice(), "Partition key must contain"),
    ] {
        let dir = tempdir().unwrap();
        let path = dir.path().join("shard.db");
        seed_legacy(&path, &[(key, b"value")]);
        let error = Shard::open(&path).await.err().expect("invalid legacy key");
        assert!(error.to_string().contains(expected));
        let database = Database::open(&path).unwrap();
        let table = database.begin_read().unwrap().open_table(LEGACY).unwrap();
        assert_eq!(table.get(key).unwrap().unwrap().value(), b"value");
    }
}

#[tokio::test]
async fn reports_storage_failures_for_all_dynamodb_item_operations() {
    let dir = tempdir().unwrap();
    let shard = Shard::open(dir.path().join("shard.db")).await.unwrap();
    let transaction = shard.database.begin_write().unwrap();
    transaction.delete_table(super::ITEMS).unwrap();
    let incompatible = MultimapTableDefinition::<&str, &str>::new("items");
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
        ] {
            let body =
                json!({"TableName": "dynamite", field: {"key": {"S": "example"}}}).to_string();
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
async fn handles_missing_and_binary_keys() {
    let dir = tempdir().unwrap();
    let shard = Shard::open(dir.path().join("shard.db")).await.unwrap();
    assert_eq!(shard.get(b"missing").await.unwrap(), None);
    shard.delete(b"missing").await.unwrap();
    assert_eq!(shard.get(b"missing").await.unwrap(), None);

    shard.put(b"\x00\xff", "").await.unwrap();
    assert_eq!(shard.get(b"\x00\xff").await.unwrap(), Some(String::new()));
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
    assert_eq!(shard.get(b"inserted").await.unwrap(), Some("value".into()));
    assert_eq!(shard.get(b"overwritten").await.unwrap(), Some("new".into()));
    assert_eq!(shard.get(b"deleted").await.unwrap(), None);
}

#[tokio::test]
#[ignore = "child process for the restart test"]
async fn writer_process() {
    let Some(path) = env::var_os("DYNAMITE_RESTART_TEST_PATH") else {
        return;
    };
    let shard = Shard::open(path).await.unwrap();
    shard.put(b"inserted", "value").await.unwrap();
    shard.put(b"overwritten", "old").await.unwrap();
    shard.put(b"overwritten", "new").await.unwrap();
    shard.put(b"deleted", "value").await.unwrap();
    shard.delete(b"deleted").await.unwrap();

    println!("DYNAMITE_WRITES_ACKNOWLEDGED");
    std::io::stdout().flush().unwrap();
    // Keep the database open until the parent kills us or closes its pipe.
    std::io::stdin().read_line(&mut String::new()).unwrap();
    drop(shard);
}
