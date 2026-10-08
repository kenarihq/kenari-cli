use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::Request;
use http_body_util::{BodyExt, Full};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

// R40. A listener that fails (out of file descriptors, a resource limit) used to be
// retried with no pause at all: one core pinned for as long as the condition lasted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r40_the_accept_loop_backs_off_after_an_error_instead_of_spinning() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (signal, stop) = tokio::sync::watch::channel(false);
    let counter = Arc::clone(&calls);
    let task = tokio::spawn(accept_loop(
        move || {
            let counter = Arc::clone(&counter);
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                // A real accept error is ready at once; yield so the test can observe.
                tokio::task::yield_now().await;
                Err(std::io::Error::other("too many open files"))
            }
        },
        stop,
        |_| {},
    ));
    tokio::time::sleep(Duration::from_millis(400)).await;
    let _ = signal.send(true);
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("the accept loop must still stop promptly")
        .unwrap();
    let n = calls.load(Ordering::SeqCst);
    // 400 ms at one try per 50 ms is 9 at most; a spin is thousands.
    assert!(
        (1..=12).contains(&n),
        "accept was retried {n} times in 400 ms"
    );
}

// R40. An idle pooled connection is closed by the router after the pool's idle timeout,
// not left open until the next request or the peer's own timeout. That needs the pool's
// timer, so the reaper actually runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r40_an_idle_upstream_connection_is_closed_after_the_idle_timeout() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (closed_tx, closed_rx) = tokio::sync::oneshot::channel::<bool>();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        let mut buf = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = stream.read(&mut buf).await.unwrap();
            head.extend_from_slice(&buf[..n]);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok")
            .await
            .unwrap();
        // The next thing the router does with an idle connection is hang up.
        let eof = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buf))
            .await
            .map(|read| matches!(read, Ok(0) | Err(_)))
            .unwrap_or(false);
        let _ = closed_tx.send(eof);
    });

    let client = build_client_with(Duration::from_millis(100), UpstreamProxy::none());
    let request = Request::get(format!("http://{addr}/"))
        .body(Full::new(Bytes::new()))
        .unwrap();
    let response = client.request(request).await.unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"ok");
    assert!(
        closed_rx.await.unwrap(),
        "the idle connection was still open 3 s after a 100 ms idle timeout"
    );
}

#[test]
fn the_production_pool_keeps_idle_connections_for_ninety_seconds() {
    assert_eq!(UPSTREAM_IDLE_TIMEOUT, Duration::from_secs(90));
}
