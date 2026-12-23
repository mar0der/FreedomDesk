//! macOS capture with ScreenCaptureKit (macOS 12.3+), main display only.
//!
//! The window server pushes a frame only when something on screen changed, so
//! an idle desktop costs nothing: [`Capturer::capture_if_changed`] just looks
//! whether a newer frame arrived. Scaling to the requested size happens on the
//! GPU, so a Retina display is not copied at full size. Frames are handed out
//! straight from the shared IOSurface.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context as _};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_app_kit::NSCursor;
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDisplayBounds, CGDisplayCopyDisplayMode,
    CGDisplayMode, CGEvent, CGImageAlphaInfo, CGImageByteOrderInfo, CGMainDisplayID,
    CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess, CGSessionCopyCurrentDictionary,
};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    kCVPixelFormatType_32BGRA, kCVReturnSuccess, CVPixelBuffer, CVPixelBufferGetBaseAddress,
    CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{NSArray, NSError, NSObject};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamOutput, SCStreamOutputType, SCWindow,
};

use crate::mac_util::{self, AfterStop, ConsoleState, Geometry, SCREEN_PERMISSION_HELP};
use crate::{
    CaptureOptions, Capturer, CursorInfo, CursorShape, Frame, FrameRef, ScreenResized,
    StoppedByUser, MAX_CURSOR_SHAPE,
};

/// How long ScreenCaptureKit may take to answer.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// First picture after starting (a sleeping display needs a moment to wake).
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(6);
/// How often to look for resolution / arrangement changes.
const GEOMETRY_EVERY: Duration = Duration::from_millis(500);
/// How often to look for a new cursor image.
const SHAPE_EVERY: Duration = Duration::from_millis(100);

// ---------------------------------------------------------------- permission

/// Is Screen Recording allowed? macOS caches the answer per process: after the
/// user allows it, only a newly started process sees the change.
pub fn screen_recording_granted() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// Make macOS show its prompt (once) and list this program in the Screen
/// Recording pane. Returns whether access is granted right now.
pub fn request_screen_recording() -> bool {
    CGRequestScreenCaptureAccess()
}

/// Desktop, lock screen, or not on the console, according to the window server.
pub fn console_state() -> ConsoleState {
    let Some(dict) = CGSessionCopyCurrentDictionary() else {
        return ConsoleState::NotOnConsole; // no graphical session (e.g. plain ssh)
    };
    // SAFETY: the session dictionary has CFString keys and CF object values.
    let dict: &CFDictionary<CFString, CFType> = unsafe { dict.cast_unchecked() };
    let flag = |key: &'static str| {
        let v = dict.get(&CFString::from_static_str(key))?;
        if let Some(b) = v.downcast_ref::<CFBoolean>() {
            return Some(b.as_bool());
        }
        v.downcast_ref::<CFNumber>()?.as_i64().map(|n| n != 0)
    };
    mac_util::classify_console(
        flag("kCGSSessionOnConsoleKey"),
        flag("CGSSessionScreenIsLocked"),
    )
}

// ------------------------------------------------------------ keep-awake

/// Wakes the display and keeps it from idling off while a session runs (a dark
/// display delivers no frames). Released on drop.
struct KeepAwake(Vec<u32>);

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOPMAssertionCreateWithName(
        kind: &CFString,
        level: u32,
        name: &CFString,
        id: *mut u32,
    ) -> i32;
    fn IOPMAssertionDeclareUserActivity(name: &CFString, kind: u32, id: *mut u32) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

impl KeepAwake {
    fn new() -> Self {
        const LEVEL_ON: u32 = 255;
        const USER_ACTIVE_LOCAL: u32 = 0;
        let name = CFString::from_static_str("FreedomDesk remote session");
        let kind = CFString::from_static_str("PreventUserIdleDisplaySleep");
        let mut held = Vec::new();
        let mut id = 0;
        // SAFETY: valid CFStrings and out-pointers; ids are only used on success.
        unsafe {
            if IOPMAssertionDeclareUserActivity(&name, USER_ACTIVE_LOCAL, &mut id) == 0 {
                held.push(id);
            }
            if IOPMAssertionCreateWithName(&kind, LEVEL_ON, &name, &mut id) == 0 {
                held.push(id);
            } else {
                log::warn!("fd-capture: cannot keep the display awake; video stops if it sleeps");
            }
        }
        Self(held)
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        for id in self.0.drain(..) {
            // SAFETY: each id came from a successful create and is released once.
            unsafe { IOPMAssertionRelease(id) };
        }
    }
}

// ------------------------------------------------------------ stream output

/// A retained pixel buffer that may move between threads.
struct PixelBuffer(CFRetained<CVPixelBuffer>);
// SAFETY: CVPixelBuffer reference counting is thread-safe, and the pixels are
// only read under a CVPixelBufferLockBaseAddress read lock.
unsafe impl Send for PixelBuffer {}

#[derive(Default)]
struct StreamState {
    latest: Option<PixelBuffer>,
    /// `latest` has not been handed out yet.
    fresh: bool,
    /// The stream ended by itself: (SCStreamErrorCode, explanation).
    stopped: Option<(isize, String)>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<StreamState>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, StreamState> {
        // Plain data: still valid if another thread panicked.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; no Drop impl.
    #[unsafe(super(NSObject))]
    #[name = "FreedomDeskStreamOutput"]
    #[ivars = Arc<Shared>]
    struct StreamOutput;

    // SAFETY: no requirements beyond NSObject's.
    unsafe impl NSObjectProtocol for StreamOutput {}

    // SAFETY: the signature matches the protocol method.
    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(&self, _stream: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind != SCStreamOutputType::Screen {
                return;
            }
            // SAFETY: `sample` is valid for the duration of the callback. Status-only
            // samples (idle, blank, suspended) carry no image.
            let Some(image) = (unsafe { sample.image_buffer() }) else {
                return;
            };
            let shared = self.ivars();
            let mut s = shared.lock();
            s.latest = Some(PixelBuffer(image));
            s.fresh = true;
            shared.changed.notify_all();
        }
    }

    // SAFETY: the signature matches the protocol method.
    unsafe impl SCStreamDelegate for StreamOutput {
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _stream: &SCStream, error: &NSError) {
            let shared = self.ivars();
            shared.lock().stopped = Some(explain(error));
            shared.changed.notify_all();
        }
    }
);

impl StreamOutput {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(shared);
        // SAFETY: plain NSObject init.
        unsafe { msg_send![super(this), init] }
    }
}

fn explain(e: &NSError) -> (isize, String) {
    let code = e.code();
    (
        code,
        mac_util::explain_error(code, &e.localizedDescription().to_string()),
    )
}

/// Wait for a completion handler that reports an optional NSError.
fn wait_done(
    what: &str,
    start: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |err: *mut NSError| {
        // SAFETY: null or a valid NSError for the duration of the callback.
        let _ = tx.send(unsafe { err.as_ref() }.map(explain));
    });
    start(&done);
    match rx.recv_timeout(REPLY_TIMEOUT) {
        Ok(None) => Ok(()),
        Ok(Some((_, why))) => Err(anyhow!("{what}: {why}")),
        Err(_) => bail!("{what}: no answer from macOS within {REPLY_TIMEOUT:?}"),
    }
}

struct SendDisplay(Retained<SCDisplay>);
// SAFETY: SCDisplay is an immutable description of a display.
unsafe impl Send for SendDisplay {}

/// The ScreenCaptureKit object for display `id`.
fn find_display(id: u32) -> anyhow::Result<Retained<SCDisplay>> {
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
        // SAFETY: null or valid objects for the duration of the callback.
        let answer = match unsafe { (content.as_ref(), err.as_ref()) } {
            (Some(c), _) => {
                // SAFETY: plain property reads.
                let found = unsafe { c.displays() }
                    .to_vec()
                    .into_iter()
                    .find(|d| unsafe { d.displayID() } == id);
                Ok(found.map(SendDisplay))
            }
            (None, Some(e)) => Err(explain(e).1),
            (None, None) => Err("no answer".to_string()),
        };
        let _ = tx.send(answer);
    });
    // SAFETY: the handler matches the expected signature and owns its captures.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&done) };
    match rx.recv_timeout(REPLY_TIMEOUT) {
        Ok(Ok(Some(d))) => Ok(d.0),
        Ok(Ok(None)) => bail!(
            "this Mac has no active display to capture (connect a monitor or a dummy display plug, or wake it)"
        ),
        Ok(Err(why)) => bail!("listing displays: {why}"),
        Err(_) => bail!(
            "listing displays: no answer from macOS within {REPLY_TIMEOUT:?} \
             (is a Screen Recording prompt waiting on this Mac?)"
        ),
    }
}

/// `None` while macOS has no mode for the main display (it is being switched).
fn main_display_geometry() -> Option<Geometry> {
    let display = CGMainDisplayID();
    let r = CGDisplayBounds(display);
    let mode = CGDisplayCopyDisplayMode(display)?;
    let (px, pt) = (
        CGDisplayMode::pixel_width(Some(&mode)),
        CGDisplayMode::width(Some(&mode)),
    );
    Some(Geometry {
        display,
        origin: (r.origin.x, r.origin.y),
        points: (r.size.width, r.size.height),
        scale: if px > 0 && pt > 0 {
            px as f64 / pt as f64
        } else {
            1.0
        },
    })
}

/// CoreGraphics refreshes its display data through a run loop, which this
/// process does not have; ScreenCaptureKit asks the system each time. Say so in
/// the log if they disagree: pointer positions would then be off.
fn cross_check(g: &Geometry, d: &SCDisplay) {
    // SAFETY: plain property read.
    let f = unsafe { d.frame() };
    let (o, s) = (f.origin, f.size);
    if (o.x, o.y) != g.origin || (s.width, s.height) != g.points {
        log::warn!(
            "fd-capture: display data may be stale: CoreGraphics says {:?} at {:?} points, ScreenCaptureKit {}x{} at ({}, {})",
            g.points, g.origin, s.width, s.height, o.x, o.y
        );
    }
}

// ------------------------------------------------------------ frame access

/// A pixel buffer locked for reading; unlocked on drop.
struct LockedFrame(PixelBuffer);

impl LockedFrame {
    fn new(b: PixelBuffer) -> anyhow::Result<Self> {
        // SAFETY: valid buffer; balanced by the unlock in Drop.
        let r = unsafe { CVPixelBufferLockBaseAddress(&b.0, CVPixelBufferLockFlags::ReadOnly) };
        if r != kCVReturnSuccess {
            bail!("CVPixelBufferLockBaseAddress failed ({r})");
        }
        Ok(Self(b))
    }

    fn view(&self) -> anyhow::Result<FrameRef<'_>> {
        let b = &self.0 .0;
        let (width, height) = (CVPixelBufferGetWidth(b), CVPixelBufferGetHeight(b));
        let stride = CVPixelBufferGetBytesPerRow(b);
        let base = CVPixelBufferGetBaseAddress(b).cast::<u8>().cast_const();
        let format = CVPixelBufferGetPixelFormatType(b);
        if base.is_null() || stride < width * 4 || format != kCVPixelFormatType_32BGRA {
            bail!(
                "unexpected capture buffer: {width}x{height}, stride {stride}, format {format:#x}"
            );
        }
        Ok(FrameRef {
            width: width as u32,
            height: height as u32,
            stride,
            // SAFETY: the buffer is locked and retained by `self`, which the
            // returned borrow keeps alive; it spans stride * height bytes.
            data: unsafe { std::slice::from_raw_parts(base, stride * height) },
        })
    }
}

impl Drop for LockedFrame {
    fn drop(&mut self) {
        // SAFETY: balances the lock taken in `new`, with the same flags.
        unsafe { CVPixelBufferUnlockBaseAddress(&self.0 .0, CVPixelBufferLockFlags::ReadOnly) };
    }
}

// ------------------------------------------------------------ capturer

pub struct MacCapturer {
    stream: Retained<SCStream>,
    config: Retained<SCStreamConfiguration>,
    output: Retained<StreamOutput>,
    queue: DispatchRetained<DispatchQueue>,
    shared: Arc<Shared>,
    /// When the first frame arrived.
    opened: Instant,
    geometry: Geometry,
    geometry_checked: Instant,
    /// Size of the delivered frames.
    size: (u32, u32),
    /// The frame last handed out.
    current: Option<LockedFrame>,
    /// Owned copy for `capture()`.
    copy: Frame,
    draw_cursor: bool,
    shape_checked: Option<Instant>,
    shape_serial: u32,
    shape_hash: Option<u64>,
    _awake: KeepAwake,
}

// SAFETY: the ScreenCaptureKit objects have no thread affinity (their callbacks
// arrive on our own dispatch queue), and the capturer is only used through
// `&mut self`, by one thread at a time.
unsafe impl Send for MacCapturer {}

impl MacCapturer {
    pub fn open(opts: &CaptureOptions) -> anyhow::Result<Self> {
        autoreleasepool(|_| Self::open_inner(opts))
    }

    fn open_inner(opts: &CaptureOptions) -> anyhow::Result<Self> {
        if !screen_recording_granted() {
            bail!("{SCREEN_PERMISSION_HELP}");
        }
        let awake = KeepAwake::new();
        // Also initialises CoreGraphics: without any CG call first,
        // ScreenCaptureKit aborts in a process that has no NSApplication.
        let geometry = main_display_geometry()
            .context("the main display is not ready (switched off, unplugged or changing mode)")?;
        let display = find_display(geometry.display)?;
        cross_check(&geometry, &display);
        let (nw, nh) = geometry.pixels();
        let size = mac_util::fit_within(nw, nh, opts.max_width, opts.max_height);

        // SAFETY: plain ScreenCaptureKit calls with valid objects; the output
        // object is kept alive in `self` until the stream has stopped.
        let (stream, config, output, queue, shared) = unsafe {
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display,
                &NSArray::<SCWindow>::new(),
            );
            let config = SCStreamConfiguration::new();
            config.setWidth(size.0 as usize);
            config.setHeight(size.1 as usize);
            config.setPixelFormat(kCVPixelFormatType_32BGRA);
            config
                .setMinimumFrameInterval(CMTime::new(1, opts.fps.round().clamp(1.0, 120.0) as i32));
            config.setShowsCursor(opts.draw_cursor);
            // We hold up to two buffers (handed out + newest); leave room for the
            // window server to keep drawing.
            config.setQueueDepth(5);

            let shared = Arc::new(Shared::default());
            let output = StreamOutput::new(shared.clone());
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(ProtocolObject::from_ref(&*output)),
            );
            let queue = DispatchQueue::new("org.freedomdesk.capture", None);
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|e| anyhow!("adding the capture output: {}", explain(&e).1))?;
            (stream, config, output, queue, shared)
        };
        // Built before starting, so that every failure below stops the stream (Drop).
        let mut me = Self {
            stream,
            config,
            output,
            queue,
            shared,
            opened: Instant::now(),
            geometry,
            geometry_checked: Instant::now(),
            size,
            current: None,
            copy: Frame {
                width: 0,
                height: 0,
                stride: 0,
                data: Vec::new(),
            },
            draw_cursor: opts.draw_cursor,
            shape_checked: None,
            shape_serial: 0,
            shape_hash: None,
            _awake: awake,
        };
        wait_done("starting screen capture", |done| {
            // SAFETY: valid stream and handler.
            unsafe { me.stream.startCaptureWithCompletionHandler(Some(done)) }
        })?;
        me.wait_first_frame()?;
        me.opened = Instant::now();
        log::info!(
            "fd-capture: macOS display {} {nw}x{nh} px, captured at {}x{} via ScreenCaptureKit",
            geometry.display,
            size.0,
            size.1
        );
        Ok(me)
    }

    fn wait_first_frame(&self) -> anyhow::Result<()> {
        let (s, timeout) = self
            .shared
            .changed
            .wait_timeout_while(self.shared.lock(), FIRST_FRAME_TIMEOUT, |s| {
                s.latest.is_none() && s.stopped.is_none()
            })
            .unwrap_or_else(|e| e.into_inner());
        if let Some((_, why)) = &s.stopped {
            bail!("screen capture stopped: {why}");
        }
        if timeout.timed_out() {
            bail!(
                "macOS delivered no picture within {FIRST_FRAME_TIMEOUT:?}: \
                 is the display asleep or disconnected?"
            );
        }
        Ok(())
    }

    fn check_geometry(&mut self) -> anyhow::Result<()> {
        if self.geometry_checked.elapsed() < GEOMETRY_EVERY {
            return Ok(());
        }
        self.geometry_checked = Instant::now();
        let Some(now) = main_display_geometry() else {
            return Ok(()); // in the middle of a switch: look again shortly
        };
        if now == self.geometry {
            return Ok(());
        }
        log::info!(
            "fd-capture: display changed: {:?} -> {now:?}",
            self.geometry
        );
        Err(self.reopen(now.pixels()))
    }

    /// "Open a new capturer" (the host loop does that for this error).
    fn reopen(&self, new: (u32, u32)) -> anyhow::Error {
        anyhow::Error::new(ScreenResized {
            old: self.geometry.pixels(),
            new,
        })
    }

    /// Move the newest frame into `self.current`. False: nothing new.
    fn advance(&mut self, force: bool) -> anyhow::Result<bool> {
        self.check_geometry()?;
        let next = {
            let mut s = self.shared.lock();
            if let Some((code, why)) = &s.stopped {
                return Err(match mac_util::after_stop(*code, self.opened.elapsed()) {
                    AfterStop::StoppedByUser => anyhow::Error::new(StoppedByUser),
                    AfterStop::GiveUp => anyhow!("screen capture stopped: {why}"),
                    AfterStop::Reopen => {
                        log::warn!("fd-capture: stream stopped ({why}); reopening");
                        self.reopen(self.geometry.pixels())
                    }
                });
            }
            if !s.fresh {
                None
            } else {
                s.fresh = false;
                s.latest.take()
            }
        };
        if let Some(b) = next {
            self.current = None; // unlock the old one first
            self.current = Some(LockedFrame::new(b)?);
            return Ok(true);
        }
        Ok(force)
    }

    fn view(&self) -> anyhow::Result<FrameRef<'_>> {
        self.current
            .as_ref()
            .context("no frame captured yet")?
            .view()
    }

    fn system_cursor(&self) -> Option<CursorShape> {
        // Deprecated without a replacement for other apps' cursors; returns nil
        // on systems that dropped it, and then we show an arrow.
        #[allow(deprecated)]
        let cursor = NSCursor::currentSystemCursor()?;
        let image = cursor.image();
        let (size, hot) = (image.size(), cursor.hotSpot());
        let scale = self.geometry.captured_scale(self.size);
        let max = f64::from(MAX_CURSOR_SHAPE);
        let px = |v: f64| (v * scale).round().clamp(1.0, max) as usize;
        let (w, h) = (px(size.width), px(size.height));
        // SAFETY: null rect = whole image; no context or hints.
        let cg = unsafe {
            image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None)
        }?;
        let mut rgba = vec![0u8; w * h * 4];
        let space = CGColorSpace::new_device_rgb()?;
        let info = CGImageByteOrderInfo::Order32Big.0 | CGImageAlphaInfo::PremultipliedLast.0;
        // SAFETY: the buffer is w * h * 4 bytes and outlives the context, which
        // is dropped at the end of this block.
        unsafe {
            let ctx = CGBitmapContextCreate(
                rgba.as_mut_ptr().cast(),
                w,
                h,
                8,
                w * 4,
                Some(&space),
                info,
            )?;
            let rect = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: w as f64,
                    height: h as f64,
                },
            };
            CGContext::draw_image(Some(&ctx), rect, Some(&cg));
        }
        mac_util::unpremultiply(&mut rgba);
        let hot_px = |v: f64, n: usize| (v * scale).round().clamp(0.0, (n - 1) as f64) as u32;
        Some(CursorShape {
            width: w as u32,
            height: h as u32,
            xhot: hot_px(hot.x, w),
            yhot: hot_px(hot.y, h),
            rgba,
        })
    }

    /// The cursor image, if it changed since the last call.
    fn new_shape(&mut self) -> Option<CursorShape> {
        if self
            .shape_checked
            .is_some_and(|t| t.elapsed() < SHAPE_EVERY)
        {
            return None;
        }
        self.shape_checked = Some(Instant::now());
        let shape = self
            .system_cursor()
            .unwrap_or_else(|| mac_util::arrow_cursor(self.geometry.captured_scale(self.size)));
        let mut h = DefaultHasher::new();
        (shape.width, shape.height, shape.xhot, shape.yhot).hash(&mut h);
        shape.rgba.hash(&mut h);
        let hash = h.finish();
        if self.shape_hash == Some(hash) {
            return None;
        }
        self.shape_hash = Some(hash);
        self.shape_serial = self.shape_serial.wrapping_add(1);
        Some(shape)
    }
}

impl Capturer for MacCapturer {
    /// Size of the delivered frames: the display's pixels, scaled down to fit
    /// [`CaptureOptions`].
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn capture(&mut self) -> anyhow::Result<&Frame> {
        self.advance(true)?;
        // Not `self.view()`: that would borrow all of `self`, including `copy`.
        let v = self
            .current
            .as_ref()
            .context("no frame captured yet")?
            .view()?;
        self.copy.width = v.width;
        self.copy.height = v.height;
        self.copy.stride = v.stride;
        self.copy.data.clear();
        self.copy.data.extend_from_slice(v.data);
        Ok(&self.copy)
    }

    fn capture_if_changed(&mut self) -> anyhow::Result<Option<FrameRef<'_>>> {
        if self.advance(false)? {
            self.view().map(Some)
        } else {
            Ok(None)
        }
    }

    /// The newest picture. On a static screen that is the last one delivered,
    /// which still is what the screen shows.
    fn capture_ref(&mut self) -> anyhow::Result<FrameRef<'_>> {
        self.advance(true)?;
        self.view()
    }

    fn set_draw_cursor(&mut self, on: bool) {
        if on == self.draw_cursor {
            return;
        }
        self.draw_cursor = on;
        // SAFETY: valid configuration and stream; no completion handler.
        unsafe {
            self.config.setShowsCursor(on);
            self.stream
                .updateConfiguration_completionHandler(&self.config, None);
        }
    }

    fn cursor(&mut self) -> anyhow::Result<Option<CursorInfo>> {
        autoreleasepool(|_| {
            let p = CGEvent::location(CGEvent::new(None).as_deref());
            let (x, y, visible) = self.geometry.captured_pos((p.x, p.y), self.size);
            let shape = self.new_shape();
            Ok(Some(CursorInfo {
                x,
                y,
                visible,
                serial: self.shape_serial,
                shape,
            }))
        })
    }
}

impl Drop for MacCapturer {
    fn drop(&mut self) {
        autoreleasepool(|_| {
            // Wait for the stop, so no callback runs while we are torn down.
            // "Already stopped" is the usual error here and harmless.
            if let Err(e) = wait_done("stopping screen capture", |done| {
                // SAFETY: valid stream and handler.
                unsafe { self.stream.stopCaptureWithCompletionHandler(Some(done)) }
            }) {
                log::debug!("fd-capture: {e:#}");
            }
            // SAFETY: `output` was added for this type in `open`.
            let _ = unsafe {
                self.stream.removeStreamOutput_type_error(
                    ProtocolObject::from_ref(&*self.output),
                    SCStreamOutputType::Screen,
                )
            };
            self.queue.exec_sync(|| {});
        });
    }
}
