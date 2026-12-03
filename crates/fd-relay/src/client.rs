//! Outbound relay dial: returns a `TcpStream` suitable for Noise (local loopback bridge).

use anyhow::{bail, Context, Result};
use fd_relay_proto::{encode_ctrl, ClientMsg, Role, ServerMsg, CTRL_PREFIX};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};
use url::Url;
use zeroize::Zeroizing;

/// Why a relay dial failed, for user-facing messages. Never carries tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayError {
    /// TCP connect / DNS failed, or the URL did not lead to a relay.
    Unreachable(String),
    /// No answer in time; the phase that stalled.
    Timeout(&'static str),
    /// TLS failed (e.g. certificate not trusted).
    Tls(String),
    /// Session id or token rejected.
    Auth,
    /// Authenticated, but the other side did not show up in time.
    PeerOffline,
    /// The relay recycled our waiting registration.
    Expired,
    /// A newer connection for the same session replaced ours.
    Replaced,
    /// Anything else the relay said or did.
    Protocol(String),
}

impl std::fmt::Display for RelayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RelayError::Unreachable(d) => write!(f, "relay unreachable: {d}"),
            RelayError::Timeout(p) => write!(f, "relay timed out ({p})"),
            RelayError::Tls(d) => write!(f, "relay TLS failed: {d}"),
            RelayError::Auth => write!(f, "relay rejected the session id or token"),
            RelayError::PeerOffline => write!(f, "the other side is not connected to the relay"),
            RelayError::Expired => write!(f, "relay ended the wait; reconnect"),
            RelayError::Replaced => write!(f, "replaced by a newer connection for this session"),
            RelayError::Protocol(d) => write!(f, "relay: {d}"),
        }
    }
}

impl std::error::Error for RelayError {}

/// Timeouts for [`dial_relay_opts`].
#[derive(Clone, Copy, Debug)]
pub struct DialOptions {
    /// TCP connect (per resolved address).
    pub connect_timeout: Duration,
    /// TLS, WebSocket upgrade and the relay's first reply.
    pub io_timeout: Duration,
    /// Give up when the other side has not joined within this long
    /// (viewers); None waits as long as the relay allows (hosts).
    pub peer_wait: Option<Duration>,
    /// While waiting, treat this much relay silence as a dead link — but only
    /// once the relay has shown it sends keepalives (a second WaitPeer).
    /// Relays from before keepalives (e.g. bbe4338) stay silent while a peer
    /// waits; for them only TCP keepalive (and the relay closing) ends a wait,
    /// so a waiting host does not churn re-registrations.
    pub wait_silence: Duration,
}

impl Default for DialOptions {
    fn default() -> Self {
        Self { connect_timeout: Duration::from_secs(10), io_timeout: Duration::from_secs(15), peer_wait: None, wait_silence: WAIT_SILENCE }
    }
}

/// While waiting for the peer, how long without any relay message (current
/// relays send a keepalive every 25 s) before the link is treated as dead.
pub const WAIT_SILENCE: Duration = Duration::from_secs(120);

/// TCP keepalive on relay sockets: notices a dead network path with any relay
/// version (no protocol involvement). First probe after 60 s idle, then every
/// 15 s; the OS gives up after its retry count (~2-3 min).
fn enable_tcp_keepalive(s: &TcpStream) {
    let ka = socket2::TcpKeepalive::new().with_time(Duration::from_secs(60)).with_interval(Duration::from_secs(15));
    if let Err(e) = socket2::SockRef::from(s).set_tcp_keepalive(&ka) {
        log::debug!("relay: TCP keepalive not set: {e}");
    }
}

/// Connect to `relay_url` (`ws://`, `wss://`, or bare `tcp://host:port` for tests).
/// After pairing, spawns a bridge thread and returns the local end of a TcpStream pair.
pub fn dial_relay(relay_url: &str, role: Role, session_id: &str, token: &str) -> Result<TcpStream> {
    dial_relay_opts(relay_url, role, session_id, token, &DialOptions::default())
}

/// [`dial_relay`] with explicit timeouts. Errors carry a [`RelayError`].
pub fn dial_relay_opts(relay_url: &str, role: Role, session_id: &str, token: &str, o: &DialOptions) -> Result<TcpStream> {
    let url = normalize_url(relay_url)?;
    if url.scheme() == "tcp" || url.scheme() == "fdrelay" {
        tcp_dial(&url, role, session_id, token, o)
    } else {
        ws_dial(&url, role, session_id, token, o)
    }
}

/// Resolve and connect with a timeout, mapping failures to [`RelayError`].
fn connect_tcp(host: &str, port: u16, o: &DialOptions) -> Result<TcpStream> {
    use std::net::ToSocketAddrs;
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|_| RelayError::Unreachable(format!("could not resolve {host}")))?
        .collect();
    let mut last = RelayError::Unreachable(format!("{host} has no address"));
    for a in addrs {
        match TcpStream::connect_timeout(&a, o.connect_timeout) {
            Ok(s) => {
                s.set_nodelay(true)?;
                enable_tcp_keepalive(&s);
                s.set_read_timeout(Some(o.io_timeout))?;
                s.set_write_timeout(Some(Duration::from_secs(30)))?;
                return Ok(s);
            }
            Err(e) if io_would_block(&e) => last = RelayError::Timeout("connecting"),
            Err(e) => last = RelayError::Unreachable(format!("{host}:{port}: {}", e.kind())),
        }
    }
    Err(last.into())
}

/// Map a relay `Error` message to [`RelayError`].
fn server_error(message: &str) -> anyhow::Error {
    match message {
        "invalid session or token" => RelayError::Auth,
        m if m.starts_with("waited too long") => RelayError::Expired,
        m if m.starts_with("replaced by a newer") => RelayError::Replaced,
        m => RelayError::Protocol(m.chars().filter(|c| !c.is_control()).take(160).collect()),
    }
    .into()
}

/// Tracks the join phase: first reply (io timeout), then peer wait.
struct JoinClock {
    start: std::time::Instant,
    replied: bool,
    peer_wait: Option<Duration>,
    wait_silence: Duration,
    /// WaitPeer messages seen; a second one means the relay sends keepalives.
    waits: u32,
}

impl JoinClock {
    fn new(o: &DialOptions) -> Self {
        Self { start: std::time::Instant::now(), replied: false, peer_wait: o.peer_wait, wait_silence: o.wait_silence, waits: 0 }
    }
    fn saw_wait(&mut self) {
        self.waits = self.waits.saturating_add(1);
    }
    fn relay_keepalives(&self) -> bool {
        self.waits >= 2
    }
    /// Read timeout to use once the relay has replied (None = block; the
    /// relay is pre-keepalive and only TCP keepalive / a close ends the wait).
    fn wait_timeout(&self) -> Option<Duration> {
        match self.peer_wait {
            Some(w) => Some(w.saturating_sub(self.start.elapsed()).clamp(Duration::from_millis(50), self.wait_silence)),
            None if self.relay_keepalives() => Some(self.wait_silence),
            None => None,
        }
    }
    fn waited_out(&self) -> bool {
        self.peer_wait.is_some_and(|w| self.start.elapsed() >= w)
    }
    /// A read timed out: decide what that means.
    fn on_timeout(&self) -> RelayError {
        if !self.replied {
            RelayError::Timeout("waiting for the relay to answer")
        } else if self.peer_wait.is_some() {
            RelayError::PeerOffline
        } else {
            RelayError::Timeout("relay went silent")
        }
    }
}

fn normalize_url(s: &str) -> Result<Url> {
    if let Ok(u) = Url::parse(s) {
        return Ok(u);
    }
    // host:port shorthand
    Url::parse(&format!("tcp://{s}")).context("relay URL")
}

fn join_msg(role: Role, session_id: &str, token: &str) -> Result<Zeroizing<Vec<u8>>> {
    let join = ClientMsg::Join { role, session_id: session_id.to_string(), token: Zeroizing::new(token.to_string()) };
    Ok(Zeroizing::new(encode_ctrl(&join)?))
}

// ------------------------------------------------------------ raw TCP

fn tcp_dial(url: &Url, role: Role, session_id: &str, token: &str, o: &DialOptions) -> Result<TcpStream> {
    let host = url.host_str().context("relay host")?;
    let port = url.port().unwrap_or(47880);
    let mut stream = connect_tcp(host, port, o)?;
    write_ctrl(&mut stream, &join_msg(role, session_id, token)?)?;
    let mut clock = JoinClock::new(o);
    loop {
        let msg = match read_ctrl(&mut stream) {
            Ok(m) => m,
            Err(e) => {
                let timed_out = e.downcast_ref::<std::io::Error>().is_some_and(io_would_block);
                if timed_out {
                    return Err(clock.on_timeout().into());
                }
                if e.downcast_ref::<std::io::Error>().is_some_and(|io| io.kind() == std::io::ErrorKind::UnexpectedEof) {
                    return Err(RelayError::Protocol("relay closed the connection".into()).into());
                }
                return Err(e);
            }
        };
        clock.replied = true;
        match msg {
            ServerMsg::WaitPeer => {
                clock.saw_wait();
                if clock.waited_out() {
                    return Err(RelayError::PeerOffline.into());
                }
                stream.set_read_timeout(clock.wait_timeout())?;
            }
            ServerMsg::Ready => break,
            ServerMsg::Error { message } => return Err(server_error(&message)),
        }
    }
    bridge_local_tcp(stream)
}

/// Length-prefixed control frame on raw TCP after connection.
fn write_ctrl(stream: &mut impl Write, payload: &[u8]) -> Result<()> {
    let len = u32::try_from(payload.len()).context("ctrl too large")?;
    stream.write_all(&len.to_be_bytes())?;
    stream.write_all(payload)?;
    stream.flush()?;
    Ok(())
}

fn read_ctrl(stream: &mut impl Read) -> Result<ServerMsg> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > 4096 {
        bail!("relay control frame too large");
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    fd_relay_proto::decode_ctrl_server(&buf).map_err(|e| anyhow::anyhow!("relay ctrl: {e}"))
}

/// Bridge opaque bytes between `stream` and a loopback TcpStream (Noise uses the client end).
fn bridge_local_tcp(relay: TcpStream) -> Result<TcpStream> {
    let (client, server) = loopback_pair()?;
    thread::spawn(move || copy_bidirectional_tcp(relay, server));
    Ok(client)
}

/// A connected loopback socket pair. Another local process could race to
/// connect to the ephemeral port first, so accept until the peer is ours.
fn loopback_pair() -> Result<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind("127.0.0.1:0").context("loopback listener")?;
    let addr = listener.local_addr()?;
    let client = TcpStream::connect(addr)?;
    let me = client.local_addr()?;
    listener.set_nonblocking(false)?;
    for _ in 0..8 {
        let (server, from) = listener.accept()?;
        if from == me {
            client.set_nodelay(true)?;
            server.set_nodelay(true)?;
            return Ok((client, server));
        }
        log::warn!("relay bridge: dropped a foreign loopback connection from {from}");
    }
    bail!("relay bridge: could not set up the loopback connection")
}

fn copy_bidirectional_tcp(mut a: TcpStream, mut b: TcpStream) {
    let _ = a.set_read_timeout(None);
    let _ = b.set_read_timeout(None);
    let (Ok(mut b_in), Ok(mut a_out)) = (b.try_clone(), a.try_clone()) else {
        log::warn!("relay tcp clone failed");
        return;
    };
    let t = thread::spawn(move || {
        let _ = std::io::copy(&mut b_in, &mut a_out);
        let _ = a_out.shutdown(std::net::Shutdown::Write);
    });
    let _ = std::io::copy(&mut a, &mut b);
    let _ = b.shutdown(std::net::Shutdown::Write);
    let _ = t.join();
}

// ------------------------------------------------------------ WebSocket

/// Access to the socket under a (possibly TLS) WebSocket, for polling.
pub trait RawTcp {
    fn raw_tcp(&self) -> &TcpStream;
}

impl RawTcp for TcpStream {
    fn raw_tcp(&self) -> &TcpStream {
        self
    }
}

impl RawTcp for StreamOwned<ClientConnection, TcpStream> {
    fn raw_tcp(&self) -> &TcpStream {
        &self.sock
    }
}

/// rustls client config: ring crypto, safe protocol versions, the OS trust
/// store (rustls-platform-verifier: Windows CryptoAPI, macOS Security
/// framework, Linux system roots — so enterprise/inspection CAs installed in
/// the OS are trusted, like a browser), HTTP/1.1 ALPN. Built once.
fn tls_config() -> Result<std::sync::Arc<ClientConfig>> {
    use rustls_platform_verifier::BuilderVerifierExt;
    use std::sync::{Arc, OnceLock};
    static CFG: OnceLock<std::result::Result<Arc<ClientConfig>, String>> = OnceLock::new();
    CFG.get_or_init(|| {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_platform_verifier()
            .map_err(|e| e.to_string())?
            .with_no_client_auth();
        // Force HTTP/1.1: behind an HTTP/2 nginx an h2 ALPN would leave the
        // WebSocket upgrade hanging (nginx never sees the GET).
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(cfg))
    })
    .clone()
    .map_err(|e| RelayError::Tls(format!("TLS setup: {e}")).into())
}

/// Connect TLS over `tcp` and finish the handshake now, so certificate
/// problems surface as [`RelayError::Tls`] rather than a WebSocket error.
fn tls_connect(host: &str, tcp: TcpStream) -> Result<StreamOwned<ClientConnection, TcpStream>> {
    let name = ServerName::try_from(host.to_string()).map_err(|_| RelayError::Unreachable(format!("invalid relay host name {host}")))?;
    let conn = ClientConnection::new(tls_config()?, name).map_err(|e| RelayError::Tls(e.to_string()))?;
    let mut tls = StreamOwned::new(conn, tcp);
    while tls.conn.is_handshaking() {
        if let Err(e) = tls.conn.complete_io(&mut tls.sock) {
            return Err(tls_error(e));
        }
    }
    Ok(tls)
}

fn tls_error(e: std::io::Error) -> anyhow::Error {
    if io_would_block(&e) {
        return RelayError::Timeout("TLS handshake").into();
    }
    let detail = match e.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
        Some(rustls::Error::InvalidCertificate(_)) => {
            "the relay's certificate is not trusted (self-signed, expired, wrong name, or intercepted)".to_string()
        }
        Some(rustls::Error::NoApplicationProtocol) => "the relay does not offer HTTP/1.1".to_string(),
        Some(other) => other.to_string(),
        None if e.kind() == std::io::ErrorKind::UnexpectedEof => "connection closed during the TLS handshake".to_string(),
        None => e.to_string(),
    };
    RelayError::Tls(detail.chars().filter(|c| !c.is_control()).take(160).collect()).into()
}

/// Client-side cap: a hostile relay cannot make us buffer huge messages.
fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(Some(1 << 20)).max_frame_size(Some(1 << 20))
}

fn ws_dial(url: &Url, role: Role, session_id: &str, token: &str, o: &DialOptions) -> Result<TcpStream> {
    let host = url.host_str().context("relay host")?;
    let tls = match url.scheme() {
        "wss" => true,
        "ws" => false,
        other => bail!("unsupported relay URL scheme {other:?} (use wss://, ws:// or tcp://)"),
    };
    let port = url.port().unwrap_or(if tls { 443 } else { 80 });
    let tcp = connect_tcp(host, port, o)?;
    let request = url.as_str().into_client_request().context("ws request")?;
    if !tls {
        let (ws, _resp) = tungstenite::client::client_with_config(request, tcp, Some(ws_config())).map_err(ws_upgrade_error)?;
        return ws_join_loop(ws, role, session_id, token, o);
    }
    let stream = tls_connect(host, tcp)?;
    let (ws, _resp) = tungstenite::client::client_with_config(request, stream, Some(ws_config())).map_err(ws_upgrade_error)?;
    ws_join_loop(ws, role, session_id, token, o)
}

fn ws_upgrade_error<S: Read + Write>(e: tungstenite::HandshakeError<tungstenite::ClientHandshake<S>>) -> anyhow::Error {
    let e = match e {
        tungstenite::HandshakeError::Failure(e) => e,
        tungstenite::HandshakeError::Interrupted(_) => return RelayError::Timeout("WebSocket upgrade").into(),
    };
    match e {
        tungstenite::Error::Io(io) if io_would_block(&io) => RelayError::Timeout("WebSocket upgrade"),
        tungstenite::Error::Http(resp) => RelayError::Unreachable(format!("relay URL answered HTTP {} (wrong path?)", resp.status())),
        other => RelayError::Unreachable(format!("WebSocket upgrade failed: {other}")),
    }
    .into()
}

fn ws_join_loop<S: Read + Write + RawTcp + Send + 'static>(
    mut ws: WebSocket<S>,
    role: Role,
    session_id: &str,
    token: &str,
    o: &DialOptions,
) -> Result<TcpStream> {
    ws.send(Message::Binary(join_msg(role, session_id, token)?.to_vec().into()))?;
    let mut clock = JoinClock::new(o);
    loop {
        let msg = match ws.read() {
            Ok(m) => m,
            Err(e) if is_ws_timeout(&e) => return Err(clock.on_timeout().into()),
            Err(e) => return Err(RelayError::Protocol(format!("connection lost: {e}")).into()),
        };
        let data: Vec<u8> = match msg {
            Message::Binary(d) => d.to_vec(),
            Message::Text(t) => t.as_bytes().to_vec(),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
            Message::Close(_) => return Err(RelayError::Protocol("relay closed the connection".into()).into()),
        };
        if data.len() < CTRL_PREFIX.len() {
            continue;
        }
        let reply = fd_relay_proto::decode_ctrl_server(&data).map_err(|e| RelayError::Protocol(format!("bad control message: {e}")))?;
        clock.replied = true;
        match reply {
            ServerMsg::WaitPeer => {
                clock.saw_wait();
                if clock.waited_out() {
                    return Err(RelayError::PeerOffline.into());
                }
                ws.get_ref().raw_tcp().set_read_timeout(clock.wait_timeout())?;
            }
            ServerMsg::Ready => {
                let (client, server) = loopback_pair()?;
                thread::spawn(move || copy_bidirectional_ws(server, ws));
                return Ok(client);
            }
            ServerMsg::Error { message } => return Err(server_error(&message)),
        }
    }
}

fn is_ws_timeout(err: &tungstenite::Error) -> bool {
    match err {
        tungstenite::Error::Io(io) => io_would_block(io),
        _ => false,
    }
}

fn io_would_block(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
    )
}

/// Max bytes received from the relay but not yet written to the local socket.
const MAX_PENDING: usize = 4 * 1024 * 1024;

/// Single-thread poll splice between the loopback socket and the WebSocket.
/// One thread owns the WebSocket, so a blocked read can never starve writes
/// (tungstenite + TLS cannot share a mutex with a blocking read). Outgoing
/// WebSocket data the socket cannot take yet stays queued inside tungstenite;
/// we stop reading the loopback until it drains (backpressure).
fn copy_bidirectional_ws<S: Read + Write + RawTcp>(mut tcp: TcpStream, mut ws: WebSocket<S>) {
    use polling::{Event, Events, Poller};
    if let Err(e) = ws.get_ref().raw_tcp().set_nonblocking(true) {
        log::warn!("relay ws nonblocking: {e}");
        return;
    }
    let _ = tcp.set_nonblocking(true);
    let poller = match Poller::new() {
        Ok(p) => p,
        Err(e) => {
            log::warn!("relay ws poller: {e}");
            return;
        }
    };
    const TCP_KEY: usize = 1;
    const WS_KEY: usize = 2;
    // SAFETY: both sockets outlive their registration (deleted before return).
    if unsafe { poller.add(&tcp, Event::none(TCP_KEY)) }.is_err()
        || unsafe { poller.add(ws.get_ref().raw_tcp(), Event::none(WS_KEY)) }.is_err()
    {
        log::warn!("relay ws poll add failed");
        let _ = poller.delete(&tcp);
        return;
    }
    let mut events = Events::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut pending_off = 0usize;
    let mut ws_backlog = false;
    let mut graceful = false;
    let mut buf = vec![0u8; 32 * 1024];
    log::debug!("relay ws splice started");

    'outer: loop {
        let has_pending = pending_off < pending.len();
        let _ = poller.modify(&tcp, Event::new(TCP_KEY, !ws_backlog, has_pending));
        let _ = poller.modify(ws.get_ref().raw_tcp(), Event::new(WS_KEY, pending.len() < MAX_PENDING, ws_backlog));
        events.clear();
        if let Err(e) = poller.wait(&mut events, Some(Duration::from_secs(1))) {
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            log::warn!("relay ws poll: {e}");
            break;
        }

        // 1. Drain queued WebSocket output.
        if ws_backlog {
            match ws.flush() {
                Ok(()) => ws_backlog = false,
                Err(e) if is_ws_timeout(&e) => {}
                Err(e) => {
                    log::debug!("relay ws flush: {e}");
                    break;
                }
            }
        }

        // 2. Relay -> loopback. TLS may hold decrypted bytes the poller cannot
        //    see, so read until WouldBlock every round.
        while pending.len() < MAX_PENDING {
            match ws.read() {
                Ok(Message::Binary(d)) => pending.extend_from_slice(&d),
                Ok(Message::Text(d)) => pending.extend_from_slice(d.as_bytes()),
                // tungstenite queues the Pong; it goes out with the next flush.
                Ok(Message::Ping(_)) => ws_backlog = true,
                Ok(Message::Pong(_) | Message::Frame(_)) => {}
                Ok(Message::Close(_)) => {
                    log::debug!("relay ws: close from relay");
                    break 'outer;
                }
                Err(e) if is_ws_timeout(&e) => break,
                Err(e) => {
                    log::debug!("relay ws read: {e}");
                    break 'outer;
                }
            }
        }
        while pending_off < pending.len() {
            match tcp.write(&pending[pending_off..]) {
                Ok(0) => {
                    log::debug!("relay ws: loopback write 0");
                    break 'outer;
                }
                Ok(k) => pending_off += k,
                Err(e) if io_would_block(&e) => break,
                Err(e) => {
                    log::debug!("relay ws loopback write: {e}");
                    break 'outer;
                }
            }
        }
        if pending_off >= pending.len() {
            pending.clear();
            pending_off = 0;
        }

        // 3. Loopback -> relay, only while the WebSocket keeps up.
        while !ws_backlog {
            match tcp.read(&mut buf) {
                Ok(0) => {
                    log::debug!("relay ws: loopback closed");
                    graceful = true;
                    break 'outer;
                }
                Ok(n) => {
                    // WouldBlock from write() means the frame is queued, not lost.
                    match ws.write(Message::Binary(buf[..n].to_vec().into())) {
                        Ok(()) => {}
                        Err(tungstenite::Error::Io(e)) if io_would_block(&e) => {}
                        Err(e) => {
                            log::debug!("relay ws write: {e}");
                            break 'outer;
                        }
                    }
                    match ws.flush() {
                        Ok(()) => {}
                        Err(e) if is_ws_timeout(&e) => ws_backlog = true,
                        Err(e) => {
                            log::debug!("relay ws flush: {e}");
                            break 'outer;
                        }
                    }
                }
                Err(e) if io_would_block(&e) => break,
                Err(e) => {
                    log::debug!("relay ws loopback read: {e}");
                    break 'outer;
                }
            }
        }
    }
    if !graceful && pending_off < pending.len() {
        // The relay ended the session: deliver what we already received.
        let _ = tcp.set_nonblocking(false);
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(5)));
        let _ = tcp.write_all(&pending[pending_off..]);
    }
    let _ = tcp.shutdown(std::net::Shutdown::Both);
    if graceful {
        // Local side finished: send a Close and drain until the relay answers.
        // Dropping a socket with unread input sends a RST, and the relay would
        // then discard our last bytes still in its receive buffer.
        let _ = poller.modify(&tcp, Event::none(TCP_KEY));
        let _ = ws.close(None);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let flushed = match ws.flush() {
                Ok(()) => true,
                Err(e) if is_ws_timeout(&e) => false,
                Err(_) => break,
            };
            match ws.read() {
                Ok(_) => continue,
                Err(e) if is_ws_timeout(&e) => {}
                Err(_) => break, // ConnectionClosed: handshake done
            }
            let _ = poller.modify(ws.get_ref().raw_tcp(), Event::new(WS_KEY, true, !flushed));
            events.clear();
            let _ = poller.wait(&mut events, Some(Duration::from_millis(200)));
        }
    }
    let _ = poller.delete(&tcp);
    let _ = poller.delete(ws.get_ref().raw_tcp());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Manual: TLS handshake only (no WebSocket, no relay Join) against a real
    /// HTTP/2 nginx with a public CA, checking the OS trust store and that
    /// HTTP/1.1 ALPN is negotiated. `FD_LIVE_TLS_HOST=host cargo test -p fd-relay live_tls -- --ignored`
    #[test]
    #[ignore = "network"]
    fn live_tls_handshake() {
        let host = std::env::var("FD_LIVE_TLS_HOST").expect("set FD_LIVE_TLS_HOST");
        let o = DialOptions::default();
        let tcp = connect_tcp(&host, 443, &o).unwrap();
        let tls = tls_connect(&host, tcp).unwrap();
        assert_eq!(tls.conn.alpn_protocol(), Some(&b"http/1.1"[..]));
        println!("TLS ok: {:?}, ALPN http/1.1", tls.conn.protocol_version());
    }

    #[test]
    fn server_errors_are_typed_and_sanitised() {
        let t = |m: &str| server_error(m).downcast::<RelayError>().unwrap();
        assert_eq!(t("invalid session or token"), RelayError::Auth);
        assert_eq!(t("waited too long for the other side; reconnect"), RelayError::Expired);
        assert_eq!(t("replaced by a newer connection for this session"), RelayError::Replaced);
        let RelayError::Protocol(m) = t(&format!("bad\u{1b}[31m\nthing{}", "x".repeat(500))) else { panic!() };
        assert!(!m.chars().any(|c| c.is_control()) && m.len() <= 160);
    }
}
