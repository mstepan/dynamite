use std::{
    env::consts::EXE_SUFFIX,
    net::SocketAddr,
    path::Path,
    process::{Output, Stdio},
    time::Duration,
};

use tempfile::tempdir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    process::{Child, Command},
    time::timeout,
};

const DEADLINE: Duration = Duration::from_secs(10);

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
    let output = run_cli(addr, b"help put\nput name Ada  Lovelace\nget name\ninvalid\nput remove me\ndelete remove\nget remove\nexit\n").await;
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("put <KEY> <VALUE>"));
    assert!(stdout.ends_with("OK\nAda  Lovelace\nOK\nOK\n(missing)\n"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid"));
    stop_shard(&mut server).await;

    let (mut server, addr) = start_shard(&path).await;
    let output = run_cli(addr, b"get name\nget remove\n").await;
    assert!(output.status.success());
    assert_eq!(output.stdout, b"Ada  Lovelace\n(missing)\n");
    stop_shard(&mut server).await;
}

#[tokio::test]
async fn client_exit_keeps_shard_available() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    let mut client = cli(addr).spawn().unwrap();
    let mut stdin = client.stdin.take().unwrap();
    stdin.write_all(b"exit\n").await.unwrap();
    let output = timeout(DEADLINE, client.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success());
    drop(stdin);

    let output = run_cli(addr, b"get missing\n").await;
    assert!(output.status.success());
    assert_eq!(output.stdout, b"(missing)\n");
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

#[cfg(unix)]
#[tokio::test]
async fn ctrl_c_closes_idle_connections() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    let mut connection = BufReader::new(TcpStream::connect(addr).await.unwrap()).lines();
    connection
        .get_mut()
        .write_all(b"{\"op\":\"get\",\"key\":[]}\n")
        .await
        .unwrap();
    assert!(
        timeout(DEADLINE, connection.next_line())
            .await
            .unwrap()
            .unwrap()
            .is_some()
    );

    stop_shard(&mut server).await;
    assert_eq!(
        timeout(DEADLINE, connection.next_line())
            .await
            .unwrap()
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn malformed_and_oversized_requests_are_isolated() {
    let dir = tempdir().unwrap();
    let (mut server, addr) = start_shard(&dir.path().join("shard.db")).await;
    let mut connection = BufReader::new(TcpStream::connect(addr).await.unwrap()).lines();
    connection
        .get_mut()
        .write_all(b"invalid\n{\"op\":\"get\",\"key\":[255]}\n")
        .await
        .unwrap();
    for expected in ["error", "missing"] {
        let reply = timeout(DEADLINE, connection.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["status"], expected);
    }

    timeout(
        DEADLINE,
        connection.get_mut().write_all(&vec![b'x'; 1024 * 1024]),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        timeout(DEADLINE, connection.next_line())
            .await
            .unwrap()
            .unwrap(),
        None
    );

    let output = run_cli(addr, b"put live yes\nget live\nexit\n").await;
    assert!(output.status.success());
    assert_eq!(output.stdout, b"OK\nyes\n");
    stop_shard(&mut server).await;
}
