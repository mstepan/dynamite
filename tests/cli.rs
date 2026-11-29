use std::{path::Path, process::Stdio, time::Duration};

use tempfile::tempdir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

const DEADLINE: Duration = Duration::from_secs(10);

fn dynamite(path: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dynamite"));
    command
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

#[tokio::test]
async fn startup_help_does_not_open_a_shard() {
    let dir = tempdir().unwrap();
    let output = timeout(
        DEADLINE,
        dynamite(Path::new("--help"))
            .current_dir(dir.path())
            .output(),
    )
    .await
    .unwrap()
    .unwrap();

    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("<DB_PATH>"));
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[tokio::test]
async fn interactive_help_returns_to_the_session() {
    let dir = tempdir().unwrap();
    let mut child = dynamite(&dir.path().join("shard.db")).spawn().unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"help put\nput name Ada  Lovelace\nget name\nexit\n")
        .await
        .unwrap();
    let output = timeout(DEADLINE, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("put <KEY> <VALUE>"));
    assert!(stdout.ends_with("OK\nAda  Lovelace\n"));
}

#[tokio::test]
async fn commands_share_a_shard_and_persist_between_sessions() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    let mut child = dynamite(&path).spawn().unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"put name Ada Lovelace\nget name\ninvalid\nput remove me\ndelete remove\nget remove\nexit\n")
        .await
        .unwrap();
    let output = timeout(DEADLINE, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"OK\nAda Lovelace\nOK\nOK\n(missing)\n");
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid"));

    let mut child = dynamite(&path).spawn().unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"get name\nget remove\n")
        .await
        .unwrap();
    let output = timeout(DEADLINE, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"Ada Lovelace\n(missing)\n");
}

#[cfg(unix)]
#[tokio::test]
async fn ctrl_c_closes_the_shard_while_stdin_is_open() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    let mut child = dynamite(&path).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"put key value\n").await.unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let response = timeout(DEADLINE, stdout.next_line())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response.as_deref(), Some("OK"));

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
    drop(stdin);

    let shard = dynamite::Shard::open(path).await.unwrap();
    assert_eq!(shard.get(b"key").await.unwrap(), Some(b"value".to_vec()));
}
