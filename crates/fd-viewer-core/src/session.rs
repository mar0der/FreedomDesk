//! Viewer session: the protocol half of `freedomdesk/src/viewer.rs` without any UI.
//!
//! Where `viewer.rs` could later switch to this core: `connect()` (handshake, pinning,
//! Hello/Welcome), `spawn_reader` + `GatedDecoder` (here: `reader_loop` + `GatedDecoder`) and
//! `spawn_writer` (here: `writer_loop`). The egui app would keep its own `Latest` mirror
//! fed from [`ViewerSession::take_frame`] and its repaint request from [`Event`].

use anyhow::{anyhow, bail, Context, Result};
use fd_crypto::{normalize_fingerprint, Identity, SecureReader, SecureWriter, ShutdownHandle};
use fd_proto::{HostMsg, InputEvent, MouseButton, Rect, ViewerMsg, PROTOCOL_VERSION};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Largest decoded picture side we accept (same as viewer.rs).
pub const MAX_DIM: u32 = 8192;
/// Largest host screen side we accept in a Video message (same as viewer.rs).
pub const MAX_SCREEN_DIM: u32 = 16384;
/// Minimum gap between keyframe requests (same as viewer.rs).
const KEYFRAME_REQUEST_GAP: Duration = Duration::from_millis(500);
/// How long the host may take to answer Hello (it may be waiting for a human to click "allow").
const DEFAULT_HELLO_TIMEOUT: Duration = Duration::from_secs(330);
const MAX_CURSOR_DIM: u32 = 256;
/// Capabilities this viewer offers. Only what it can handle: no clipboard bits, so a host never
/// sends us clipboard text (and if one does anyway it is dropped, see `reader_loop`).
pub const OFFERED_CAPS: u32 = fd_proto::caps::VIEW_ONLY;
/// Pointer settle time before a press, and how long a click holds the button. Some toolkits
/// ignore a press that arrives before they have seen the hover, or a zero-length click.
const CLICK_SETTLE: Duration = Duration::from_millis(30);
const CLICK_HOLD: Duration = Duration::from_millis(40);
/// How long `close` waits for a polite Bye before it cuts the socket.
const CLOSE_GRACE: Duration = Duration::from_millis(700);

/// Aborts a `connect` that is still in progress, from another thread.
#[derive(Clone, Default)]
pub struct CancelToken(Arc<Mutex<CancelState>>);

/// Flag and socket under one lock, so neither side can miss the other.
#[derive(Default)]
struct CancelState {
    cancelled: bool,
    socket: Option<ShutdownHandle>,
}

impl CancelToken {
    pub fn cancel(&self) {
        let mut c = self.0.lock().unwrap();
        c.cancelled = true;
        if let Some(s) = &c.socket {
            s.shutdown();
        }
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.lock().unwrap().cancelled
    }
    fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            bail!("cancelled");
        }
        Ok(())
    }
    fn arm(&self, h: ShutdownHandle) -> Result<()> {
        self.0.lock().unwrap().socket = Some(h);
        self.check()
    }
    /// Connected: a late `cancel` must not kill the running session.
    fn disarm(&self) {
        self.0.lock().unwrap().socket = None;
    }
}

pub struct ConnectConfig {
    pub host: String,
    pub port: u16,
    pub identity: Identity,
    /// If set, the host key must match (hard failure otherwise) and no trust callback is asked.
    /// Pass the fingerprint you pinned earlier, or one the host owner read to you.
    pub expect_fingerprint: Option<String>,
    pub viewer_name: String,
    pub connect_timeout: Duration,
    pub hello_timeout: Duration,
    pub cancel: CancelToken,
}

impl ConnectConfig {
    pub fn new(host: impl Into<String>, port: u16, identity: Identity) -> Self {
        Self {
            host: host.into(),
            port,
            identity,
            expect_fingerprint: None,
            viewer_name: "FreedomDesk viewer".into(),
            connect_timeout: Duration::from_secs(10),
            hello_timeout: DEFAULT_HELLO_TIMEOUT,
            cancel: CancelToken::default(),
        }
    }
}

/// What the host told us in Welcome.
#[derive(Debug, Clone)]
pub struct HostInfo {
    pub host_name: String,
    pub host_fingerprint: String,
    pub screen: (u32, u32),
    pub video: (u32, u32),
    /// The host drops our input in this session.
    pub view_only: bool,
}

/// A decoded picture (straight RGBA8) showing `region` of the host's `screen`.
#[derive(Debug, Clone)]
pub struct Frame {
    /// Counts decoded pictures from 1.
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub region: Rect,
    pub screen: (u32, u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorShape {
    pub width: u32,
    pub height: u32,
    pub xhot: u32,
    pub yhot: u32,
    pub rgba: Vec<u8>,
}

/// Wake-up notifications. Data is fetched with the getters (latest wins; events are coalesced).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    FrameReady,
    CursorShapeChanged,
    CursorMoved,
    /// The session is over (host Bye, error, or the link dropped). Always the last event.
    Ended(String),
}

#[derive(Default)]
struct Slot {
    frame: Option<Frame>,
    frames_decoded: u64,
    cursor_shape: Option<CursorShape>,
    cursor_pos: Option<(i32, i32, bool)>,
    ended: Option<String>,
    rtt_ms: Option<f64>,
}

struct Shared {
    slot: Mutex<Slot>,
    frame_pending: AtomicBool,
    pos_pending: AtomicBool,
    closing: AtomicBool,
}

pub struct ViewerSession {
    info: HostInfo,
    shared: Arc<Shared>,
    tx: Option<Sender<ViewerMsg>>,
    events: Receiver<Event>,
    shutdown: ShutdownHandle,
    reader: Option<std::thread::JoinHandle<()>>,
    writer: Option<std::thread::JoinHandle<()>>,
}

fn clean(s: &str) -> String {
    // Same rule as consent::sanitize in the app: no control or invisible-format characters.
    s.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(*c as u32,
                    0x00AD | 0x061C | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB)
        })
        .take(120)
        .collect()
}

/// A Video region must lie inside a sane host screen (viewer.rs validation).
pub fn region_valid(region: &Rect, screen_w: u32, screen_h: u32) -> bool {
    let fits = |o: u32, l: u32, full: u32| o.checked_add(l).is_some_and(|e| e <= full) && l > 0;
    screen_w != 0
        && screen_h != 0
        && screen_w <= MAX_SCREEN_DIM
        && screen_h <= MAX_SCREEN_DIM
        && fits(region.x, region.w, screen_w)
        && fits(region.y, region.h, screen_h)
}

/// Connect, pin, Hello/Welcome, and start the reader/writer threads.
///
/// `trust` is asked only when `expect_fingerprint` is `None` (trust on first use); it gets the
/// host's fingerprint and returns whether to continue. Nothing but the Noise handshake has been
/// sent at that point, so refusing leaks nothing. Persisting the pin is the caller's job.
pub fn connect(cfg: ConnectConfig, trust: &mut dyn FnMut(&str) -> bool) -> Result<ViewerSession> {
    let cancel = cfg.cancel.clone();
    let result = connect_inner(cfg, trust);
    cancel.disarm();
    // Whatever error the cut socket produced, the user only wants to know it was their cancel.
    if result.is_err() {
        cancel.check()?;
    }
    result
}

/// Try every resolved address (a tailnet name can have IPv6 and IPv4, and only one may be routed).
fn dial(cfg: &ConnectConfig) -> Result<TcpStream> {
    let addrs = (cfg.host.as_str(), cfg.port)
        .to_socket_addrs()
        .with_context(|| format!("resolving {}", cfg.host))?;
    let mut last = anyhow!("{} did not resolve", cfg.host);
    for addr in addrs {
        cfg.cancel.check()?;
        match TcpStream::connect_timeout(&addr, cfg.connect_timeout) {
            Ok(s) => return Ok(s),
            Err(e) => last = anyhow::Error::new(e).context(format!("connecting to {addr}")),
        }
    }
    Err(last)
}

fn connect_inner(cfg: ConnectConfig, trust: &mut dyn FnMut(&str) -> bool) -> Result<ViewerSession> {
    let stream = dial(&cfg)?;
    cfg.cancel.arm(ShutdownHandle::from(stream.try_clone()?))?;
    let mut session = fd_crypto::connect(stream, &cfg.identity).context("secure handshake")?;
    let host_fp = session.remote_fingerprint();

    match &cfg.expect_fingerprint {
        Some(exp) => {
            if normalize_fingerprint(exp) != normalize_fingerprint(&host_fp) {
                session.writer.shutdown();
                bail!("HOST KEY MISMATCH: expected {exp}, host presented {host_fp}. Refusing to connect.");
            }
        }
        None => {
            if !trust(&host_fp) {
                session.writer.shutdown();
                bail!("host not trusted; nothing was sent to it");
            }
        }
    }

    cfg.cancel.check()?;
    session.writer.send(&fd_proto::encode(&ViewerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        viewer_name: cfg.viewer_name.clone(),
        caps: OFFERED_CAPS,
    })?)?;
    session.reader.set_timeout(Some(cfg.hello_timeout))?;
    // `decode_host` also accepts an old host's Welcome without capability bits.
    let reply: HostMsg = fd_proto::decode_host(&session.reader.recv().context("waiting for host")?)?;
    session.reader.set_timeout(None)?;
    let info = match reply {
        HostMsg::Welcome { protocol, host_name, screen_width, screen_height, video_width, video_height, caps } => {
            if protocol != PROTOCOL_VERSION {
                session.writer.shutdown();
                bail!("host speaks protocol {protocol}, we speak {PROTOCOL_VERSION}");
            }
            HostInfo {
                host_name: clean(&host_name),
                host_fingerprint: host_fp,
                screen: (screen_width, screen_height),
                video: (video_width, video_height),
                view_only: fd_proto::caps::negotiate(OFFERED_CAPS, caps) & fd_proto::caps::VIEW_ONLY != 0,
            }
        }
        HostMsg::Denied { reason } => {
            session.writer.shutdown();
            bail!("host denied the session: {}", clean(&reason))
        }
        _ => {
            session.writer.shutdown();
            bail!("unexpected first message from host")
        }
    };

    let shared = Arc::new(Shared {
        slot: Mutex::new(Slot::default()),
        frame_pending: AtomicBool::new(false),
        pos_pending: AtomicBool::new(false),
        closing: AtomicBool::new(false),
    });
    let (tx, rx) = channel::<ViewerMsg>();
    let (ev_tx, events) = channel::<Event>();
    let shutdown = session.writer.shutdown_handle()?;
    let reader_shutdown = session.writer.shutdown_handle()?;
    let t0 = Instant::now();
    let reader = {
        let (shared, tx) = (shared.clone(), tx.clone());
        std::thread::Builder::new()
            .name("fd-viewer-reader".into())
            .spawn(move || reader_loop(session.reader, shared, tx, ev_tx, reader_shutdown, t0))?
    };
    let writer = std::thread::Builder::new()
        .name("fd-viewer-writer".into())
        .spawn(move || writer_loop(session.writer, rx, t0))?;
    Ok(ViewerSession { info, shared, tx: Some(tx), events, shutdown, reader: Some(reader), writer: Some(writer) })
}

fn now_us(t0: Instant) -> u64 {
    t0.elapsed().as_micros() as u64
}

/// Decoder that, after an error, drops P-frames until a keyframe arrives and rate-limits
/// keyframe requests (no request storms on a lossy link). Mirrors viewer.rs `GatedDecoder`.
pub(crate) struct GatedDecoder {
    dec: fd_codec::VideoDecoder,
    need_keyframe: bool,
    last_request: Option<Instant>,
}

impl GatedDecoder {
    pub(crate) fn new() -> Result<Self> {
        Ok(Self { dec: fd_codec::VideoDecoder::new()?, need_keyframe: false, last_request: None })
    }

    /// Returns the picture (if any) and whether a RequestKeyframe should be sent now.
    pub(crate) fn decode(&mut self, data: &[u8], keyframe: bool) -> (Option<fd_codec::DecodedFrame>, bool) {
        if self.need_keyframe && !keyframe {
            return (None, self.request_due());
        }
        match self.dec.decode(data) {
            Ok(Some(f)) if f.width <= MAX_DIM && f.height <= MAX_DIM => {
                self.need_keyframe = false;
                (Some(f), false)
            }
            Ok(Some(f)) => {
                log::warn!("ignoring oversized picture {}x{}", f.width, f.height);
                (None, false)
            }
            Ok(None) => (None, false),
            Err(e) => {
                log::warn!("decode: {e:#}; waiting for keyframe");
                self.need_keyframe = true;
                (None, self.request_due())
            }
        }
    }

    pub(crate) fn request_due(&mut self) -> bool {
        if self.last_request.is_none_or(|t| t.elapsed() >= KEYFRAME_REQUEST_GAP) {
            self.last_request = Some(Instant::now());
            true
        } else {
            false
        }
    }
}

fn reader_loop(
    mut reader: SecureReader,
    shared: Arc<Shared>,
    tx: Sender<ViewerMsg>,
    ev: Sender<Event>,
    sock: ShutdownHandle,
    t0: Instant,
) {
    let result = (|| -> Result<String> {
        let mut dec = GatedDecoder::new()?;
        loop {
            let bytes = reader.recv()?;
            // Messages are framed, so one we cannot decode (a variant newer than this build) can
            // be skipped without losing sync.
            let Ok(msg) = fd_proto::decode::<HostMsg>(&bytes) else {
                log::warn!("ignoring undecodable host message ({} bytes)", bytes.len());
                continue;
            };
            match msg {
                HostMsg::Video { data, keyframe, region, screen_width, screen_height, .. } => {
                    if !region_valid(&region, screen_width, screen_height) {
                        log::warn!("ignoring video with invalid region {region:?} of {screen_width}x{screen_height}");
                        continue;
                    }
                    let (pic, want_kf) = dec.decode(&data, keyframe);
                    if want_kf {
                        let _ = tx.send(ViewerMsg::RequestKeyframe);
                    }
                    if let Some(p) = pic {
                        let mut s = shared.slot.lock().unwrap();
                        s.frames_decoded += 1;
                        s.frame = Some(Frame {
                            seq: s.frames_decoded,
                            width: p.width,
                            height: p.height,
                            rgba: p.rgba,
                            region,
                            screen: (screen_width, screen_height),
                        });
                        drop(s);
                        if !shared.frame_pending.swap(true, Ordering::AcqRel) {
                            let _ = ev.send(Event::FrameReady);
                        }
                    }
                }
                HostMsg::CursorShape { width, height, xhot, yhot, rgba, .. } => {
                    if width > 0
                        && height > 0
                        && width <= MAX_CURSOR_DIM
                        && height <= MAX_CURSOR_DIM
                        && rgba.len() == (width * height * 4) as usize
                    {
                        shared.slot.lock().unwrap().cursor_shape = Some(CursorShape { width, height, xhot, yhot, rgba });
                        let _ = ev.send(Event::CursorShapeChanged);
                    }
                }
                HostMsg::CursorPos { x, y, visible } => {
                    shared.slot.lock().unwrap().cursor_pos = Some((x, y, visible));
                    if !shared.pos_pending.swap(true, Ordering::AcqRel) {
                        let _ = ev.send(Event::CursorMoved);
                    }
                }
                HostMsg::Pong { ts_us } => {
                    shared.slot.lock().unwrap().rtt_ms = Some(now_us(t0).saturating_sub(ts_us) as f64 / 1000.0);
                }
                HostMsg::Bye { reason } => return Ok(clean(&reason)),
                // Never negotiated (see OFFERED_CAPS). Log the size only: clipboards hold secrets.
                HostMsg::Clipboard { text } => log::debug!("ignoring host clipboard ({} bytes)", text.len()),
                HostMsg::Welcome { .. } | HostMsg::Denied { .. } => log::debug!("ignoring late handshake message"),
            }
        }
    })();
    // Whatever ended us, stop the writer too (its next send fails and it exits).
    sock.shutdown();
    if shared.closing.load(Ordering::Acquire) {
        return;
    }
    let why = match result {
        Ok(r) => format!("Session ended: {r}"),
        Err(e) => format!("Disconnected: {e:#}"),
    };
    shared.slot.lock().unwrap().ended = Some(why.clone());
    let _ = ev.send(Event::Ended(why));
}

/// Writer thread: drains the outgoing queue, collapses runs of pointer moves, pings once a second.
fn writer_loop(mut writer: SecureWriter, rx: Receiver<ViewerMsg>, t0: Instant) {
    let mut last_ping = Instant::now() - Duration::from_secs(5);
    loop {
        let first = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                let _ = writer.send(&fd_proto::encode(&ViewerMsg::Bye).unwrap_or_default());
                writer.shutdown();
                return;
            }
        };
        let mut batch: Vec<ViewerMsg> = first.into_iter().collect();
        while let Ok(m) = rx.try_recv() {
            batch.push(m);
        }
        let batch = coalesce_moves(batch);
        let mut out = batch;
        if last_ping.elapsed() >= Duration::from_secs(1) {
            last_ping = Instant::now();
            out.push(ViewerMsg::Ping { ts_us: now_us(t0) });
        }
        let mut prev_move = false;
        let mut prev_down = false;
        for m in out {
            let bye = m == ViewerMsg::Bye;
            match &m {
                ViewerMsg::Input(InputEvent::MouseButton { down: true, .. }) if prev_move => std::thread::sleep(CLICK_SETTLE),
                ViewerMsg::Input(InputEvent::MouseButton { down: false, .. }) if prev_down => std::thread::sleep(CLICK_HOLD),
                _ => {}
            }
            prev_move = matches!(m, ViewerMsg::Input(InputEvent::MouseMove { .. }));
            prev_down = matches!(m, ViewerMsg::Input(InputEvent::MouseButton { down: true, .. }));
            let ok = fd_proto::encode(&m).and_then(|b| writer.send(&b)).is_ok();
            if !ok || bye {
                writer.shutdown();
                return;
            }
        }
    }
}

/// Drop a MouseMove that is immediately followed by another MouseMove (only the last matters).
pub(crate) fn coalesce_moves(batch: Vec<ViewerMsg>) -> Vec<ViewerMsg> {
    let mut out: Vec<ViewerMsg> = Vec::with_capacity(batch.len());
    for m in batch {
        if matches!(m, ViewerMsg::Input(InputEvent::MouseMove { .. }))
            && matches!(out.last(), Some(ViewerMsg::Input(InputEvent::MouseMove { .. })))
        {
            out.pop();
        }
        out.push(m);
    }
    out
}

impl ViewerSession {
    pub fn info(&self) -> &HostInfo {
        &self.info
    }

    fn send(&self, m: ViewerMsg) -> bool {
        self.tx.as_ref().is_some_and(|t| t.send(m).is_ok())
    }

    /// Send an input event. Returns false once the session has ended.
    pub fn send_input(&self, ev: InputEvent) -> bool {
        self.send(ViewerMsg::Input(ev))
    }
    /// Normalised pointer position (0..=NORM_MAX).
    pub fn mouse_move(&self, x: u16, y: u16) -> bool {
        self.send_input(InputEvent::MouseMove { x, y })
    }
    pub fn mouse_button(&self, button: MouseButton, down: bool) -> bool {
        self.send_input(InputEvent::MouseButton { button, down })
    }
    /// Wheel notches; positive `dy` = up, positive `dx` = right.
    pub fn scroll(&self, dx: i16, dy: i16) -> bool {
        self.send_input(InputEvent::Scroll { dx, dy })
    }
    /// X11 keysym press/release.
    pub fn key(&self, keysym: u32, down: bool) -> bool {
        self.send_input(InputEvent::Key { keysym, down })
    }
    /// Type one character.
    pub fn text(&self, ch: char) -> bool {
        self.send_input(InputEvent::Text { ch })
    }
    pub fn request_keyframe(&self) -> bool {
        self.send(ViewerMsg::RequestKeyframe)
    }
    /// Tell the host which part of the screen is shown (normalised) and at what pixel size.
    pub fn set_view(&self, x: u16, y: u16, w: u16, h: u16, max_width: u32, max_height: u32) -> bool {
        self.send(ViewerMsg::SetView { x, y, w, h, max_width, max_height })
    }

    /// Wait up to `timeout` for the next event.
    ///
    /// Once the session is over this keeps returning `Ended` at once, so a poll loop always
    /// terminates (also after [`request_close`](Self::request_close), or if `Ended` was missed).
    pub fn poll_event(&self, timeout: Duration) -> Option<Event> {
        match self.events.recv_timeout(timeout) {
            Ok(e) => Some(e),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Event::Ended(self.ended_reason().unwrap_or_else(|| "Closed".into()))),
        }
    }

    /// The newest decoded frame, once (None if nothing new since the last call).
    pub fn take_frame(&self) -> Option<Frame> {
        self.shared.frame_pending.store(false, Ordering::Release);
        self.shared.slot.lock().unwrap().frame.take()
    }
    pub fn cursor_shape(&self) -> Option<CursorShape> {
        self.shared.slot.lock().unwrap().cursor_shape.clone()
    }
    /// Latest host pointer position in screen pixels: (x, y, visible).
    pub fn cursor_pos(&self) -> Option<(i32, i32, bool)> {
        self.shared.pos_pending.store(false, Ordering::Release);
        self.shared.slot.lock().unwrap().cursor_pos
    }
    pub fn ended_reason(&self) -> Option<String> {
        self.shared.slot.lock().unwrap().ended.clone()
    }
    pub fn rtt_ms(&self) -> Option<f64> {
        self.shared.slot.lock().unwrap().rtt_ms
    }

    /// Ask the session to end (Bye, then hang up) without waiting. The poll loop then gets `Ended`.
    pub fn request_close(&self) {
        self.shared.closing.store(true, Ordering::Release);
        self.send(ViewerMsg::Bye);
    }

    /// Say Bye, close the socket and join the threads. Idempotent.
    pub fn close(&mut self) {
        self.shared.closing.store(true, Ordering::Release);
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(ViewerMsg::Bye);
        }
        // The writer sends Bye then shuts the socket (which unblocks the reader). On a stalled
        // link its send could block for seconds, so after a short grace cut the socket.
        if let Some(w) = self.writer.take() {
            let t = Instant::now();
            while !w.is_finished() && t.elapsed() < CLOSE_GRACE {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.shutdown.shutdown();
            let _ = w.join();
        }
        self.shutdown.shutdown();
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }
}

impl Drop for ViewerSession {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_bounds() {
        let r = |x, y, w, h| Rect { x, y, w, h };
        assert!(region_valid(&r(0, 0, 100, 100), 100, 100));
        assert!(region_valid(&r(10, 20, 90, 80), 100, 100));
        assert!(!region_valid(&r(10, 20, 91, 80), 100, 100));
        assert!(!region_valid(&r(0, 0, 0, 10), 100, 100));
        assert!(!region_valid(&r(u32::MAX, 0, 2, 10), 100, 100));
        assert!(!region_valid(&r(0, 0, 10, 10), 0, 100));
        assert!(!region_valid(&r(0, 0, 10, 10), MAX_SCREEN_DIM + 1, 100));
        assert!(region_valid(&r(0, 0, 10, 10), MAX_SCREEN_DIM, MAX_SCREEN_DIM));
    }

    #[test]
    fn moves_are_coalesced() {
        let mv = |x| ViewerMsg::Input(InputEvent::MouseMove { x, y: 0 });
        let click = ViewerMsg::Input(InputEvent::MouseButton { button: MouseButton::Left, down: true });
        let out = coalesce_moves(vec![mv(1), mv(2), mv(3), click.clone(), mv(4), mv(5)]);
        assert_eq!(out, vec![mv(3), click, mv(5)]);
    }

    #[test]
    fn garbage_gates_on_keyframe_and_rate_limits_requests() {
        let mut g = GatedDecoder::new().unwrap();
        // A truncated NAL is not a picture. Whether OpenH264 errors or just yields nothing,
        // we must never produce a frame and never ask more than once per gap.
        let junk = [0u8, 0, 0, 1, 0x65, 1, 2, 3];
        let mut requests = 0;
        for _ in 0..20 {
            let (pic, req) = g.decode(&junk, false);
            assert!(pic.is_none());
            requests += req as u32;
        }
        assert!(requests <= 1, "request storm: {requests}");
        // Force the gated state and check the limiter directly.
        g.need_keyframe = true;
        g.last_request = Some(Instant::now());
        assert!(!g.decode(&junk, false).1);
        g.last_request = Some(Instant::now() - KEYFRAME_REQUEST_GAP);
        assert!(g.decode(&junk, false).1);
        assert!(!g.decode(&junk, false).1);
    }
}
