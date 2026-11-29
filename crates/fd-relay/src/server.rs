//! Relay server: TCP and WebSocket (HTTP upgrade) on one listener.

use crate::pairing::PairingTable;
use anyhow::{bail, Context, Result};
use fd_relay_proto::{decode_ctrl_client, encode_ctrl, ClientMsg, Role, ServerMsg};
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio_tungstenite::{accept_async, tungstenite::Message, WebSocketStream};

type TcpTunnel = Arc<Mutex<Option<TcpStream>>>;

#[derive(Clone)]
pub struct RelayServer {
    pairing: Arc<PairingTable>,
    listen: SocketAddr,
}

impl RelayServer {
    pub fn new(listen: SocketAddr, pairing: Arc<PairingTable>) -> Self {
        Self { pairing, listen }
    }

    pub async fn run(self) -> Result<()> {
        let listener = TcpListener::bind(self.listen)
            .await
            .with_context(|| format!("bind {}", self.listen))?;
        log::info!("fd-relay listening on {}", self.listen);
        let tcp_waits: Arc<Mutex<HashMap<String, (Option<TcpTunnel>, Option<TcpTunnel>)>>> = Arc::default();
        let ws_waits: Arc<Mutex<HashMap<String, (Option<WsSlot>, Option<WsSlot>)>>> = Arc::default();
        loop {
            let (stream, peer) = listener.accept().await?;
            let pairing = self.pairing.clone();
            let tcp_waits = tcp_waits.clone();
            let ws_waits = ws_waits.clone();
            tokio::spawn(async move {
                if let Err(e) = handle_incoming(stream, peer, pairing, tcp_waits, ws_waits).await {
                    log::warn!("relay peer {peer}: {e:#}");
                }
            });
        }
    }
}

async fn handle_incoming(
    stream: TcpStream,
    peer: SocketAddr,
    pairing: Arc<PairingTable>,
    tcp_waits: Arc<Mutex<HashMap<String, (Option<TcpTunnel>, Option<TcpTunnel>)>>>,
    ws_waits: Arc<Mutex<HashMap<String, (Option<WsSlot>, Option<WsSlot>)>>>,
) -> Result<()> {
    let mut head = [0u8; 8];
    let n = stream.peek(&mut head).await.unwrap_or(0);
    if n >= 3 && &head[..3] == b"GET" {
        return handle_ws(stream, peer, pairing, ws_waits).await;
    }
    handle_tcp(stream, peer, pairing, tcp_waits).await
}

async fn handle_tcp(
    mut stream: TcpStream,
    peer: SocketAddr,
    pairing: Arc<PairingTable>,
    waits: Arc<Mutex<HashMap<String, (Option<TcpTunnel>, Option<TcpTunnel>)>>>,
) -> Result<()> {
    let ctrl = read_tcp_ctrl(&mut stream).await?;
    let (role, session_id, token) = match decode_ctrl_client(&ctrl)? {
        ClientMsg::Join { role, session_id, token } => (role, session_id, token),
    };
    if !pairing.check(&session_id, role, &token) {
        send_tcp_ctrl(&mut stream, &ServerMsg::Error { message: "invalid session or token".into() }).await?;
        bail!("auth failed for {session_id} ({role:?}) from {peer}");
    }
    let tunnel: TcpTunnel = Arc::new(Mutex::new(Some(stream)));
    try_pair_tcp(role, &session_id, tunnel, waits).await
}

struct WsSlot {
    write: Arc<Mutex<futures_util::stream::SplitSink<WebSocketStream<TcpStream>, Message>>>,
    read: Arc<Mutex<futures_util::stream::SplitStream<WebSocketStream<TcpStream>>>>,
}

async fn handle_ws(
    stream: TcpStream,
    peer: SocketAddr,
    pairing: Arc<PairingTable>,
    waits: Arc<Mutex<HashMap<String, (Option<WsSlot>, Option<WsSlot>)>>>,
) -> Result<()> {
    let ws = accept_async(stream).await.context("ws handshake")?;
    let (write, read) = ws.split();
    let write = Arc::new(Mutex::new(write));
    let read = Arc::new(Mutex::new(read));
    let first = {
        let mut r = read.lock().await;
        r.next()
            .await
            .ok_or_else(|| anyhow::anyhow!("ws closed before join"))??
    };
    let data = match first {
        Message::Binary(d) => d.to_vec(),
        Message::Text(t) => t.as_bytes().to_vec(),
        _ => bail!("expected binary join"),
    };
    let (role, session_id, token) = match decode_ctrl_client(&data)? {
        ClientMsg::Join { role, session_id, token } => (role, session_id, token),
    };
    if !pairing.check(&session_id, role, &token) {
        let err = encode_ctrl(&ServerMsg::Error { message: "invalid session or token".into() })?;
        let mut w = write.lock().await;
        w.send(Message::Binary(err.into())).await?;
        w.flush().await?;
        bail!("auth failed ws {session_id} from {peer}");
    }
    let slot = WsSlot { write, read };
    try_pair_ws(role, &session_id, slot, waits).await
}

async fn try_pair_tcp(
    role: Role,
    session_id: &str,
    tunnel: TcpTunnel,
    waits: Arc<Mutex<HashMap<String, (Option<TcpTunnel>, Option<TcpTunnel>)>>>,
) -> Result<()> {
    let mut guard = waits.lock().await;
    let entry = guard.entry(session_id.to_string()).or_default();
    match role {
        Role::Host => entry.0 = Some(tunnel.clone()),
        Role::Viewer => entry.1 = Some(tunnel.clone()),
    }
    let (h, v) = (entry.0.clone(), entry.1.clone());
    if let (Some(host), Some(viewer)) = (h, v) {
        guard.remove(session_id);
        drop(guard);
        notify_tcp_ready(&host).await?;
        notify_tcp_ready(&viewer).await?;
        splice_tcp(host, viewer).await?;
    } else {
        notify_tcp_wait(&tunnel).await?;
    }
    Ok(())
}

async fn try_pair_ws(
    role: Role,
    session_id: &str,
    slot: WsSlot,
    waits: Arc<Mutex<HashMap<String, (Option<WsSlot>, Option<WsSlot>)>>>,
) -> Result<()> {
    let mut guard = waits.lock().await;
    let entry = guard.entry(session_id.to_string()).or_default();
    match role {
        Role::Host => entry.0 = Some(slot),
        Role::Viewer => entry.1 = Some(slot),
    }
    if entry.0.is_some() && entry.1.is_some() {
        let host = entry.0.take().unwrap();
        let viewer = entry.1.take().unwrap();
        guard.remove(session_id);
        drop(guard);
        send_ws(&host.write, &ServerMsg::Ready).await?;
        send_ws(&viewer.write, &ServerMsg::Ready).await?;
        tokio::spawn(splice_ws(host, viewer));
    } else {
        let w = match role {
            Role::Host => entry.0.as_ref(),
            Role::Viewer => entry.1.as_ref(),
        };
        if let Some(s) = w {
            send_ws(&s.write, &ServerMsg::WaitPeer).await?;
        }
    }
    Ok(())
}

async fn send_ws(
    write: &Arc<Mutex<futures_util::stream::SplitSink<WebSocketStream<TcpStream>, Message>>>,
    msg: &ServerMsg,
) -> Result<()> {
    let payload = encode_ctrl(msg)?;
    let mut w = write.lock().await;
    w.send(Message::Binary(payload.into())).await?;
    w.flush().await?;
    Ok(())
}

async fn notify_tcp_wait(tunnel: &TcpTunnel) -> Result<()> {
    let mut guard = tunnel.lock().await;
    if let Some(stream) = guard.as_mut() {
        send_tcp_ctrl(stream, &ServerMsg::WaitPeer).await?;
    }
    Ok(())
}

async fn notify_tcp_ready(tunnel: &TcpTunnel) -> Result<()> {
    let mut guard = tunnel.lock().await;
    if let Some(stream) = guard.as_mut() {
        send_tcp_ctrl(stream, &ServerMsg::Ready).await?;
    }
    Ok(())
}

async fn splice_tcp(host: TcpTunnel, viewer: TcpTunnel) -> Result<()> {
    let h = host.lock().await.take().context("host tunnel gone")?;
    let v = viewer.lock().await.take().context("viewer tunnel gone")?;
    let (mut hr, mut hw) = h.into_split();
    let (mut vr, mut vw) = v.into_split();
    let t1 = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut hr, &mut vw).await;
        let _ = vw.shutdown().await;
    });
    let t2 = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut vr, &mut hw).await;
        let _ = hw.shutdown().await;
    });
    let _ = tokio::join!(t1, t2);
    Ok(())
}

async fn splice_ws(a: WsSlot, b: WsSlot) {
    let ar = a.read.clone();
    let bw = b.write.clone();
    let br = b.read.clone();
    let aw = a.write.clone();
    let t1 = tokio::spawn(async move {
        loop {
            let msg = { ar.lock().await.next().await };
            match msg {
                Some(Ok(Message::Binary(d))) => {
                    let mut w = bw.lock().await;
                    if w.send(Message::Binary(d)).await.is_err() || w.flush().await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Text(d))) => {
                    let mut w = bw.lock().await;
                    if w.send(Message::Binary(d.as_bytes().to_vec().into())).await.is_err() || w.flush().await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(Message::Ping(p))) => {
                    let mut w = bw.lock().await;
                    let _ = w.send(Message::Pong(p)).await;
                    let _ = w.flush().await;
                }
                _ => {}
            }
        }
    });
    let t2 = tokio::spawn(async move {
        loop {
            let msg = { br.lock().await.next().await };
            match msg {
                Some(Ok(Message::Binary(d))) => {
                    let mut w = aw.lock().await;
                    if w.send(Message::Binary(d)).await.is_err() || w.flush().await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Text(d))) => {
                    let mut w = aw.lock().await;
                    if w.send(Message::Binary(d.as_bytes().to_vec().into())).await.is_err() || w.flush().await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(Message::Ping(p))) => {
                    let mut w = aw.lock().await;
                    let _ = w.send(Message::Pong(p)).await;
                    let _ = w.flush().await;
                }
                _ => {}
            }
        }
    });
    let _ = tokio::join!(t1, t2);
}

async fn read_tcp_ctrl(stream: &mut TcpStream) -> Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > 64 * 1024 {
        bail!("control frame too large");
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).await?;
    Ok(buf)
}

async fn send_tcp_ctrl(stream: &mut TcpStream, msg: &ServerMsg) -> Result<()> {
    let payload = encode_ctrl(msg)?;
    let len = u32::try_from(payload.len())?;
    stream.write_all(&len.to_be_bytes()).await?;
    stream.write_all(&payload).await?;
    stream.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::dial_relay;
    use fd_relay_proto::Role;
    use std::io::{Read, Write};
    use std::thread;
    use std::time::Duration;

    #[tokio::test(flavor = "multi_thread")]
    async fn tcp_splice_smoke() {
        let pairing = Arc::new(PairingTable::new());
        pairing.insert("test", "htok12345", "vtok12345").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let server = RelayServer::new(addr, pairing.clone());
        let h = tokio::spawn(server.run());
        tokio::time::sleep(Duration::from_millis(80)).await;
        let rt = format!("tcp://{addr}");

        let host_h = thread::spawn({
            let rt = rt.clone();
            move || dial_relay(&rt, Role::Host, "test", "htok12345")
        });
        tokio::time::sleep(Duration::from_millis(150)).await;
        let mut viewer = dial_relay(&rt, Role::Viewer, "test", "vtok12345").unwrap();
        let mut host_sock = host_h.join().unwrap().unwrap();
        host_sock.write_all(b"ping").unwrap();
        host_sock.flush().unwrap();
        let mut buf = [0u8; 4];
        viewer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        viewer.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping");
        h.abort();
    }
}