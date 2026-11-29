use std::time::Duration;

use tempfile::tempdir;
use tokio::{process::Command, time::timeout};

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
