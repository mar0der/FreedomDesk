use super::*;
use crate::client::dial_relay;
use std::io::{Read, Write};

const HT: &str = "host-token-1234";
const VT: &str = "view-token-5678";

async fn start(limits: Limits) -> SocketAddr {
    let _ = env_logger::builder().is_test(true).try_init();
    let pairing = Arc::new(PairingTable::new());
    pairing.insert("s1", HT, VT).unwrap();
    pairing.insert("s2", "host-token-s2", "view-token-s2").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(RelayServer::new(addr, pairing).with_limits(limits).serve(listener));
    addr
}

fn quick() -> Limits {
    Limits {
        handshake_timeout: Duration::from_millis(300),
        keepalive: Duration::from_millis(100),
        max_wait: Duration::from_secs(30),
        idle_timeout: Duration::from_secs(30),
        ..Limits::default()
    }
}

async fn send_frame(s: &mut TcpStream, body: &[u8]) {
    s.write_all(&(body.len() as u32).to_be_bytes()).await.unwrap();
    s.write_all(body).await.unwrap();
}

async fn join(addr: SocketAddr, role: Role, session: &str, token: &str) -> TcpStream {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let j = ClientMsg::Join { role, session_id: session.into(), token: zeroize::Zeroizing::new(token.into()) };
    send_frame(&mut s, &encode_ctrl(&j).unwrap()).await;
    s
}

/// Next control message, or None on EOF / timeout.
async fn recv(s: &mut TcpStream) -> Option<ServerMsg> {
    let fut = async {
        let mut len = [0u8; 4];
        s.read_exact(&mut len).await.ok()?;
        let mut b = vec![0u8; u32::from_be_bytes(len) as usize];
        s.read_exact(&mut b).await.ok()?;
        fd_relay_proto::decode_ctrl_server(&b).ok()
    };
    tokio::time::timeout(Duration::from_secs(3), fut).await.ok().flatten()
}

/// True when the server closed the connection (EOF/reset) within 3 s.
async fn closed(s: &mut TcpStream) -> bool {
    let mut b = [0u8; 256];
    loop {
        match tokio::time::timeout(Duration::from_secs(3), s.read(&mut b)).await {
            Ok(Ok(0)) | Ok(Err(_)) => return true,
            Ok(Ok(_)) => continue, // drain control frames
            Err(_) => return false,
        }
    }
}

fn is_err(m: &Option<ServerMsg>, want: &str) -> bool {
    matches!(m, Some(ServerMsg::Error { message }) if message == want)
}

/// Skip keepalives; return the first other message.
async fn recv_non_wait(s: &mut TcpStream) -> Option<ServerMsg> {
    for _ in 0..200 {
        match recv(s).await {
            Some(ServerMsg::WaitPeer) => continue,
            m => return m,
        }
    }
    None
}

#[tokio::test(flavor = "multi_thread")]
async fn tcp_splice_smoke() {
    let addr = start(quick()).await;
    let rt = format!("tcp://{addr}");
    let host = std::thread::spawn({
        let rt = rt.clone();
        move || dial_relay(&rt, Role::Host, "s1", HT)
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let mut viewer = tokio::task::spawn_blocking(move || dial_relay(&rt, Role::Viewer, "s1", VT)).await.unwrap().unwrap();
    let mut host = host.join().unwrap().unwrap();
    host.write_all(b"ping").unwrap();
    let mut buf = [0u8; 4];
    viewer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    viewer.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"ping");
    viewer.write_all(b"pong").unwrap();
    host.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    host.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"pong");
}

#[tokio::test(flavor = "multi_thread")]
async fn ws_and_mixed_splice() {
    let addr = start(quick()).await;
    // WS host, TCP viewer: transports may differ.
    let ws = format!("ws://{addr}/v1/relay");
    let host = std::thread::spawn(move || dial_relay(&ws, Role::Host, "s1", HT));
    tokio::time::sleep(Duration::from_millis(150)).await;
    let rt = format!("tcp://{addr}");
    let mut viewer = tokio::task::spawn_blocking(move || dial_relay(&rt, Role::Viewer, "s1", VT)).await.unwrap().unwrap();
    let mut host = host.join().unwrap().unwrap();
    let big = vec![7u8; 100_000];
    host.write_all(&big).unwrap();
    let mut got = vec![0u8; big.len()];
    viewer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    viewer.read_exact(&mut got).unwrap();
    assert_eq!(got, big);
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_token_and_role_mixup_rejected() {
    let addr = start(quick()).await;
    for (role, session, tok) in [
        (Role::Host, "s1", "wrong-token-xx"),
        (Role::Viewer, "s1", HT), // host token is not a viewer token
        (Role::Host, "nope", HT), // unknown session
        (Role::Host, "s1", "short"),
        (Role::Host, "s1", "host-token-s2"), // another session's token
        (Role::Host, "bad id\n", HT),
    ] {
        let mut s = join(addr, role, session, tok).await;
        let m = recv(&mut s).await;
        assert!(is_err(&m, ERR_AUTH), "{role:?} {session}: {m:?}");
        if let Some(ServerMsg::Error { message }) = m {
            assert!(!message.contains(tok), "error echoes the token");
        }
        assert!(closed(&mut s).await);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_and_oversize_frames_closed() {
    let addr = start(quick()).await;
    // Garbage after the prefix.
    let mut s = TcpStream::connect(addr).await.unwrap();
    send_frame(&mut s, b"FDRL/1\xff\xff\xff\xff\xff").await;
    assert!(closed(&mut s).await);
    // Wrong prefix.
    let mut s = TcpStream::connect(addr).await.unwrap();
    send_frame(&mut s, b"HELLO").await;
    assert!(closed(&mut s).await);
    // Oversize length: closed without reading the body.
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&(10_000_000u32).to_be_bytes()).await.unwrap();
    assert!(closed(&mut s).await);
    // Just over max_ctrl.
    let mut s = TcpStream::connect(addr).await.unwrap();
    send_frame(&mut s, &vec![b'A'; Limits::default().max_ctrl + 1]).await;
    assert!(closed(&mut s).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn ws_oversize_join_closed() {
    let addr = start(quick()).await;
    let url = format!("ws://{addr}/");
    let r = tokio::task::spawn_blocking(move || {
        let (mut ws, _) = tungstenite::connect(url).unwrap();
        ws.send(tungstenite::Message::Binary(vec![0u8; 4096].into())).unwrap();
        // Server drops us: read fails or yields Close.
        matches!(ws.read(), Err(_) | Ok(tungstenite::Message::Close(_)))
    })
    .await
    .unwrap();
    assert!(r);
}

#[tokio::test(flavor = "multi_thread")]
async fn slowloris_handshake_times_out() {
    let addr = start(quick()).await;
    // Connect and send nothing.
    let mut idle = TcpStream::connect(addr).await.unwrap();
    // Send half a length prefix.
    let mut half = TcpStream::connect(addr).await.unwrap();
    half.write_all(&[0, 0]).await.unwrap();
    // Start an HTTP upgrade and stall.
    let mut http = TcpStream::connect(addr).await.unwrap();
    http.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n").await.unwrap();
    for s in [&mut idle, &mut half, &mut http] {
        assert!(closed(s).await, "stalled handshake not closed");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicate_host_newest_wins() {
    let addr = start(quick()).await;
    let mut h1 = join(addr, Role::Host, "s1", HT).await;
    assert!(matches!(recv(&mut h1).await, Some(ServerMsg::WaitPeer)));
    let mut h2 = join(addr, Role::Host, "s1", HT).await;
    assert!(matches!(recv(&mut h2).await, Some(ServerMsg::WaitPeer)));
    // The older host is told and closed: only one host per session.
    let m = recv_non_wait(&mut h1).await;
    assert!(is_err(&m, ERR_REPLACED), "{m:?}");
    assert!(closed(&mut h1).await);
    // The viewer pairs with the newer host.
    let mut v = join(addr, Role::Viewer, "s1", VT).await;
    assert!(matches!(recv(&mut v).await, Some(ServerMsg::Ready)));
    let m = recv_non_wait(&mut h2).await;
    assert!(matches!(m, Some(ServerMsg::Ready)), "{m:?}");
    v.write_all(b"hi").await.unwrap();
    let mut b = [0u8; 2];
    tokio::time::timeout(Duration::from_secs(2), h2.read_exact(&mut b)).await.unwrap().unwrap();
    assert_eq!(&b, b"hi");
}

#[tokio::test(flavor = "multi_thread")]
async fn new_pair_closes_old_pair() {
    let addr = start(quick()).await;
    async fn pair_up(addr: SocketAddr) -> (TcpStream, TcpStream) {
        let mut h = join(addr, Role::Host, "s1", HT).await;
        assert!(matches!(recv(&mut h).await, Some(ServerMsg::WaitPeer)));
        let mut v = join(addr, Role::Viewer, "s1", VT).await;
        assert!(matches!(recv(&mut v).await, Some(ServerMsg::Ready)));
        (h, v)
    }
    let (mut h1, mut v1) = pair_up(addr).await;
    let (_h2, _v2) = pair_up(addr).await;
    assert!(closed(&mut v1).await, "old viewer kept");
    assert!(closed(&mut h1).await, "old host kept");
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_are_isolated() {
    let addr = start(quick()).await;
    let mut h = join(addr, Role::Host, "s1", HT).await;
    assert!(matches!(recv(&mut h).await, Some(ServerMsg::WaitPeer)));
    let mut v2 = join(addr, Role::Viewer, "s2", "view-token-s2").await;
    assert!(matches!(recv(&mut v2).await, Some(ServerMsg::WaitPeer)), "s2 viewer must not pair with s1 host");
}

#[tokio::test(flavor = "multi_thread")]
async fn waiting_keepalive_and_expiry() {
    let addr = start(Limits { max_wait: Duration::from_millis(600), ..quick() }).await;
    let mut h = join(addr, Role::Host, "s1", HT).await;
    let mut waits = 0;
    let last = loop {
        match recv(&mut h).await {
            Some(ServerMsg::WaitPeer) => waits += 1,
            m => break m,
        }
    };
    assert!(waits >= 3, "keepalives: {waits}");
    assert!(is_err(&last, ERR_EXPIRED), "{last:?}");
    assert!(closed(&mut h).await);
    // The slot is free again: a new host can register.
    let mut h = join(addr, Role::Host, "s1", HT).await;
    assert!(matches!(recv(&mut h).await, Some(ServerMsg::WaitPeer)));
}

#[tokio::test(flavor = "multi_thread")]
async fn data_before_ready_closes_waiter() {
    let addr = start(quick()).await;
    let mut h = join(addr, Role::Host, "s1", HT).await;
    assert!(matches!(recv(&mut h).await, Some(ServerMsg::WaitPeer)));
    h.write_all(b"early").await.unwrap();
    assert!(closed(&mut h).await);
    // And the slot was released.
    let mut v = join(addr, Role::Viewer, "s1", VT).await;
    assert!(matches!(recv(&mut v).await, Some(ServerMsg::WaitPeer)));
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_session_closed() {
    let addr = start(Limits { idle_timeout: Duration::from_millis(400), ..quick() }).await;
    let mut h = join(addr, Role::Host, "s1", HT).await;
    assert!(matches!(recv(&mut h).await, Some(ServerMsg::WaitPeer)));
    let mut v = join(addr, Role::Viewer, "s1", VT).await;
    assert!(matches!(recv(&mut v).await, Some(ServerMsg::Ready)));
    let t = Instant::now();
    assert!(closed(&mut v).await);
    assert!(t.elapsed() >= Duration::from_millis(300), "closed too early");
}

#[tokio::test(flavor = "multi_thread")]
async fn max_session_lifetime() {
    let addr = start(Limits { max_session: Duration::from_millis(400), ..quick() }).await;
    let mut h = join(addr, Role::Host, "s1", HT).await;
    assert!(matches!(recv(&mut h).await, Some(ServerMsg::WaitPeer)));
    let mut v = join(addr, Role::Viewer, "s1", VT).await;
    assert!(matches!(recv(&mut v).await, Some(ServerMsg::Ready)));
    let _ = recv_non_wait(&mut h).await; // host's Ready
    // Keep traffic flowing so only the lifetime cap can end it.
    let t = Instant::now();
    let mut buf = [0u8; 16];
    loop {
        if v.write_all(b"x").await.is_err() {
            break;
        }
        match tokio::time::timeout(Duration::from_millis(50), h.read(&mut buf)).await {
            Ok(Ok(0)) | Ok(Err(_)) => break,
            _ => {}
        }
        assert!(t.elapsed() < Duration::from_secs(3), "lifetime not enforced");
    }
    assert!(t.elapsed() >= Duration::from_millis(300));
}

#[tokio::test(flavor = "multi_thread")]
async fn per_ip_and_global_caps() {
    let addr = start(Limits { max_conns_per_ip: 2, exempt_loopback: false, ..quick() }).await;
    let mut a = join(addr, Role::Host, "s1", HT).await;
    let mut b = join(addr, Role::Host, "s2", "host-token-s2").await;
    assert!(recv(&mut a).await.is_some() && recv(&mut b).await.is_some());
    let mut c = TcpStream::connect(addr).await.unwrap();
    assert!(closed(&mut c).await, "third connection from one IP must be dropped");
    drop(a);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut d = join(addr, Role::Host, "s1", HT).await;
    assert!(matches!(recv(&mut d).await, Some(ServerMsg::WaitPeer)), "slot freed after close");

    let addr = start(Limits { max_conns: 1, ..quick() }).await;
    let mut a = join(addr, Role::Host, "s1", HT).await;
    assert!(recv(&mut a).await.is_some());
    let mut c = TcpStream::connect(addr).await.unwrap();
    assert!(closed(&mut c).await, "global cap");
}

#[test]
fn defaults_are_light() {
    let l = Limits::default();
    assert!(l.max_ctrl <= 4096 && l.max_ws_message <= 1 << 20 && l.max_conns <= 1024);
    assert!(l.handshake_timeout <= Duration::from_secs(30));
}

#[tokio::test(flavor = "multi_thread")]
async fn ws_both_sides_bulk_full_duplex() {
    let addr = start(quick()).await;
    let ws = format!("ws://{addr}/v1/relay");
    let ws2 = ws.clone();
    let host = std::thread::spawn(move || dial_relay(&ws, Role::Host, "s1", HT));
    tokio::time::sleep(Duration::from_millis(150)).await;
    let viewer = tokio::task::spawn_blocking(move || dial_relay(&ws2, Role::Viewer, "s1", VT)).await.unwrap().unwrap();
    let host = host.join().unwrap().unwrap();
    const N: usize = 2 << 20;
    let pattern = |seed: u8| (0..N).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect::<Vec<u8>>();
    let run = |mut s: std::net::TcpStream, send: Vec<u8>, want: Vec<u8>| {
        std::thread::spawn(move || {
            let mut w = s.try_clone().unwrap();
            let t = std::thread::spawn(move || w.write_all(&send).unwrap());
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut got = vec![0u8; want.len()];
            s.read_exact(&mut got).unwrap();
            t.join().unwrap();
            got == want
        })
    };
    let a = run(host, pattern(1), pattern(2));
    let b = run(viewer, pattern(2), pattern(1));
    assert!(a.join().unwrap() && b.join().unwrap(), "data corrupted or stalled");
}

#[tokio::test(flavor = "multi_thread")]
async fn spliced_pair_counts_both_connections() {
    // Review finding: the joiner's slot was released at handoff, so caps
    // counted an active pair as one connection.
    let addr = start(Limits { max_conns: 2, ..quick() }).await;
    let mut h = join(addr, Role::Host, "s1", HT).await;
    assert!(matches!(recv(&mut h).await, Some(ServerMsg::WaitPeer)));
    let mut v = join(addr, Role::Viewer, "s1", VT).await;
    assert!(matches!(recv(&mut v).await, Some(ServerMsg::Ready)));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut third = TcpStream::connect(addr).await.unwrap();
    assert!(closed(&mut third).await, "third connection admitted while a pair holds both slots");
    // After the pair ends, slots are free again.
    drop(h);
    drop(v);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut h = join(addr, Role::Host, "s1", HT).await;
    assert!(matches!(recv(&mut h).await, Some(ServerMsg::WaitPeer)));
}

// ------------------------------------------------------------ fuzz / property

use std::sync::atomic::AtomicUsize;

/// Panics in spawned server tasks are swallowed by tokio; count them instead.
fn panic_counter() -> &'static AtomicUsize {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().name().is_some_and(|n| n.starts_with("tokio")) {
                COUNT.fetch_add(1, Ordering::SeqCst);
            }
            prev(info);
        }));
    });
    &COUNT
}

fn fuzz_cases(default: u32) -> u32 {
    std::env::var("FD_PROP_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// Random bytes, random control frames (valid prefix, garbage body, odd
/// lengths) and random WebSocket messages against a live relay: no task may
/// panic, every connection ends within the handshake timeout, and the relay
/// still pairs a real host and viewer afterwards.
#[test]
fn fuzz_live_relay_inputs() {
    use proptest::prelude::*;
    use proptest::test_runner::{Config, TestRunner};
    let panics = panic_counter();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let addr = rt.block_on(start(Limits { handshake_timeout: Duration::from_millis(200), ..quick() }));
    let before = panics.load(Ordering::SeqCst);

    #[derive(Debug, Clone)]
    enum Input {
        Raw(Vec<u8>),
        Frame { len: u32, body: Vec<u8> },
        Ws(Vec<Vec<u8>>),
    }
    let strat = prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..300).prop_map(Input::Raw),
        (prop_oneof![Just(0u32), 0u32..2048, Just(u32::MAX)], proptest::collection::vec(any::<u8>(), 0..300)).prop_map(|(len, mut body)| {
            if body.len() > 6 && len % 2 == 0 {
                body[..6].copy_from_slice(fd_relay_proto::CTRL_PREFIX);
            }
            Input::Frame { len, body }
        }),
        proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..200), 0..3).prop_map(Input::Ws),
    ];
    let mut runner = TestRunner::new(Config { cases: fuzz_cases(150), failure_persistence: None, ..Config::default() });
    runner
        .run(&strat, |input| {
            match input {
                Input::Raw(b) => rt.block_on(async {
                    let mut s = TcpStream::connect(addr).await.unwrap();
                    let _ = s.write_all(&b).await;
                    prop_assert!(closed(&mut s).await);
                    Ok(())
                })?,
                Input::Frame { len, body } => rt.block_on(async {
                    let mut s = TcpStream::connect(addr).await.unwrap();
                    let _ = s.write_all(&len.to_be_bytes()).await;
                    let _ = s.write_all(&body).await;
                    prop_assert!(closed(&mut s).await);
                    Ok(())
                })?,
                Input::Ws(msgs) => {
                    let url = format!("ws://{addr}/");
                    std::thread::spawn(move || {
                        if let Ok((mut ws, _)) = tungstenite::connect(url) {
                            for m in msgs {
                                if ws.send(tungstenite::Message::Binary(m.into())).is_err() {
                                    break;
                                }
                            }
                            if let tungstenite::stream::MaybeTlsStream::Plain(t) = ws.get_mut() {
                                let _ = t.set_read_timeout(Some(Duration::from_secs(3)));
                            }
                            while ws.read().is_ok() {}
                        }
                    })
                    .join()
                    .unwrap();
                }
            }
            Ok(())
        })
        .unwrap();

    assert_eq!(panics.load(Ordering::SeqCst), before, "a relay task panicked");
    // Still healthy.
    rt.block_on(async {
        let mut h = join(addr, Role::Host, "s1", HT).await;
        assert!(matches!(recv(&mut h).await, Some(ServerMsg::WaitPeer)));
        let mut v = join(addr, Role::Viewer, "s1", VT).await;
        assert!(matches!(recv(&mut v).await, Some(ServerMsg::Ready)));
    });
}
