use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, Method, Request};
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

// R104. The bytes of a request body stay charged to the aggregate budget for as long as
// anything holds the body, planning included. A large body is planned on a blocking thread;
// when the client goes away the request future is dropped, but the thread keeps the body
// until it has finished, so the reservation has to be where the body is.
mod body_accounting {
    use super::*;
    use crate::hooks::RouterHooks;
    use crate::proxy::BLOCKING_PLAN_BYTES;
    use std::sync::mpsc;
    use std::sync::Mutex;

    /// A hook set whose model remap parks the planning thread until the test lets it go.
    struct Parked {
        entered: Mutex<mpsc::Sender<()>>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl RouterHooks for Parked {
        fn remap_model(&self, model: &str, _headers: &HeaderMap) -> String {
            let _ = self.entered.lock().unwrap().send(());
            let _ = self.release.lock().unwrap().recv();
            model.to_string()
        }
    }

    pub(super) struct Rig {
        pub state: Arc<State>,
        pub entered: mpsc::Receiver<()>,
        pub release: mpsc::Sender<()>,
        pub body: Bytes,
    }

    pub(super) fn rig() -> Rig {
        let (events, _rx) = std::sync::mpsc::sync_channel(8);
        let spec = kenari_plan::RouterSpec {
            native_base: None,
            kenari_base: "https://gateway.invalid".into(),
            hooks: "passthrough",
            hooks_config: serde_json::Value::Null,
            caller_auth: kenari_plan::CallerAuth::None,
            trace: false,
        };
        let options = StartOptions {
            limits: Limits {
                max_buffered_bytes: 8 * BLOCKING_PLAN_BYTES,
                ..Limits::default()
            },
            proxy: UpstreamProxy::none(),
        };
        let mut state = build_state(&spec, None, None, &[], &[], events, options).unwrap();
        let (entered_tx, entered) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        state.planner = Arc::new(Planner {
            hooks: Box::new(Parked {
                entered: Mutex::new(entered_tx),
                release: Mutex::new(release_rx),
            }),
            models: Default::default(),
            has_key: true,
            has_native: false,
        });
        let mut body = br#"{"model":"glm-5-2","pad":""#.to_vec();
        body.resize(BLOCKING_PLAN_BYTES + 4096, b'x');
        body.extend_from_slice(br#""}"#);
        Rig {
            state: Arc::new(state),
            entered,
            release,
            body: Bytes::from(body),
        }
    }

    pub(super) async fn until(what: &str, mut cond: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !cond() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r104_a_cancelled_request_keeps_its_body_charged_until_planning_lets_go() {
    let rig = body_accounting::rig();
    let held = rig.body.len();
    let state = Arc::clone(&rig.state);
    let body = rig.body.clone();
    // The request future, as `route` runs it: reserve the body, then plan it.
    let request = tokio::spawn(async move {
        let mut reservation = state.budget.reservation();
        assert!(reservation.grow(body.len()));
        let (planned, reservation) = state
            .plan(
                &Method::POST,
                "/v1/messages",
                &HeaderMap::new(),
                body,
                reservation,
            )
            .await;
        drop(reservation);
        planned.map(|_| ())
    });
    // Planning is running on its blocking thread, holding the body.
    let entered = rig.entered;
    tokio::task::spawn_blocking(move || entered.recv().unwrap())
        .await
        .unwrap();
    assert_eq!(rig.state.budget.used(), held);

    // The client goes away: the request future is dropped.
    request.abort();
    let _ = request.await;
    // The blocking thread still holds the body, so it is still charged.
    assert_eq!(
        rig.state.budget.used(),
        held,
        "the reservation was given back while planning still held the body"
    );

    // Planning ends, drops the body, and only then is the budget given back.
    rig.release.send(()).unwrap();
    body_accounting::until("the budget to be given back", || {
        rig.state.budget.used() == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r104_a_request_that_finishes_gives_its_body_back_once() {
    let rig = body_accounting::rig();
    let held = rig.body.len();
    rig.release.send(()).unwrap();
    let state = Arc::clone(&rig.state);
    let body = rig.body.clone();
    let mut reservation = state.budget.reservation();
    assert!(reservation.grow(body.len()));
    let (planned, reservation) = state
        .plan(
            &Method::POST,
            "/v1/messages",
            &HeaderMap::new(),
            body,
            reservation,
        )
        .await;
    assert!(planned.is_ok());
    assert_eq!(
        rig.state.budget.used(),
        held,
        "still held until the request is done"
    );
    drop(reservation);
    assert_eq!(rig.state.budget.used(), 0);
}
