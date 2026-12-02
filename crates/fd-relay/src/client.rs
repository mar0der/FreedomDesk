//! Outbound relay dial: returns a `TcpStream` suitable for Noise (local loopback bridge).

use anyhow::{bail, Context, Result};
use fd_relay_proto::{encode_ctrl, ClientMsg, Role, ServerMsg, CTRL_PREFIX};
use openssl::ssl::{SslConnector, SslMethod};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};
use url::Url;
use zeroize::Zeroizing;

/// Connect to `relay_url` (`ws://`, `wss://`, or bare `tcp://host:port` for tests).
/// After pairing, spawns a bridge thread and returns the local end of a TcpStream pair.
pub fn dial_relay(relay_url: &str, role: Role, session_id: &str, token: &str) -> Result<TcpStream> {
    let url = normalize_url(relay_url)?;
    if url.scheme() == "tcp" || url.scheme() == "fdrelay" {
        tcp_dial(&url, role, session_id, token)
    } else {
        ws_dial(&url, role, session_id, token)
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

/// Relay error text is shown to users: printable and bounded.
fn relay_error(message: &str) -> anyhow::Error {
    let clean: String = message.chars().filter(|c| !c.is_control()).take(160).collect();
    anyhow::anyhow!("relay: {clean}")
}

// ------------------------------------------------------------ raw TCP

fn tcp_dial(url: &Url, role: Role, session_id: &str, token: &str) -> Result<TcpStream> {
    let host = url.host_str().context("relay host")?;
    let port = url.port().unwrap_or(47880);
    let addr = format!("{host}:{port}");
    let mut stream = TcpStream::connect(&addr).with_context(|| format!("relay tcp {addr}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(120)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    write_ctrl(&mut stream, &join_msg(role, session_id, token)?)?;
    loop {
        match read_ctrl(&mut stream)? {
            ServerMsg::WaitPeer => continue,
            ServerMsg::Ready => break,
            ServerMsg::Error { message } => return Err(relay_error(&message)),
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

fn loopback_pair() -> Result<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind("127.0.0.1:0").context("loopback listener")?;
    let addr = listener.local_addr()?;
    let client = TcpStream::connect(addr)?;
    let server = listener.accept()?.0;
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    Ok((client, server))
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

impl RawTcp for openssl::ssl::SslStream<TcpStream> {
    fn raw_tcp(&self) -> &TcpStream {
        self.get_ref()
    }
}

/// Client-side cap: a hostile relay cannot make us buffer huge messages.
fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(Some(1 << 20)).max_frame_size(Some(1 << 20))
}

fn ws_dial(url: &Url, role: Role, session_id: &str, token: &str) -> Result<TcpStream> {
    let host = url.host_str().context("relay host")?;
    let tls = match url.scheme() {
        "wss" => true,
        "ws" => false,
        other => bail!("unsupported relay URL scheme {other:?} (use wss://, ws:// or tcp://)"),
    };
    let port = url.port().unwrap_or(if tls { 443 } else { 80 });
    let tcp = TcpStream::connect((host, port)).with_context(|| format!("relay tcp {host}:{port}"))?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(Duration::from_secs(120)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(30)))?;
    let request = url.as_str().into_client_request().context("ws request")?;
    if !tls {
        let (ws, _resp) = tungstenite::client::client_with_config(request, tcp, Some(ws_config()))
            .map_err(|e| anyhow::anyhow!("relay ws {url}: {e}"))?;
        return ws_join_loop(ws, role, session_id, token);
    }
    // Force HTTP/1.1 ALPN: behind an HTTP/2 nginx a default (h2) ALPN leaves
    // the handshake hanging, so nginx never sees the GET upgrade.
    let mut builder = SslConnector::builder(SslMethod::tls()).context("tls connector")?;
    builder.set_alpn_protos(b"\x08http/1.1").context("alpn http/1.1")?;
    let stream = builder.build().connect(host, tcp).with_context(|| format!("relay tls {host}"))?;
    let (ws, _resp) = tungstenite::client::client_with_config(request, stream, Some(ws_config()))
        .map_err(|e| anyhow::anyhow!("relay ws {url}: {e}"))?;
    ws_join_loop(ws, role, session_id, token)
}

fn ws_join_loop<S: Read + Write + RawTcp + Send + 'static>(
    mut ws: WebSocket<S>,
    role: Role,
    session_id: &str,
    token: &str,
) -> Result<TcpStream> {
    ws.send(Message::Binary(join_msg(role, session_id, token)?.to_vec().into()))?;
    loop {
        let msg = match ws.read() {
            Ok(m) => m,
            Err(e) if is_ws_timeout(&e) => continue,
            Err(e) => return Err(e).context("relay ws read"),
        };
        let data: Vec<u8> = match msg {
            Message::Binary(d) => d.to_vec(),
            Message::Text(t) => t.as_bytes().to_vec(),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
            Message::Close(_) => bail!("relay closed before ready"),
        };
        if data.len() < CTRL_PREFIX.len() {
            continue;
        }
        let reply = fd_relay_proto::decode_ctrl_server(&data).map_err(|e| anyhow::anyhow!("relay ctrl: {e}"))?;
        match reply {
            ServerMsg::WaitPeer => continue,
            ServerMsg::Ready => {
                let (client, server) = loopback_pair()?;
                thread::spawn(move || copy_bidirectional_ws(server, ws));
                return Ok(client);
            }
            ServerMsg::Error { message } => return Err(relay_error(&message)),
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
    use super::relay_error;

    #[test]
    fn relay_error_is_sanitised() {
        let e = relay_error(&format!("bad\u{1b}[31m\nthing{}", "x".repeat(500))).to_string();
        assert!(!e.chars().any(|c| c.is_control()));
        assert!(e.len() < 200);
    }
}
