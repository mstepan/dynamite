use std::{env, io::Write, process::Stdio, time::Duration};

use tempfile::tempdir;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::timeout,
};

use super::Shard;

#[tokio::test]
async fn handles_missing_and_binary_keys() {
    let dir = tempdir().unwrap();
    let shard = Shard::open(dir.path().join("shard.db")).await.unwrap();
    assert_eq!(shard.get(b"missing").await.unwrap(), None);
    shard.delete(b"missing").await.unwrap();
    assert_eq!(shard.get(b"missing").await.unwrap(), None);

    shard.put(b"\x00\xff", b"").await.unwrap();
    assert_eq!(shard.get(b"\x00\xff").await.unwrap(), Some(vec![]));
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
    assert_eq!(
        shard.get(b"inserted").await.unwrap(),
        Some(b"value".to_vec())
    );
    assert_eq!(
        shard.get(b"overwritten").await.unwrap(),
        Some(b"new".to_vec())
    );
    assert_eq!(shard.get(b"deleted").await.unwrap(), None);
}

#[tokio::test]
#[ignore = "child process for the restart test"]
async fn writer_process() {
    let Some(path) = env::var_os("DYNAMITE_RESTART_TEST_PATH") else {
        return;
    };
    let shard = Shard::open(path).await.unwrap();
    shard.put(b"inserted", b"value").await.unwrap();
    shard.put(b"overwritten", b"old").await.unwrap();
    shard.put(b"overwritten", b"new").await.unwrap();
    shard.put(b"deleted", b"value").await.unwrap();
    shard.delete(b"deleted").await.unwrap();

    println!("DYNAMITE_WRITES_ACKNOWLEDGED");
    std::io::stdout().flush().unwrap();
    // Keep the database open until the parent kills us or closes its pipe.
    std::io::stdin().read_line(&mut String::new()).unwrap();
    drop(shard);
}
