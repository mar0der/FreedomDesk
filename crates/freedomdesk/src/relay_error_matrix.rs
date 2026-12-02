//! User-facing relay connect errors, against a real local fd-relay.
//! Each case asserts the exact message the GUI/CLI shows and that it never
//! contains the token.

use crate::relay::{dial_with, RelayConnect};
use crate::viewer::{self, format_connect_error, ConnectOpts, ConnectUi, TrustPrompt};
use fd_relay::{DialOptions, PairingTable};
use fd_relay_proto::Role;
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::{Duration, Instant};

const HOST_TOKEN: &str = "matrix-host-token";
const VIEW_TOKEN: &str = "matrix-view-token";
const WRONG_TOKEN: &str = "matrix-wrong-token";

/// Local relay on a background runtime; lives for the test process.
fn relay() -> SocketAddr {
    let pairing = Arc::new(PairingTable::new());
    pairing.insert("matrix", HOST_TOKEN, VIEW_TOKEN).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    l.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            let _ = fd_relay::server::RelayServer::new(addr, pairing).serve(l).await;
        });
    });
    addr
}

struct NoUi;
impl ConnectUi for NoUi {
    fn status(&mut self, _: &str) {}
    fn trust(&mut self, _: &TrustPrompt) -> bool {
        false
    }
}

/// The full viewer path (`viewer::connect`), as the GUI uses it.
fn viewer_connect(url: &str, token: &str) -> String {
    let dir = tempfile_dir();
    let host = format!("relay://matrix@{url}");
    let opts = ConnectOpts {
        host: host.clone(),
        expect_fingerprint: None,
        name: None,
        clipboard: false,
        relay: Some(RelayConnect { url: url.to_string(), session_id: "matrix".into(), token: token.to_string() }),
    };
    let err = match viewer::connect(&dir, &opts, &mut NoUi) {
        Ok(_) => panic!("connect unexpectedly succeeded"),
        Err(e) => e,
    };
    let _ = std::fs::remove_dir_all(&dir);
    checked(&err, token)
}

fn dial(url: &str, token: &str, o: DialOptions) -> String {
    let rc = RelayConnect { url: url.to_string(), session_id: "matrix".into(), token: token.to_string() };
    match dial_with(Role::Viewer, &rc, &o) {
        Ok(_) => panic!("dial unexpectedly succeeded"),
        Err(e) => checked(&e, token),
    }
}

/// User message, after checking no form of the error leaks the token.
fn checked(err: &anyhow::Error, token: &str) -> String {
    let msg = format_connect_error(err);
    for text in [msg.clone(), format!("{err:#}"), format!("{err:?}")] {
        assert!(!text.contains(token), "token leaked in: {text}");
    }
    msg
}

fn tempfile_dir() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let d = std::env::temp_dir().join(format!("fd-matrix-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn wrong_token() {
    let addr = relay();
    for url in [format!("tcp://{addr}"), format!("ws://{addr}/v1/relay")] {
        assert_eq!(
            viewer_connect(&url, WRONG_TOKEN),
            "Relay authentication failed: check the session name and the viewer token."
        );
    }
}

#[test]
fn relay_unreachable() {
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    }; // closed again: connection refused
    for url in [format!("tcp://127.0.0.1:{port}"), format!("wss://127.0.0.1:{port}/v1/relay")] {
        let m = viewer_connect(&url, VIEW_TOKEN);
        assert!(m.starts_with("Could not reach the relay (127.0.0.1:"), "{m}");
        assert!(m.contains("refused") || m.contains("Refused"), "{m}");
        assert!(m.ends_with("allows outbound HTTPS."), "{m}");
    }
    let m = viewer_connect("wss://no-such-relay.invalid/v1/relay", VIEW_TOKEN);
    assert_eq!(
        m,
        "Could not reach the relay (could not resolve no-such-relay.invalid). Check the relay address, and that this network allows outbound HTTPS."
    );
}

#[test]
fn wrong_path_on_a_web_server() {
    // Something answers HTTP, but it is not the relay endpoint.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut s, _)) = l.accept() {
            let mut b = [0u8; 2048];
            let _ = s.read(&mut b);
            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        }
    });
    let m = viewer_connect(&format!("ws://{addr}/wrong"), VIEW_TOKEN);
    assert_eq!(
        m,
        "Could not reach the relay (relay URL answered HTTP 404 Not Found (wrong path?)). Check the relay address, and that this network allows outbound HTTPS."
    );
}

#[test]
fn host_offline() {
    let addr = relay();
    let o = DialOptions { peer_wait: Some(Duration::from_millis(800)), ..DialOptions::default() };
    for url in [format!("tcp://{addr}"), format!("ws://{addr}/v1/relay")] {
        let t = Instant::now();
        let m = dial(&url, VIEW_TOKEN, o);
        assert_eq!(
            m,
            "The host is not connected to the relay right now (switched off, asleep, offline, or FreedomDesk is not running there)."
        );
        assert!(t.elapsed() < Duration::from_secs(5), "took {:?}", t.elapsed());
    }
}

#[test]
fn relay_timeout() {
    // Accepts TCP (kernel backlog) but never says anything.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let o = DialOptions { io_timeout: Duration::from_millis(500), ..DialOptions::default() };
    let m = dial(&format!("tcp://{addr}"), VIEW_TOKEN, o);
    assert_eq!(
        m,
        "The relay did not answer in time (waiting for the relay to answer). It may be down, or this network blocks it."
    );
    let m = dial(&format!("ws://{addr}/v1/relay"), VIEW_TOKEN, o);
    assert_eq!(m, "The relay did not answer in time (WebSocket upgrade). It may be down, or this network blocks it.");
    let m = dial(&format!("wss://127.0.0.1:{}/v1/relay", addr.port()), VIEW_TOKEN, o);
    assert_eq!(m, "The relay did not answer in time (TLS handshake). It may be down, or this network blocks it.");
    drop(l);
}

/// A WSS endpoint with a self-signed certificate, like an untrusted relay or
/// a TLS-inspecting proxy.
fn self_signed_wss() -> SocketAddr {
    use openssl::asn1::Asn1Time;
    use openssl::ec::{EcGroup, EcKey};
    use openssl::hash::MessageDigest;
    use openssl::nid::Nid;
    use openssl::pkey::PKey;
    use openssl::ssl::{SslAcceptor, SslMethod};
    use openssl::x509::{X509NameBuilder, X509};
    let key = PKey::from_ec_key(EcKey::generate(&EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap()).unwrap()).unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_text("CN", "127.0.0.1").unwrap();
    let name = name.build();
    let mut b = X509::builder().unwrap();
    b.set_version(2).unwrap();
    b.set_subject_name(&name).unwrap();
    b.set_issuer_name(&name).unwrap();
    b.set_pubkey(&key).unwrap();
    b.set_not_before(&Asn1Time::days_from_now(0).unwrap()).unwrap();
    b.set_not_after(&Asn1Time::days_from_now(1).unwrap()).unwrap();
    b.sign(&key, MessageDigest::sha256()).unwrap();
    let cert = b.build();
    let mut acc = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls()).unwrap();
    acc.set_private_key(&key).unwrap();
    acc.set_certificate(&cert).unwrap();
    let acc = acc.build();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let _ = acc.accept(s); // the client aborts on the certificate
        }
    });
    addr
}

#[test]
fn tls_untrusted_certificate() {
    let addr = self_signed_wss();
    let m = viewer_connect(&format!("wss://127.0.0.1:{}/v1/relay", addr.port()), VIEW_TOKEN);
    assert_eq!(
        m,
        "Secure connection to the relay failed: the relay's certificate is not trusted (self-signed, expired, wrong name, or intercepted). On a company network, HTTPS inspection can cause this."
    );
}

#[test]
fn missing_saved_token() {
    let dir = tempfile_dir();
    let opts = ConnectOpts {
        host: "relay://matrix@wss://relay.example/v1/relay".into(),
        expect_fingerprint: None,
        name: None,
        clipboard: false,
        relay: crate::relay::parse_relay_address("relay://matrix@wss://relay.example/v1/relay").map(|(_, r)| r),
    };
    let err = viewer::connect(&dir, &opts, &mut NoUi).err().expect("must fail");
    assert_eq!(format_connect_error(&err), "No relay token saved for this machine: Edit it and paste the viewer token.");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sanity: the happy path through the same relay still works.
#[test]
fn host_and_viewer_pair() {
    let addr = relay();
    let url = format!("ws://{addr}/v1/relay");
    let rc = |t: &str| RelayConnect { url: url.clone(), session_id: "matrix".into(), token: t.into() };
    let host = std::thread::spawn({
        let rc = rc(HOST_TOKEN);
        move || dial_with(Role::Host, &rc, &DialOptions::default())
    });
    std::thread::sleep(Duration::from_millis(200));
    let v = dial_with(Role::Viewer, &rc(VIEW_TOKEN), &DialOptions { peer_wait: Some(Duration::from_secs(5)), ..DialOptions::default() });
    assert!(v.is_ok(), "{:?}", v.err());
    assert!(host.join().unwrap().is_ok());
}
