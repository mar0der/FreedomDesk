//! C ABI. Declared by hand in `include/freedomdesk.h`; keep the two in sync.
//!
//! Rules: opaque handles; every pointer returned by this library is owned by it and must be
//! released with the matching `fd_*_free`; no function unwinds into C (`catch_unwind`; note the
//! workspace release profile uses `panic = "abort"`, which turns a panic into an abort instead,
//! so build the iOS static library with `CARGO_PROFILE_RELEASE_PANIC=unwind`); strings are
//! UTF-8, NUL-terminated.

use crate::gesture::{Action, Gestures, Phase, TouchEvent};
use crate::session::{connect, CancelToken, ConnectConfig, CursorShape, Event, Frame, ViewerSession};
use fd_crypto::Identity;
use fd_proto::{InputEvent, MouseButton};
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Duration;
use zeroize::Zeroize;

pub const FD_EVENT_TIMEOUT: c_int = 0;
pub const FD_EVENT_FRAME: c_int = 1;
pub const FD_EVENT_CURSOR_SHAPE: c_int = 2;
pub const FD_EVENT_CURSOR_MOVED: c_int = 3;
pub const FD_EVENT_ENDED: c_int = 4;
pub const FD_EVENT_ERROR: c_int = -1;

pub const FD_ACT_VIEW_CHANGED: c_int = 1;
pub const FD_ACT_MOUSE_MOVE: c_int = 2;
pub const FD_ACT_MOUSE_BUTTON: c_int = 3;
pub const FD_ACT_SCROLL: c_int = 4;
pub const FD_ACT_KEY: c_int = 5;
pub const FD_ACT_TEXT: c_int = 6;

/// Opaque session handle.
pub struct FdSession(ViewerSession);
/// Opaque cancel handle for a pending connect.
pub struct FdCancel(CancelToken);
/// Opaque gesture recogniser handle.
pub struct FdGestures {
    g: Gestures,
    queue: VecDeque<Action>,
}

#[repr(C)]
pub struct FdHostInfo {
    pub screen_width: u32,
    pub screen_height: u32,
    pub video_width: u32,
    pub video_height: u32,
    /// Nonzero: the host ignores input in this session.
    pub view_only: c_int,
}

/// A decoded frame. `rgba` points to `rgba_len` bytes owned by this struct; release with `fd_frame_free`.
#[repr(C)]
pub struct FdFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: *const u8,
    pub rgba_len: usize,
    pub region_x: u32,
    pub region_y: u32,
    pub region_w: u32,
    pub region_h: u32,
    pub screen_width: u32,
    pub screen_height: u32,
    owner: *mut c_void,
}

#[repr(C)]
pub struct FdCursorShape {
    pub width: u32,
    pub height: u32,
    pub xhot: u32,
    pub yhot: u32,
    pub rgba: *const u8,
    pub rgba_len: usize,
    owner: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FdCursorPos {
    pub x: i32,
    pub y: i32,
    pub visible: c_int,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FdAction {
    pub kind: c_int,
    /// MOUSE_MOVE: x (0..65535). MOUSE_BUTTON: button (0 left,1 middle,2 right,3 back,4 forward).
    /// SCROLL: dx. KEY: keysym. TEXT: Unicode code point.
    pub a: i32,
    /// MOUSE_MOVE: y. SCROLL: dy.
    pub b: i32,
    /// MOUSE_BUTTON / KEY: 1 = down.
    pub down: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FdTouch {
    pub id: u64,
    /// 0 began, 1 moved, 2 ended, 3 cancelled.
    pub phase: c_int,
    pub x: f32,
    pub y: f32,
    pub t_ms: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FdView {
    pub zoom: f32,
    /// Visible part of the host screen, normalised 0..65535.
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    /// View points per host pixel, and the host pixel at the viewport's top-left corner
    /// (negative = letterbox margin): view = viewport.origin + (pixel - origin) * scale.
    pub scale: f32,
    pub origin_x: f32,
    pub origin_y: f32,
}

pub type FdTrustFn = Option<unsafe extern "C" fn(user: *mut c_void, fingerprint: *const c_char) -> c_int>;

// ------------------------------------------------------------------ helpers

fn cstring(s: &str) -> *mut c_char {
    CString::new(s.replace('\0', "")).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

unsafe fn set_err(out: *mut *mut c_char, msg: &str) {
    if !out.is_null() {
        *out = cstring(msg);
    }
}

unsafe fn opt_str<'a>(p: *const c_char) -> Result<Option<&'a str>, &'static str> {
    if p.is_null() {
        return Ok(None);
    }
    CStr::from_ptr(p).to_str().map(Some).map_err(|_| "argument is not valid UTF-8")
}

fn guard<T>(default: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(default)
}

fn button_from(i: i32) -> MouseButton {
    match i {
        1 => MouseButton::Middle,
        2 => MouseButton::Right,
        3 => MouseButton::Back,
        4 => MouseButton::Forward,
        _ => MouseButton::Left,
    }
}

fn button_to(b: MouseButton) -> i32 {
    match b {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
    }
}

/// A secret as a C string without leaving stray copies behind: the buffer is allocated at its
/// final size, and `fd_string_free` wipes it.
fn secret_cstring(s: &str) -> *mut c_char {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend_from_slice(s.as_bytes());
    CString::new(v).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

// ------------------------------------------------------------------ strings and identity

/// Frees a string returned by this library. Zeroes it first (identity text is a secret).
///
/// # Safety
/// `s` must be null or a pointer returned by this library, freed once.
#[no_mangle]
pub unsafe extern "C" fn fd_string_free(s: *mut c_char) {
    guard((), || {
        if !s.is_null() {
            let c = CString::from_raw(s);
            c.into_bytes_with_nul().zeroize();
        }
    })
}

/// New device identity as text (SECRET: store it in the Keychain, never log it). NULL on failure.
///
/// # Safety
/// `err_out` may be null; otherwise it receives an owned string on failure.
#[no_mangle]
pub unsafe extern "C" fn fd_identity_generate(err_out: *mut *mut c_char) -> *mut c_char {
    guard(std::ptr::null_mut(), || match Identity::generate() {
        Ok(id) => secret_cstring(&id.to_text()),
        Err(e) => {
            set_err(err_out, &format!("{e:#}"));
            std::ptr::null_mut()
        }
    })
}

/// Fingerprint (public, shown to humans) of an identity text. NULL on failure.
///
/// # Safety
/// `identity_text` must be a valid C string.
#[no_mangle]
pub unsafe extern "C" fn fd_identity_fingerprint(identity_text: *const c_char, err_out: *mut *mut c_char) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let text = match opt_str(identity_text) {
            Ok(Some(t)) => t,
            Ok(None) => {
                set_err(err_out, "identity is null");
                return std::ptr::null_mut();
            }
            Err(e) => {
                set_err(err_out, e);
                return std::ptr::null_mut();
            }
        };
        match Identity::from_text(text) {
            Ok(id) => cstring(&id.fingerprint()),
            Err(e) => {
                set_err(err_out, &format!("{e:#}"));
                std::ptr::null_mut()
            }
        }
    })
}

// ------------------------------------------------------------------ session

/// New cancel handle to pass to `fd_session_connect`. Free with `fd_cancel_free`.
#[no_mangle]
pub extern "C" fn fd_cancel_new() -> *mut FdCancel {
    guard(std::ptr::null_mut(), || Box::into_raw(Box::new(FdCancel(CancelToken::default()))))
}

/// Abort the pending connect (any thread). It then fails with "cancelled". No effect once connected.
///
/// # Safety
/// `c` valid or NULL.
#[no_mangle]
pub unsafe extern "C" fn fd_cancel_trigger(c: *mut FdCancel) {
    guard((), || {
        if let Some(c) = c.as_ref() {
            c.0.cancel();
        }
    })
}

/// # Safety
/// `c` from `fd_cancel_new`, freed once (NULL is fine), and not while another thread is still
/// inside `fd_cancel_trigger` or `fd_session_connect` with it.
#[no_mangle]
pub unsafe extern "C" fn fd_cancel_free(c: *mut FdCancel) {
    guard((), || {
        if !c.is_null() {
            drop(Box::from_raw(c));
        }
    })
}

/// Connect (blocking: call from a background thread). Returns NULL and sets `*err_out` on failure.
///
/// * `identity_text`: from `fd_identity_generate`, kept by the app in the Keychain.
/// * `expect_fingerprint`: if non-NULL the host key must match; otherwise `trust` is asked
///   (trust on first use) and a NULL `trust` refuses. Persisting pins is the app's job.
/// * `viewer_name`: may be NULL.
/// * `cancel`: may be NULL; see `fd_cancel_new`.
///
/// # Safety
/// All string pointers must be valid C strings or NULL where stated; `trust` must be callable
/// from the calling thread with `user`.
#[no_mangle]
pub unsafe extern "C" fn fd_session_connect(
    host: *const c_char,
    port: u16,
    identity_text: *const c_char,
    expect_fingerprint: *const c_char,
    viewer_name: *const c_char,
    trust: FdTrustFn,
    user: *mut c_void,
    cancel: *mut FdCancel,
    err_out: *mut *mut c_char,
) -> *mut FdSession {
    guard(std::ptr::null_mut(), || {
        let run = || -> Result<*mut FdSession, String> {
            let host = opt_str(host)?.ok_or("host is null")?;
            let id_text = opt_str(identity_text)?.ok_or("identity is null")?;
            let identity = Identity::from_text(id_text).map_err(|e| format!("{e:#}"))?;
            let mut cfg = ConnectConfig::new(host, port, identity);
            cfg.expect_fingerprint = opt_str(expect_fingerprint)?.map(str::to_owned);
            if let Some(n) = opt_str(viewer_name)? {
                cfg.viewer_name = n.to_owned();
            }
            if let Some(c) = cancel.as_ref() {
                cfg.cancel = c.0.clone();
            }
            let mut ask = |fp: &str| -> bool {
                let Some(cb) = trust else { return false };
                let Ok(c) = CString::new(fp) else { return false };
                // The callback is foreign code: a panic cannot come from it, only a bad return.
                unsafe { cb(user, c.as_ptr()) != 0 }
            };
            let s = connect(cfg, &mut ask).map_err(|e| format!("{e:#}"))?;
            Ok(Box::into_raw(Box::new(FdSession(s))))
        };
        match run() {
            Ok(p) => p,
            Err(e) => {
                set_err(err_out, &e);
                std::ptr::null_mut()
            }
        }
    })
}

unsafe fn sess<'a>(s: *mut FdSession) -> Option<&'a ViewerSession> {
    s.as_ref().map(|s| &s.0)
}

/// Say Bye, disconnect and free the session. Safe to call with NULL.
///
/// # Safety
/// `s` must come from `fd_session_connect` and not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn fd_session_close(s: *mut FdSession) {
    guard((), || {
        if !s.is_null() {
            drop(Box::from_raw(s));
        }
    })
}

/// Start closing without blocking: Bye is sent, then the poll loop gets `FD_EVENT_ENDED`. The
/// handle stays valid; still release it with `fd_session_close`.
///
/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_session_request_close(s: *mut FdSession) {
    guard((), || {
        if let Some(s) = sess(s) {
            s.request_close();
        }
    })
}

/// Fill host sizes. Returns 0 on success, -1 on a NULL argument.
///
/// # Safety
/// `s` valid, `out` writable.
#[no_mangle]
pub unsafe extern "C" fn fd_session_host_info(s: *mut FdSession, out: *mut FdHostInfo) -> c_int {
    guard(-1, || {
        let (Some(s), false) = (sess(s), out.is_null()) else { return -1 };
        let i = s.info();
        *out = FdHostInfo { screen_width: i.screen.0, screen_height: i.screen.1, video_width: i.video.0, video_height: i.video.1, view_only: i.view_only as c_int };
        0
    })
}

/// Host display name (sanitised). Free with `fd_string_free`.
///
/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_session_host_name(s: *mut FdSession) -> *mut c_char {
    guard(std::ptr::null_mut(), || sess(s).map_or(std::ptr::null_mut(), |s| cstring(&s.info().host_name)))
}

/// Host key fingerprint the session is bound to. Free with `fd_string_free`.
///
/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_session_host_fingerprint(s: *mut FdSession) -> *mut c_char {
    guard(std::ptr::null_mut(), || sess(s).map_or(std::ptr::null_mut(), |s| cstring(&s.info().host_fingerprint)))
}

/// Wait up to `timeout_ms` for an event. Returns an `FD_EVENT_*` code (`FD_EVENT_TIMEOUT` = 0).
/// After `FD_EVENT_ENDED` the session is dead: read the reason and close it.
///
/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_session_poll_event(s: *mut FdSession, timeout_ms: u32) -> c_int {
    guard(FD_EVENT_ERROR, || {
        let Some(s) = sess(s) else { return FD_EVENT_ERROR };
        match s.poll_event(Duration::from_millis(timeout_ms as u64)) {
            None => FD_EVENT_TIMEOUT,
            Some(Event::FrameReady) => FD_EVENT_FRAME,
            Some(Event::CursorShapeChanged) => FD_EVENT_CURSOR_SHAPE,
            Some(Event::CursorMoved) => FD_EVENT_CURSOR_MOVED,
            Some(Event::Ended(_)) => FD_EVENT_ENDED,
        }
    })
}

/// Why the session ended, or NULL if it has not. Free with `fd_string_free`.
///
/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_session_end_reason(s: *mut FdSession) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        sess(s).and_then(|s| s.ended_reason()).map_or(std::ptr::null_mut(), |r| cstring(&r))
    })
}

fn box_bytes(v: Vec<u8>) -> (*const u8, usize, *mut c_void) {
    let b = Box::new(v);
    let (p, n) = (b.as_ptr(), b.len());
    (p, n, Box::into_raw(b) as *mut c_void)
}

/// Take the newest decoded frame (RGBA8). NULL if there is no new one. Free with `fd_frame_free`.
///
/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_session_take_frame(s: *mut FdSession) -> *mut FdFrame {
    guard(std::ptr::null_mut(), || {
        let Some(f) = sess(s).and_then(|s| s.take_frame()) else { return std::ptr::null_mut() };
        let Frame { seq, width, height, rgba, region, screen } = f;
        let (p, n, owner) = box_bytes(rgba);
        Box::into_raw(Box::new(FdFrame {
            seq,
            width,
            height,
            rgba: p,
            rgba_len: n,
            region_x: region.x,
            region_y: region.y,
            region_w: region.w,
            region_h: region.h,
            screen_width: screen.0,
            screen_height: screen.1,
            owner,
        }))
    })
}

/// # Safety
/// `f` must come from `fd_session_take_frame`, freed once (NULL is fine).
#[no_mangle]
pub unsafe extern "C" fn fd_frame_free(f: *mut FdFrame) {
    guard((), || {
        if !f.is_null() {
            let f = Box::from_raw(f);
            if !f.owner.is_null() {
                drop(Box::from_raw(f.owner as *mut Vec<u8>));
            }
        }
    })
}

/// Latest cursor image, or NULL. Free with `fd_cursor_shape_free`.
///
/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_session_cursor_shape(s: *mut FdSession) -> *mut FdCursorShape {
    guard(std::ptr::null_mut(), || {
        let Some(c) = sess(s).and_then(|s| s.cursor_shape()) else { return std::ptr::null_mut() };
        let CursorShape { width, height, xhot, yhot, rgba } = c;
        let (p, n, owner) = box_bytes(rgba);
        Box::into_raw(Box::new(FdCursorShape { width, height, xhot, yhot, rgba: p, rgba_len: n, owner }))
    })
}

/// # Safety
/// `c` must come from `fd_session_cursor_shape`, freed once (NULL is fine).
#[no_mangle]
pub unsafe extern "C" fn fd_cursor_shape_free(c: *mut FdCursorShape) {
    guard((), || {
        if !c.is_null() {
            let c = Box::from_raw(c);
            if !c.owner.is_null() {
                drop(Box::from_raw(c.owner as *mut Vec<u8>));
            }
        }
    })
}

/// Latest host pointer position in host screen pixels. Returns 1 if known, else 0.
///
/// # Safety
/// `s` valid, `out` writable.
#[no_mangle]
pub unsafe extern "C" fn fd_session_cursor_pos(s: *mut FdSession, out: *mut FdCursorPos) -> c_int {
    guard(0, || {
        let (Some(s), false) = (sess(s), out.is_null()) else { return 0 };
        match s.cursor_pos() {
            Some((x, y, v)) => {
                *out = FdCursorPos { x, y, visible: v as c_int };
                1
            }
            None => 0,
        }
    })
}

/// Round-trip time in ms from the last ping, or a negative number if unknown.
///
/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_session_rtt_ms(s: *mut FdSession) -> f64 {
    guard(-1.0, || sess(s).and_then(|s| s.rtt_ms()).unwrap_or(-1.0))
}

// ---- input. All return 1 if queued, 0 if the session has ended or the handle is NULL.

/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_send_mouse_move(s: *mut FdSession, x: u16, y: u16) -> c_int {
    guard(0, || sess(s).is_some_and(|s| s.mouse_move(x, y)) as c_int)
}

/// `button`: 0 left, 1 middle, 2 right, 3 back, 4 forward.
///
/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_send_mouse_button(s: *mut FdSession, button: c_int, down: c_int) -> c_int {
    guard(0, || sess(s).is_some_and(|s| s.mouse_button(button_from(button), down != 0)) as c_int)
}

/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_send_scroll(s: *mut FdSession, dx: i16, dy: i16) -> c_int {
    guard(0, || sess(s).is_some_and(|s| s.scroll(dx, dy)) as c_int)
}

/// X11 keysym press/release.
///
/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_send_key(s: *mut FdSession, keysym: u32, down: c_int) -> c_int {
    guard(0, || sess(s).is_some_and(|s| s.key(keysym, down != 0)) as c_int)
}

/// Type one Unicode code point. Returns 0 for an invalid code point.
///
/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_send_text(s: *mut FdSession, codepoint: u32) -> c_int {
    guard(0, || match char::from_u32(codepoint) {
        Some(ch) => sess(s).is_some_and(|s| s.text(ch)) as c_int,
        None => 0,
    })
}

/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_request_keyframe(s: *mut FdSession) -> c_int {
    guard(0, || sess(s).is_some_and(|s| s.request_keyframe()) as c_int)
}

/// # Safety
/// `s` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_set_view(s: *mut FdSession, x: u16, y: u16, w: u16, h: u16, max_width: u32, max_height: u32) -> c_int {
    guard(0, || sess(s).is_some_and(|s| s.set_view(x, y, w, h, max_width, max_height)) as c_int)
}

/// Forward a gesture action (`FD_ACT_*`) from `fd_gestures_next_action`. `FD_ACT_VIEW_CHANGED`
/// is local and returns 0.
///
/// # Safety
/// `s` valid, `a` readable.
#[no_mangle]
pub unsafe extern "C" fn fd_session_apply_action(s: *mut FdSession, a: *const FdAction) -> c_int {
    guard(0, || {
        let (Some(s), Some(a)) = (sess(s), a.as_ref()) else { return 0 };
        let ev = match a.kind {
            FD_ACT_MOUSE_MOVE => InputEvent::MouseMove { x: a.a.clamp(0, 65535) as u16, y: a.b.clamp(0, 65535) as u16 },
            FD_ACT_MOUSE_BUTTON => InputEvent::MouseButton { button: button_from(a.a), down: a.down != 0 },
            FD_ACT_SCROLL => InputEvent::Scroll { dx: a.a.clamp(-1000, 1000) as i16, dy: a.b.clamp(-1000, 1000) as i16 },
            FD_ACT_KEY => InputEvent::Key { keysym: a.a as u32, down: a.down != 0 },
            FD_ACT_TEXT => match char::from_u32(a.a as u32) {
                Some(ch) => InputEvent::Text { ch },
                None => return 0,
            },
            _ => return 0,
        };
        s.send_input(ev) as c_int
    })
}

// ------------------------------------------------------------------ gestures

/// New recogniser for a viewport (view points) showing a host screen of the given size.
///
/// # Safety
/// Free with `fd_gestures_free`.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_new(vx: f32, vy: f32, vw: f32, vh: f32, screen_w: u32, screen_h: u32) -> *mut FdGestures {
    guard(std::ptr::null_mut(), || {
        Box::into_raw(Box::new(FdGestures { g: Gestures::new((vx, vy, vw, vh), (screen_w, screen_h)), queue: VecDeque::new() }))
    })
}

/// # Safety
/// `g` from `fd_gestures_new`, freed once (NULL is fine).
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_free(g: *mut FdGestures) {
    guard((), || {
        if !g.is_null() {
            drop(Box::from_raw(g));
        }
    })
}

/// Resize the area the picture is drawn in. `keep_scale` nonzero = do not refit (the on-screen
/// keyboard only covers part of the same view); zero = a view that showed the whole screen still
/// does afterwards (rotation).
///
/// # Safety
/// `g` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_set_viewport(g: *mut FdGestures, vx: f32, vy: f32, vw: f32, vh: f32, keep_scale: c_int) {
    change_view(g, |g| g.view_mut().set_viewport((vx, vy, vw, vh), keep_scale != 0))
}

/// The host screen changed size (see `FdFrame.screen_*`). No-op if it is the same.
///
/// # Safety
/// `g` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_set_screen(g: *mut FdGestures, screen_w: u32, screen_h: u32) {
    if g.as_ref().is_some_and(|g| g.g.view().screen != (screen_w.max(1) as f32, screen_h.max(1) as f32)) {
        change_view(g, |g| g.view_mut().set_screen((screen_w, screen_h)))
    }
}

/// Show the whole host screen again.
///
/// # Safety
/// `g` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_zoom_reset(g: *mut FdGestures) {
    change_view(g, |g| g.view_mut().fit())
}

/// Zoom by `factor` around the view point (x, y).
///
/// # Safety
/// `g` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_zoom_at(g: *mut FdGestures, factor: f32, x: f32, y: f32) {
    change_view(g, |g| g.view_mut().zoom_at(factor, (x, y)))
}

/// Pan so that a host position (0..65535) is as close to the middle of the viewport as possible.
///
/// # Safety
/// `g` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_center_on(g: *mut FdGestures, x: u16, y: u16) {
    change_view(g, |g| g.view_mut().center_on((x, y)))
}

/// Nonzero: one-finger drags move the view and two-finger drags always scroll the host.
///
/// # Safety
/// `g` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_set_pan_mode(g: *mut FdGestures, on: c_int) {
    guard((), || {
        if let Some(g) = g.as_mut() {
            g.g.pan_mode = on != 0;
        }
    })
}

/// Nonzero: the next tap is a right click (then it resets itself).
///
/// # Safety
/// `g` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_set_right_once(g: *mut FdGestures, on: c_int) {
    guard((), || {
        if let Some(g) = g.as_mut() {
            g.g.right_once = on != 0;
        }
    })
}

/// Whether the next tap is a right click.
///
/// # Safety
/// `g` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_right_once(g: *mut FdGestures) -> c_int {
    guard(0, || g.as_ref().is_some_and(|g| g.g.right_once) as c_int)
}

unsafe fn change_view(g: *mut FdGestures, f: impl FnOnce(&mut Gestures)) {
    guard((), || {
        if let Some(g) = g.as_mut() {
            f(&mut g.g);
            g.queue.push_back(Action::ViewChanged);
        }
    })
}

/// Feed the touch events of one UI frame; resulting actions are queued.
///
/// # Safety
/// `g` valid; `evs` points to `n` readable `FdTouch`.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_touch(g: *mut FdGestures, evs: *const FdTouch, n: usize) {
    guard((), || {
        let Some(g) = g.as_mut() else { return };
        if evs.is_null() || n == 0 {
            return;
        }
        let batch: Vec<TouchEvent> = std::slice::from_raw_parts(evs, n)
            .iter()
            .map(|t| TouchEvent {
                id: t.id,
                phase: match t.phase {
                    0 => Phase::Began,
                    1 => Phase::Moved,
                    2 => Phase::Ended,
                    _ => Phase::Cancelled,
                },
                x: t.x,
                y: t.y,
                t_ms: t.t_ms,
            })
            .collect();
        let acts = g.g.touch_batch(&batch);
        g.queue.extend(acts);
    })
}

/// Advance time (long press). Call about every 50 ms while a finger is down.
///
/// # Safety
/// `g` valid.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_tick(g: *mut FdGestures, now_ms: u64) {
    guard((), || {
        if let Some(g) = g.as_mut() {
            let acts = g.g.tick(now_ms);
            g.queue.extend(acts);
        }
    })
}

/// Pop the next action. Returns 1 and fills `out`, or 0 when the queue is empty.
///
/// # Safety
/// `g` valid, `out` writable.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_next_action(g: *mut FdGestures, out: *mut FdAction) -> c_int {
    guard(0, || {
        let (Some(g), false) = (g.as_mut(), out.is_null()) else { return 0 };
        let Some(a) = g.queue.pop_front() else { return 0 };
        *out = match a {
            Action::ViewChanged => FdAction { kind: FD_ACT_VIEW_CHANGED, ..Default::default() },
            Action::Input(InputEvent::MouseMove { x, y }) => FdAction { kind: FD_ACT_MOUSE_MOVE, a: x as i32, b: y as i32, down: 0 },
            Action::Input(InputEvent::MouseButton { button, down }) => {
                FdAction { kind: FD_ACT_MOUSE_BUTTON, a: button_to(button), b: 0, down: down as c_int }
            }
            Action::Input(InputEvent::Scroll { dx, dy }) => FdAction { kind: FD_ACT_SCROLL, a: dx as i32, b: dy as i32, down: 0 },
            Action::Input(InputEvent::Key { keysym, down }) => FdAction { kind: FD_ACT_KEY, a: keysym as i32, b: 0, down: down as c_int },
            Action::Input(InputEvent::Text { ch }) => FdAction { kind: FD_ACT_TEXT, a: ch as i32, b: 0, down: 0 },
        };
        1
    })
}

/// Current local zoom and visible region (for the renderer and for `fd_set_view`).
///
/// # Safety
/// `g` valid, `out` writable.
#[no_mangle]
pub unsafe extern "C" fn fd_gestures_view(g: *mut FdGestures, out: *mut FdView) -> c_int {
    guard(-1, || {
        let (Some(g), false) = (g.as_ref(), out.is_null()) else { return -1 };
        let v = g.g.view();
        let (x, y, w, h) = v.visible_norm();
        *out = FdView { zoom: v.zoom_factor(), x, y, w, h, scale: v.scale, origin_x: v.origin.0, origin_y: v.origin.1 };
        0
    })
}
