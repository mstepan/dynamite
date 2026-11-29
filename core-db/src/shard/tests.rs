use std::{env, io::Write, path::Path, process::Stdio, time::Duration};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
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
