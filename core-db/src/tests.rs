use std::{future, io, pin::pin, task::Poll, time::Duration};

use tempfile::tempdir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{oneshot, watch},
    time::timeout,
};

use super::{Shard, ShardStartupArgs, log_connection_task, run, serve};

#[tokio::test]
async fn shutdown_during_startup_does_not_open_storage() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("shard.db");
    let args = ShardStartupArgs {
        db_path: path.clone(),
        listen: "127.0.0.1:0".parse().unwrap(),
        allow_non_loopback: false,
    };
    run(args, pin!(future::ready(Ok(()))), &|_| {
        panic!("shard became ready")
    })
    .await
    .unwrap();
    assert!(!path.exists());
}

#[tokio::test]
async fn startup_failures_do_not_announce_readiness() {
    let dir = tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    for (db_path, listen, expected) in [
        (
            dir.path().join("shard.db"),
            "0.0.0.0:0".parse().unwrap(),
            "loopback",
        ),
        (
            dir.path().to_owned(),
            "127.0.0.1:0".parse().unwrap(),
            "Could not open shard",
        ),
        (
            dir.path().join("shard.db"),
            listener.local_addr().unwrap(),
            "Could not listen on",
        ),
    ] {
        let error = run(
            ShardStartupArgs {
                db_path,
                listen,
                allow_non_loopback: false,
            },
            pin!(future::pending()),
            &|_| panic!("shard became ready"),
        )
        .await
        .unwrap_err();
        assert!(format!("{error:#}").contains(expected));
    }
}

#[tokio::test]
async fn server_shutdown_closes_an_open_http_connection() {
    let dir = tempdir().unwrap();
    let args = ShardStartupArgs {
        db_path: dir.path().join("shard.db"),
        listen: "127.0.0.1:0".parse().unwrap(),
        allow_non_loopback: false,
    };
    let (ready, mut address) = watch::channel(None);
    let (stop, shutdown) = oneshot::channel();
    let announce = |addr| {
        ready.send_replace(Some(addr));
    };
    let signal = pin!(async {
        shutdown.await.unwrap();
        Ok(())
    });
    let server = run(args, signal, &announce);
    let client = async {
        let addr = address.wait_for(Option::is_some).await.unwrap().unwrap();
        let mut broken = TcpStream::connect(addr).await.unwrap();
        broken.write_all(b"POST / NOT-HTTP\r\n\r\n").await.unwrap();
        let mut response = String::new();
        broken.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 400"));

        let stream = TcpStream::connect(addr).await.unwrap();
        let mut stream = BufReader::new(stream);
        stream
            .get_mut()
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        response.clear();
        stream.read_line(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 400"));
        stop.send(()).unwrap();
        response.clear();
        stream.read_to_string(&mut response).await.unwrap();
    };
    let (result, ()) = timeout(Duration::from_secs(10), async {
        tokio::join!(server, client)
    })
    .await
    .unwrap();
    result.unwrap();
}

#[tokio::test]
async fn listener_failure_is_returned_to_the_caller() {
    let dir = tempdir().unwrap();
    let shard = Shard::open(dir.path().join("shard.db")).await.unwrap();
    let error = serve(
        shard.into(),
        Box::new(|_| Poll::Ready(Err(io::Error::other("listener failed")))),
        pin!(future::pending()),
    )
    .await
    .unwrap_err();
    assert_eq!(
        format!("{error:#}"),
        "Could not accept connection: listener failed"
    );
}

#[tokio::test]
async fn connection_task_failure_does_not_panic_the_supervisor() {
    log_connection_task(tokio::spawn(async {}).await);
    let task = tokio::spawn(async { panic!("connection failed") });
    let failure = task.await.unwrap_err();
    assert!(failure.is_panic());
    log_connection_task(Err(failure));
}
