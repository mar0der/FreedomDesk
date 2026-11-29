//! Outbound relay dial: returns a `TcpStream` suitable for Noise (local loopback bridge).

use anyhow::{bail, Context, Result};
use fd_relay_proto::{encode_ctrl, ClientMsg, Role, ServerMsg, CTRL_PREFIX};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use openssl::ssl::{SslConnector, SslMethod};
use tungstenite::client::IntoClientRequest;
use tungstenite::{connect, Message, WebSocket};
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

fn join_stream(mut stream: TcpStream, role: Role, session_id: &str, token: &str) -> Result<TcpStream> {
    let join = ClientMsg::Join {
        role,
        session_id: session_id.to_string(),
        token: Zeroizing::new(token.to_string()),
    };
    let ctrl = encode_ctrl(&join)?;
    write_ctrl(&mut stream, &ctrl)?;
    loop {
        let reply = read_ctrl(&mut stream)?;
        match reply {
            ServerMsg::WaitPeer => continue,
            ServerMsg::Ready => break,
            ServerMsg::Error { message } => bail!("relay: {message}"),
        }
    }
    bridge_local_tcp(stream)
}

fn tcp_dial(url: &Url, role: Role, session_id: &str, token: &str) -> Result<TcpStream> {
    let host = url.host_str().context("relay host")?;
    let port = url.port().unwrap_or(47880);
    let addr = format!("{host}:{port}");
    let mut stream = TcpStream::connect(&addr).with_context(|| format!("relay tcp {addr}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(120)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    join_stream(stream, role, session_id, token)
}

fn ws_join_loop<S: Read + Write + Send + 'static>(
    mut ws: WebSocket<S>,
    role: Role,
    session_id: &str,
    token: &str,
) -> Result<TcpStream> {
    let join = ClientMsg::Join {
        role,
        session_id: session_id.to_string(),
        token: Zeroizing::new(token.to_string()),
    };
    let ctrl = encode_ctrl(&join)?;
    ws.write(Message::Binary(ctrl.into()))?;
    loop {
        let msg = ws.read().context("relay ws read")?;
        let data: Vec<u8> = match msg {
            Message::Binary(d) => d.to_vec(),
            Message::Text(t) => t.as_bytes().to_vec(),
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Close(_) => bail!("relay closed before ready"),
            Message::Frame(_) => continue,
        };
        if data.len() < CTRL_PREFIX.len() {
            continue;
        }
        let reply: ServerMsg = fd_relay_proto::decode_ctrl_server(&data).map_err(|e| anyhow::anyhow!("relay ctrl: {e}"))?;
        match reply {
            ServerMsg::WaitPeer => continue,
            ServerMsg::Ready => return bridge_local_ws(ws),
            ServerMsg::Error { message } => bail!("relay: {message}"),
        }
    }
}

fn ws_dial(url: &Url, role: Role, session_id: &str, token: &str) -> Result<TcpStream> {
    // Force HTTP/1.1 for WSS: www.petarpetkov.com is HTTP/2, and a default
    // native-tls ALPN (h2) leaves the handshake hanging so nginx never sees GET.
    if url.scheme() == "wss" {
        return wss_dial_http11(url, role, session_id, token);
    }
    let (ws, _resp) = connect(url.as_str()).with_context(|| format!("relay ws {}", url))?;
    ws_join_loop(ws, role, session_id, token)
}

fn wss_dial_http11(url: &Url, role: Role, session_id: &str, token: &str) -> Result<TcpStream> {
    let host = url.host_str().context("relay host")?;
    let port = url.port().unwrap_or(443);
    let tcp = TcpStream::connect((host, port)).with_context(|| format!("relay tcp {host}:{port}"))?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(Duration::from_secs(120)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut builder = SslConnector::builder(SslMethod::tls()).context("tls connector")?;
    builder.set_alpn_protos(b"\x08http/1.1").context("alpn http/1.1")?;
    let tls = builder
        .build()
        .connect(host, tcp)
        .with_context(|| format!("relay tls {host}"))?;
    let request = url
        .as_str()
        .into_client_request()
        .context("ws request")?;
    let (ws, _resp) = tungstenite::client(request, tls)
        .map_err(|e| anyhow::anyhow!("relay ws {url}: {e}"))?;
    ws_join_loop(ws, role, session_id, token)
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
    if len > 64 * 1024 {
        bail!("relay control frame too large");
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    fd_relay_proto::decode_ctrl_server(&buf).map_err(|e| anyhow::anyhow!("relay ctrl: {e}"))
}

/// Bridge opaque bytes between `stream` and a loopback TcpStream (Noise uses the client end).
fn bridge_local_tcp(mut relay: TcpStream) -> Result<TcpStream> {
    let listener = TcpListener::bind("127.0.0.1:0").context("loopback listener")?;
    listener.set_nonblocking(false)?;
    let addr = listener.local_addr()?;
    let client = TcpStream::connect(addr)?;
    let server = listener.accept()?.0;
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    thread::spawn(move || copy_bidirectional_tcp(relay, server));
    Ok(client)
}

fn bridge_local_ws<S: Read + Write + Send + 'static>(ws: WebSocket<S>) -> Result<TcpStream> {
    let listener = TcpListener::bind("127.0.0.1:0").context("loopback listener")?;
    let addr = listener.local_addr()?;
    let client = TcpStream::connect(addr)?;
    let server = listener.accept()?.0;
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    let ws = Arc::new(Mutex::new(ws));
    thread::spawn(move || copy_bidirectional_ws(server, ws));
    Ok(client)
}

fn copy_bidirectional_tcp(mut a: TcpStream, mut b: TcpStream) {
    let _ = a.set_read_timeout(None);
    let _ = b.set_read_timeout(None);
    let mut b_in = b.try_clone().expect("relay tcp clone");
    let mut a_out = a.try_clone().expect("relay tcp clone");
    let t = thread::spawn(move || {
        let _ = std::io::copy(&mut b_in, &mut a_out);
        let _ = a_out.shutdown(std::net::Shutdown::Write);
    });
    let _ = std::io::copy(&mut a, &mut b);
    let _ = b.shutdown(std::net::Shutdown::Write);
    let _ = t.join();
}

fn copy_bidirectional_ws<S: Read + Write + Send + 'static>(mut tcp: TcpStream, ws: Arc<Mutex<WebSocket<S>>>) {
    let mut tcp_in = tcp.try_clone().expect("loopback tcp clone");
    let ws_read = ws.clone();
    let t = thread::spawn(move || {
        loop {
            let msg = {
                let mut guard = ws_read.lock().unwrap();
                match guard.read() {
                    Ok(Message::Binary(d)) => d.to_vec(),
                    Ok(Message::Text(t)) => t.as_bytes().to_vec(),
                    Ok(Message::Ping(p)) => {
                        let _ = guard.write(Message::Pong(p));
                        continue;
                    }
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => continue,
                }
            };
            if tcp_in.write_all(&msg).is_err() {
                break;
            }
        }
    });
    let mut buf = [0u8; 32 * 1024];
    loop {
        match tcp.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let mut guard = ws.lock().unwrap();
                if guard.write(Message::Binary(buf[..n].to_vec().into())).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let _ = tcp.shutdown(std::net::Shutdown::Both);
    let _ = t.join();
}