//! Relay server: TCP and WebSocket (HTTP upgrade) on one listener.
//!
//! Security model: the relay authenticates *who may join a session* (pairing
//! tokens) and then splices opaque bytes. Session content is Noise-encrypted
//! end to end between host and viewer; the relay never holds device keys.
//!
//! Hardening (see [`Limits`]):
//! - handshake timeout and a small control-frame cap before auth;
//! - WebSocket message/frame size cap;
//! - global and per-IP connection caps (loopback peers, i.e. an nginx
//!   front end, are exempt from the per-IP cap — nginx enforces it there);
//! - per session at most one waiting host and one waiting viewer (a newer
//!   registration replaces the older one) and one active pair (a newly
//!   formed pair closes the old one);
//! - waiting peers get a keepalive and expire after `max_wait`;
//! - spliced sessions close after `idle_timeout` without traffic and after
//!   `max_session` in total;
//! - tokens and raw client input are never logged.

use crate::pairing::{valid_session_id, PairingTable};
use anyhow::{bail, Context, Result};
use fd_relay_proto::{decode_ctrl_client, encode_ctrl, ClientMsg, Role, ServerMsg};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, OwnedSemaphorePermit, Semaphore};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{accept_async_with_config, tungstenite::Message, WebSocketStream};

/// Resource limits. `Default` is sized for a small personal relay.
#[derive(Clone, Debug)]
pub struct Limits {
    /// From TCP accept until a valid Join (incl. the WebSocket upgrade).
    pub handshake_timeout: Duration,
    /// Max control frame (Join) size in bytes.
    pub max_ctrl: usize,
    /// Max WebSocket message / frame size after pairing.
    pub max_ws_message: usize,
    /// Total concurrent connections.
    pub max_conns: usize,
    /// Concurrent connections per source IP.
    pub max_conns_per_ip: usize,
    /// Loopback peers (an nginx front end) skip the per-IP cap.
    pub exempt_loopback: bool,
    /// Keepalive (WaitPeer / ping) interval while waiting for the peer.
    pub keepalive: Duration,
    /// A waiting peer is told to reconnect after this long.
    pub max_wait: Duration,
    /// A spliced session with no bytes either way for this long is closed.
    pub idle_timeout: Duration,
    /// Hard cap on a spliced session's lifetime (`Duration::ZERO` = none).
    pub max_session: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            handshake_timeout: Duration::from_secs(10),
            max_ctrl: 1024,
            // Clients send <= 32 KiB per message. This cap also bounds what an
            // unauthenticated WebSocket can make us buffer before its Join.
            max_ws_message: 64 * 1024,
            max_conns: 256,
            max_conns_per_ip: 16,
            exempt_loopback: true,
            keepalive: Duration::from_secs(25),
            max_wait: Duration::from_secs(3600),
            idle_timeout: Duration::from_secs(15 * 60),
            max_session: Duration::from_secs(12 * 3600),
        }
    }
}

/// Command-line overrides for [`Limits`] (shared by `fd-relay` and `freedomdesk relay`).
#[derive(clap::Args, Clone, Debug, Default)]
pub struct LimitArgs {
    /// Max concurrent connections in total [default: 256].
    #[arg(long, value_name = "N")]
    pub max_conns: Option<usize>,
    /// Max concurrent connections per source IP (loopback/nginx exempt) [default: 16].
    #[arg(long, value_name = "N")]
    pub max_conns_per_ip: Option<usize>,
    /// Seconds a peer may wait for its partner before it must reconnect [default: 3600].
    #[arg(long, value_name = "SECS")]
    pub max_wait_secs: Option<u64>,
    /// Close a session after this many seconds without traffic [default: 900].
    #[arg(long, value_name = "SECS")]
    pub idle_timeout_secs: Option<u64>,
    /// Hard cap on a session's length in seconds, 0 = none [default: 43200].
    #[arg(long, value_name = "SECS")]
    pub max_session_secs: Option<u64>,
}

impl LimitArgs {
    pub fn to_limits(&self) -> Limits {
        let mut l = Limits::default();
        if let Some(n) = self.max_conns {
            l.max_conns = n.max(1);
        }
        if let Some(n) = self.max_conns_per_ip {
            l.max_conns_per_ip = n.max(1);
        }
        if let Some(s) = self.max_wait_secs {
            l.max_wait = Duration::from_secs(s.max(10));
        }
        if let Some(s) = self.idle_timeout_secs {
            l.idle_timeout = Duration::from_secs(s.max(10));
        }
        if let Some(s) = self.max_session_secs {
            l.max_session = Duration::from_secs(s);
        }
        l
    }
}

pub const ERR_AUTH: &str = "invalid session or token";
pub const ERR_EXPIRED: &str = "waited too long for the other side; reconnect";
pub const ERR_REPLACED: &str = "replaced by a newer connection for this session";
pub const ERR_BUSY: &str = "relay busy";

#[derive(Clone)]
pub struct RelayServer {
    pairing: Arc<PairingTable>,
    listen: SocketAddr,
    limits: Limits,
}

/// Shared state across connections.
struct State {
    pairing: Arc<PairingTable>,
    limits: Limits,
    conns: Arc<Semaphore>,
    per_ip: Mutex<HashMap<IpAddr, usize>>,
    sessions: Mutex<HashMap<String, SessionSlots>>,
    next_id: AtomicU64,
}

#[derive(Default)]
struct SessionSlots {
    host: Option<Waiter>,
    viewer: Option<Waiter>,
    /// Id + cancel handle of the active spliced pair.
    active: Option<(u64, oneshot::Sender<()>)>,
}

impl SessionSlots {
    fn slot(&mut self, role: Role) -> &mut Option<Waiter> {
        match role {
            Role::Host => &mut self.host,
            Role::Viewer => &mut self.viewer,
        }
    }
    fn is_empty(&self) -> bool {
        self.host.is_none() && self.viewer.is_none() && self.active.is_none()
    }
}

/// A registered peer waiting for its partner.
struct Waiter {
    id: u64,
    /// The partner is handed over here; dropping it tells the waiter it was replaced.
    tx: oneshot::Sender<Handoff>,
}

enum Handoff {
    /// Partner peer, pair id, cancel signal, and the partner's connection
    /// slot (held for the whole splice so caps count both sides).
    Partner(Peer, u64, oneshot::Receiver<()>, ConnGuard),
}

impl RelayServer {
    pub fn new(listen: SocketAddr, pairing: Arc<PairingTable>) -> Self {
        Self { pairing, listen, limits: Limits::default() }
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    pub async fn run(self) -> Result<()> {
        let listener = TcpListener::bind(self.listen)
            .await
            .with_context(|| format!("bind {}", self.listen))?;
        self.serve(listener).await
    }

    /// Serve on an already bound listener (tests bind port 0).
    pub async fn serve(self, listener: TcpListener) -> Result<()> {
        log::info!("fd-relay listening on {} ({:?})", listener.local_addr()?, self.limits);
        let state = Arc::new(State {
            pairing: self.pairing,
            conns: Arc::new(Semaphore::new(self.limits.max_conns)),
            limits: self.limits,
            per_ip: Mutex::default(),
            sessions: Mutex::default(),
            next_id: AtomicU64::new(1),
        });
        loop {
            let (stream, peer) = match listener.accept().await {
                Ok(x) => x,
                Err(e) => {
                    // EMFILE etc.: back off instead of spinning or exiting.
                    log::warn!("accept: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let Some(guard) = ConnGuard::acquire(&state, peer.ip()) else {
                log::debug!("connection limit: dropping {peer}");
                drop(stream);
                continue;
            };
            let _ = stream.set_nodelay(true);
            let state = state.clone();
            tokio::spawn(async move {
                if let Err(e) = handle_incoming(stream, peer, state, guard).await {
                    log::info!("relay peer {peer}: {e:#}");
                }
            });
        }
    }
}

/// Holds one global and one per-IP connection slot.
struct ConnGuard {
    _permit: OwnedSemaphorePermit,
    ip: Option<IpAddr>,
    state: Arc<State>,
}

impl ConnGuard {
    fn acquire(state: &Arc<State>, ip: IpAddr) -> Option<ConnGuard> {
        let permit = state.conns.clone().try_acquire_owned().ok()?;
        let ip = if ip.is_loopback() && state.limits.exempt_loopback {
            None
        } else {
            let mut m = state.per_ip.lock().unwrap();
            let n = m.entry(ip).or_insert(0);
            if *n >= state.limits.max_conns_per_ip {
                return None;
            }
            *n += 1;
            Some(ip)
        };
        Some(ConnGuard { _permit: permit, ip, state: state.clone() })
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        if let Some(ip) = self.ip {
            let mut m = self.state.per_ip.lock().unwrap();
            if let Some(n) = m.get_mut(&ip) {
                *n -= 1;
                if *n == 0 {
                    m.remove(&ip);
                }
            }
        }
    }
}

// ------------------------------------------------------------ peers

/// One authenticated client connection, TCP or WebSocket.
enum Peer {
    Tcp(TcpStream),
    Ws(Box<WebSocketStream<TcpStream>>),
}

impl Peer {
    async fn send(&mut self, msg: &ServerMsg) -> Result<()> {
        let payload = encode_ctrl(msg)?;
        match self {
            Peer::Tcp(s) => {
                let len = u32::try_from(payload.len())?;
                s.write_all(&len.to_be_bytes()).await?;
                s.write_all(&payload).await?;
                s.flush().await?;
            }
            Peer::Ws(ws) => {
                ws.send(Message::Binary(payload.into())).await?;
            }
        }
        Ok(())
    }

    /// While waiting, the client must not send anything. Resolves when the
    /// peer closes or misbehaves (cancel-safe).
    async fn closed_while_waiting(&mut self) -> &'static str {
        match self {
            Peer::Tcp(s) => {
                let mut b = [0u8; 1];
                match s.read(&mut b).await {
                    Ok(0) | Err(_) => "closed",
                    Ok(_) => "sent data before the session was ready",
                }
            }
            Peer::Ws(ws) => loop {
                match ws.next().await {
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break "closed",
                    Some(Ok(_)) => break "sent data before the session was ready",
                }
            },
        }
    }

    fn split(self) -> (PeerRead, PeerWrite) {
        match self {
            Peer::Tcp(s) => {
                let (r, w) = s.into_split();
                (PeerRead::Tcp(r), PeerWrite::Tcp(w))
            }
            Peer::Ws(ws) => {
                let (w, r) = (*ws).split();
                (PeerRead::Ws(r), PeerWrite::Ws(w))
            }
        }
    }
}

enum PeerRead {
    Tcp(OwnedReadHalf),
    Ws(SplitStream<WebSocketStream<TcpStream>>),
}

enum PeerWrite {
    Tcp(OwnedWriteHalf),
    Ws(SplitSink<WebSocketStream<TcpStream>, Message>),
}

impl PeerRead {
    /// Next chunk of opaque bytes; None at end of stream.
    async fn next_chunk(&mut self, buf: &mut [u8]) -> Option<Vec<u8>> {
        match self {
            PeerRead::Tcp(r) => match r.read(buf).await {
                Ok(0) | Err(_) => None,
                Ok(n) => Some(buf[..n].to_vec()),
            },
            PeerRead::Ws(r) => loop {
                match r.next().await? {
                    Ok(Message::Binary(d)) => break Some(d.to_vec()),
                    Ok(Message::Text(t)) => break Some(t.as_bytes().to_vec()),
                    // Pings are answered by tungstenite itself.
                    Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => continue,
                    Ok(Message::Close(_)) | Err(_) => break None,
                }
            },
        }
    }
}

impl PeerWrite {
    async fn write_chunk(&mut self, data: Vec<u8>) -> Result<()> {
        match self {
            PeerWrite::Tcp(w) => w.write_all(&data).await?,
            PeerWrite::Ws(w) => w.send(Message::Binary(data.into())).await?,
        }
        Ok(())
    }

    async fn close(&mut self) {
        match self {
            PeerWrite::Tcp(w) => {
                let _ = w.shutdown().await;
            }
            PeerWrite::Ws(w) => {
                let _ = w.close().await;
            }
        }
    }
}

// ------------------------------------------------------------ handshake

async fn handle_incoming(stream: TcpStream, peer: SocketAddr, state: Arc<State>, guard: ConnGuard) -> Result<()> {
    let hs = state.limits.handshake_timeout;
    let (p, role, session) = match tokio::time::timeout(hs, handshake(stream, &state)).await {
        Ok(r) => r?,
        Err(_) => bail!("handshake timed out"),
    };
    log::info!("{peer}: {role:?} joined session {session}");
    if let Err(e) = pair(p, role, &session, &state, guard).await {
        log::info!("{peer}: session {session} ({role:?}): {e:#}");
    }
    Ok(())
}

/// Read and authenticate the Join. Returns the peer, its role and session id.
async fn handshake(mut stream: TcpStream, state: &State) -> Result<(Peer, Role, String)> {
    let mut head = [0u8; 3];
    let n = stream.peek(&mut head).await?;
    let (mut peer, ctrl) = if n >= 3 && &head[..3] == b"GET" {
        let cfg = WebSocketConfig::default()
            .max_message_size(Some(state.limits.max_ws_message))
            .max_frame_size(Some(state.limits.max_ws_message));
        let mut ws = accept_async_with_config(stream, Some(cfg)).await.context("ws handshake")?;
        let ctrl = loop {
            match ws.next().await {
                Some(Ok(Message::Binary(d))) => break d.to_vec(),
                Some(Ok(Message::Text(t))) => break t.as_bytes().to_vec(),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(_)) | None => bail!("ws closed before join"),
                Some(Err(e)) => bail!("ws read: {e}"),
            }
        };
        if ctrl.len() > state.limits.max_ctrl {
            bail!("control frame too large");
        }
        (Peer::Ws(Box::new(ws)), ctrl)
    } else {
        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf).await?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len > state.limits.max_ctrl {
            bail!("control frame too large");
        }
        let mut buf = vec![0u8; len];
        stream.read_exact(&mut buf).await?;
        (Peer::Tcp(stream), buf)
    };
    let (role, session_id, token) = match decode_ctrl_client(&ctrl) {
        Ok(ClientMsg::Join { role, session_id, token }) => (role, session_id, token),
        Err(_) => bail!("malformed join"),
    };
    if !valid_session_id(&session_id) || !state.pairing.check(&session_id, role, &token) {
        let _ = peer.send(&ServerMsg::Error { message: ERR_AUTH.into() }).await;
        // Do not echo client input into logs beyond a validated id.
        let shown = if valid_session_id(&session_id) { session_id.as_str() } else { "<invalid id>" };
        bail!("auth failed ({role:?}, session {shown})");
    }
    Ok((peer, role, session_id))
}

// ------------------------------------------------------------ pairing

async fn pair(mut me: Peer, role: Role, session: &str, state: &Arc<State>, guard: ConnGuard) -> Result<()> {
    let id = state.next_id.fetch_add(1, Ordering::Relaxed);
    let other = match role {
        Role::Host => Role::Viewer,
        Role::Viewer => Role::Host,
    };
    // Take a waiting partner and claim the session's active pair in one step,
    // so concurrent pairings resolve in a single order (newest wins).
    let claimed = {
        let mut sessions = state.sessions.lock().unwrap();
        let slots = sessions.entry(session.to_string()).or_default();
        slots.slot(other).take().map(|w| {
            let (cancel_tx, cancel_rx) = oneshot::channel();
            let old = slots.active.replace((id, cancel_tx));
            (w, cancel_rx, old)
        })
    };

    // Partner already waiting: tell our client, then hand ourselves over;
    // the waiter's task runs the splice.
    if let Some((w, cancel_rx, old)) = claimed {
        if let Some((_, c)) = old {
            let _ = c.send(()); // the older pair is closed
        }
        if let Err(e) = send_t(&mut me, &ServerMsg::Ready).await {
            clear_active(state, session, id);
            restore_waiter(state, session, other, w);
            return Err(e);
        }
        if w.tx.send(Handoff::Partner(me, id, cancel_rx, guard)).is_err() {
            clear_active(state, session, id);
            bail!("partner left during handoff");
        }
        return Ok(());
    }

    // No partner yet: register; a newer registration of the same role wins.
    let (tx, rx) = oneshot::channel();
    let replaced = {
        let mut sessions = state.sessions.lock().unwrap();
        sessions.entry(session.to_string()).or_default().slot(role).replace(Waiter { id, tx })
    };
    if replaced.is_some() {
        log::info!("session {session}: a newer {role:?} replaced the waiting one");
    }
    drop(replaced); // its task sees the channel close and tells its client
    wait_on(me, rx, role, session, state, id).await
}

/// Put a waiter back if its slot is still free (otherwise a newer one won).
fn restore_waiter(state: &State, session: &str, role: Role, w: Waiter) {
    let mut sessions = state.sessions.lock().unwrap();
    let slot = sessions.entry(session.to_string()).or_default().slot(role);
    if slot.is_none() {
        *slot = Some(w);
    }
}

/// Control messages to a peer must not block a task forever (a client with
/// a valid token that stops reading would otherwise pin it).
const SEND_TIMEOUT: Duration = Duration::from_secs(5);

async fn send_t(p: &mut Peer, msg: &ServerMsg) -> Result<()> {
    match tokio::time::timeout(SEND_TIMEOUT, p.send(msg)).await {
        Ok(r) => r,
        Err(_) => bail!("send timed out"),
    }
}

async fn wait_on(
    mut me: Peer,
    mut rx: oneshot::Receiver<Handoff>,
    role: Role,
    session: &str,
    state: &Arc<State>,
    id: u64,
) -> Result<()> {
    let l = &state.limits;
    let deadline = tokio::time::Instant::now() + l.max_wait;
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + l.keepalive, l.keepalive);
    let mut first = true;
    let handoff = loop {
        if first {
            first = false;
            if send_t(&mut me, &ServerMsg::WaitPeer).await.is_err() {
                break None;
            }
        }
        tokio::select! {
            h = &mut rx => {
                match h {
                    Ok(h) => break Some(h),
                    Err(_) => {
                        let _ = send_t(&mut me, &ServerMsg::Error { message: ERR_REPLACED.into() }).await;
                        bail!("replaced");
                    }
                }
            }
            _ = tick.tick() => {
                if send_t(&mut me, &ServerMsg::WaitPeer).await.is_err() {
                    break None;
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                clear_waiter(state, session, role, id);
                // A partner may have been handed over in the same instant.
                if let Ok(h) = rx.try_recv() {
                    break Some(h);
                }
                let _ = send_t(&mut me, &ServerMsg::Error { message: ERR_EXPIRED.into() }).await;
                bail!("wait expired");
            }
            why = me.closed_while_waiting() => {
                log::debug!("session {session}: waiting {role:?} {why}");
                break None;
            }
        }
    };
    let Some(Handoff::Partner(partner, pair_id, cancel, partner_guard)) = handoff else {
        // Our client is gone (or unwritable). If a partner was handed over in
        // the meantime, release its active entry; dropping it closes it.
        clear_waiter(state, session, role, id);
        if let Ok(Handoff::Partner(_, pair_id, ..)) = rx.try_recv() {
            clear_active(state, session, pair_id);
        }
        bail!("waiting peer gone");
    };
    // Slot already cleared by the partner.
    if send_t(&mut me, &ServerMsg::Ready).await.is_err() {
        clear_active(state, session, pair_id);
        bail!("waiting peer gone at pairing");
    }
    let (host, viewer) = match role {
        Role::Host => (me, partner),
        Role::Viewer => (partner, me),
    };
    let why = splice(host, viewer, cancel, l).await;
    drop(partner_guard);
    clear_active(state, session, pair_id);
    log::info!("session {session}: ended ({why})");
    Ok(())
}

fn clear_waiter(state: &State, session: &str, role: Role, id: u64) {
    let mut sessions = state.sessions.lock().unwrap();
    if let Some(slots) = sessions.get_mut(session) {
        if slots.slot(role).as_ref().is_some_and(|w| w.id == id) {
            *slots.slot(role) = None;
        }
        if slots.is_empty() {
            sessions.remove(session);
        }
    }
}

fn clear_active(state: &State, session: &str, id: u64) {
    let mut sessions = state.sessions.lock().unwrap();
    if let Some(slots) = sessions.get_mut(session) {
        if slots.active.as_ref().is_some_and(|(a, _)| *a == id) {
            slots.active = None;
        }
        if slots.is_empty() {
            sessions.remove(session);
        }
    }
}

// ------------------------------------------------------------ splice

/// Forward opaque bytes both ways until one side ends, the session is idle
/// too long, exceeds its lifetime, or is replaced. Returns the reason.
async fn splice(host: Peer, viewer: Peer, mut cancel: oneshot::Receiver<()>, l: &Limits) -> &'static str {
    let start = Instant::now();
    let last = Arc::new(AtomicU64::new(0)); // ms since start of the last chunk
    let (hr, hw) = host.split();
    let (vr, vw) = viewer.split();
    let pump = |mut r: PeerRead, mut w: PeerWrite, last: Arc<AtomicU64>| async move {
        let mut buf = vec![0u8; 32 * 1024];
        let mut open = true;
        while let Some(chunk) = r.next_chunk(&mut buf).await {
            last.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
            // If the far side is gone keep draining: dropping a socket with
            // unread input sends a RST, which can destroy data in flight.
            if open && w.write_chunk(chunk).await.is_err() {
                open = false;
            }
        }
        w.close().await;
    };
    // Half-close: when one direction ends, its far side is closed, and the
    // other direction gets a short grace period to finish.
    let a = pump(hr, vw, last.clone());
    let b = pump(vr, hw, last.clone());
    tokio::pin!(a, b);
    let check = (l.idle_timeout / 4).clamp(Duration::from_millis(50), Duration::from_secs(5));
    let mut tick = tokio::time::interval(check);
    let lifetime = async {
        if l.max_session.is_zero() {
            std::future::pending::<()>().await
        } else {
            tokio::time::sleep(l.max_session).await
        }
    };
    tokio::pin!(lifetime);
    let grace = |f| async move { let _ = tokio::time::timeout(Duration::from_secs(5), f).await; };
    loop {
        tokio::select! {
            _ = &mut a => {
                grace(b).await;
                return "host side closed";
            }
            _ = &mut b => {
                grace(a).await;
                return "viewer side closed";
            }
            _ = &mut cancel => return "replaced by a newer pair",
            _ = &mut lifetime => return "max session time reached",
            _ = tick.tick() => {
                let idle = start.elapsed().saturating_sub(Duration::from_millis(last.load(Ordering::Relaxed)));
                if idle >= l.idle_timeout {
                    return "idle timeout";
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
