//! Pure helpers for the macOS backend (sizes, cursor pixels, session state).
//! No macOS API calls, so they are compiled for tests on every platform.

use crate::CursorShape;

/// Largest even size with the aspect ratio of `w`x`h` inside `max_w`x`max_h`.
/// Never enlarges; at least 2x2.
pub fn fit_within(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let (w, h) = (f64::from(w.max(1)), f64::from(h.max(1)));
    let scale = (f64::from(max_w) / w).min(f64::from(max_h) / h).min(1.0);
    let even = |v: f64| ((v.round() as u32) & !1).max(2);
    (even(w * scale), even(h * scale))
}

/// The captured display. A change of any field needs a new stream.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    pub display: u32,
    /// Position and size in global points.
    pub origin: (f64, f64),
    pub points: (f64, f64),
    /// Backing pixels per point (2.0 on Retina).
    pub scale: f64,
}

impl Geometry {
    /// Native size in physical pixels.
    pub fn pixels(&self) -> (u32, u32) {
        let px = |v: f64| (v * self.scale).round().max(0.0) as u32;
        (px(self.points.0), px(self.points.1))
    }

    /// Global point -> captured pixel, and whether it is on this display.
    pub fn captured_pos(&self, p: (f64, f64), captured: (u32, u32)) -> (i32, i32, bool) {
        let axis = |v: f64, origin: f64, size: f64, out: u32| {
            let rel = v - origin;
            let inside = rel >= 0.0 && rel < size;
            let px = if size > 0.0 {
                (rel * f64::from(out) / size).floor()
            } else {
                0.0
            };
            (px as i32, inside)
        };
        let (x, in_x) = axis(p.0, self.origin.0, self.points.0, captured.0);
        let (y, in_y) = axis(p.1, self.origin.1, self.points.1, captured.1);
        (x, y, in_x && in_y)
    }

    /// Captured pixels per point.
    pub fn captured_scale(&self, captured: (u32, u32)) -> f64 {
        if self.points.0 > 0.0 {
            f64::from(captured.0) / self.points.0
        } else {
            1.0
        }
    }
}

/// Premultiplied RGBA -> straight RGBA, in place.
pub fn unpremultiply(rgba: &mut [u8]) {
    for p in rgba.chunks_exact_mut(4) {
        let a = u32::from(p[3]);
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

/// Plain arrow, for when macOS does not tell us the real cursor image
/// (`NSCursor.currentSystemCursor` is deprecated and may return nil).
pub fn arrow_cursor(scale: f64) -> CursorShape {
    const ART: [&str; 17] = [
        "X           ",
        "XX          ",
        "X.X         ",
        "X..X        ",
        "X...X       ",
        "X....X      ",
        "X.....X     ",
        "X......X    ",
        "X.......X   ",
        "X........X  ",
        "X.....XXXXX ",
        "X..X..X     ",
        "X.X X..X    ",
        "XX  X..X    ",
        "X    X..X   ",
        "     X..X   ",
        "      XX    ",
    ];
    // Whole-number enlargement keeps the outline crisp.
    let k = (scale.round() as usize).clamp(1, 4);
    let (w, h) = (ART[0].len() * k, ART.len() * k);
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = ART[y / k].as_bytes();
        for x in 0..w {
            rgba.extend_from_slice(match row[x / k] {
                b'X' => &[255, 255, 255, 255],
                b'.' => &[0, 0, 0, 255],
                _ => &[0, 0, 0, 0],
            });
        }
    }
    CursorShape {
        width: w as u32,
        height: h as u32,
        xhot: 0,
        yhot: 0,
        rgba,
    }
}

/// What the Mac's login session is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleState {
    Desktop,
    Locked,
    /// Login window, another user's session, or no graphical session at all.
    NotOnConsole,
}

/// From the window server's session dictionary (`None` = key missing). The
/// lock key only exists while locked; a missing console key counts as "not on
/// console", so an unexpected answer never unlocks anything.
pub fn classify_console(on_console: Option<bool>, locked: Option<bool>) -> ConsoleState {
    match (on_console, locked) {
        (Some(true), Some(true)) => ConsoleState::Locked,
        (Some(true), _) => ConsoleState::Desktop,
        _ => ConsoleState::NotOnConsole,
    }
}

/// `SCStreamErrorCode` values we explain.
pub const SC_USER_DECLINED: isize = -3801;
pub const SC_USER_STOPPED: isize = -3817;

pub const SCREEN_PERMISSION_HELP: &str = "macOS Screen Recording permission is missing. \
     Allow FreedomDesk in System Settings > Privacy & Security > Screen & System Audio Recording, \
     then restart the host (run `freedomdesk permissions --request`)";

/// What to do when ScreenCaptureKit ended a stream by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterStop {
    /// The person at the Mac clicked "stop sharing": respect it.
    StoppedByUser,
    /// Permission gone, or the stream dies as soon as it starts: end the session.
    GiveUp,
    /// Display unplugged, window server restart …: open a new stream.
    Reopen,
}

pub fn after_stop(code: isize, lived: std::time::Duration) -> AfterStop {
    match code {
        SC_USER_STOPPED => AfterStop::StoppedByUser,
        SC_USER_DECLINED => AfterStop::GiveUp,
        _ if lived < std::time::Duration::from_secs(3) => AfterStop::GiveUp,
        _ => AfterStop::Reopen,
    }
}

/// Actionable text for a ScreenCaptureKit error.
pub fn explain_error(code: isize, description: &str) -> String {
    match code {
        SC_USER_DECLINED => SCREEN_PERMISSION_HELP.to_string(),
        _ => format!("ScreenCaptureKit error {code}: {description}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_common_macs() {
        // MacBook Air M1 at its default 1440x900@2x; 4K monitor; 1080p monitor.
        assert_eq!(fit_within(2880, 1800, 1920, 1080), (1728, 1080));
        assert_eq!(fit_within(3840, 2160, 1920, 1080), (1920, 1080));
        assert_eq!(fit_within(1920, 1080, 1920, 1080), (1920, 1080));
        // Never enlarged; odd sizes become even.
        assert_eq!(fit_within(1279, 719, 1920, 1080), (1278, 718));
        // Raised limits give native Retina pixels.
        assert_eq!(fit_within(2880, 1800, 4096, 4096), (2880, 1800));
        assert_eq!(fit_within(1080, 1920, 1920, 1080), (608, 1080));
        for (w, h, mw, mh) in [(0, 0, 0, 0), (1, 1, 1, 1), (u32::MAX, 1, 64, 64)] {
            let (a, b) = fit_within(w, h, mw, mh);
            assert!(a >= 2 && b >= 2 && a % 2 == 0 && b % 2 == 0);
        }
    }

    fn retina() -> Geometry {
        Geometry {
            display: 1,
            origin: (0.0, 0.0),
            points: (1440.0, 900.0),
            scale: 2.0,
        }
    }

    #[test]
    fn cursor_position_in_captured_pixels() {
        let g = retina();
        assert_eq!(g.pixels(), (2880, 1800));
        let cap = (1728, 1080); // 1.2 captured pixels per point
        assert!((g.captured_scale(cap) - 1.2).abs() < 1e-9);
        assert_eq!(g.captured_pos((0.0, 0.0), cap), (0, 0, true));
        assert_eq!(g.captured_pos((720.0, 450.0), cap), (864, 540, true));
        assert_eq!(g.captured_pos((1439.0, 899.0), cap), (1726, 1078, true));
        // On another display to the right / left.
        assert!(!g.captured_pos((1440.0, 10.0), cap).2);
        assert!(!g.captured_pos((-1.0, 10.0), cap).2);
        let left = Geometry {
            origin: (-1920.0, 0.0),
            points: (1920.0, 1080.0),
            scale: 1.0,
            display: 2,
        };
        assert_eq!(
            left.captured_pos((-960.0, 540.0), (1920, 1080)),
            (960, 540, true)
        );
    }

    #[test]
    fn unpremultiplies() {
        let mut p = vec![64, 32, 0, 128, 9, 9, 9, 255, 0, 0, 0, 0];
        unpremultiply(&mut p);
        assert_eq!(p, [128, 64, 0, 128, 9, 9, 9, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn arrow_is_valid_at_every_scale() {
        for scale in [0.0, 1.0, 1.2, 2.0, 99.0, f64::NAN] {
            let c = arrow_cursor(scale);
            assert_eq!(c.rgba.len(), (c.width * c.height * 4) as usize);
            assert!(c.width <= crate::MAX_CURSOR_SHAPE && c.height <= crate::MAX_CURSOR_SHAPE);
            assert_eq!(&c.rgba[..4], &[255; 4], "tip is the hotspot");
        }
        assert_eq!(arrow_cursor(2.0).width, 24);
    }

    #[test]
    fn console_state_fails_closed() {
        use ConsoleState::*;
        for (on, locked, want) in [
            (Some(true), None, Desktop),
            (Some(true), Some(false), Desktop),
            (Some(true), Some(true), Locked),
            (Some(false), None, NotOnConsole),
            (Some(false), Some(true), NotOnConsole),
            (None, None, NotOnConsole),
        ] {
            assert_eq!(classify_console(on, locked), want, "{on:?} {locked:?}");
        }
    }

    #[test]
    fn stopped_streams() {
        use std::time::Duration;
        let long = Duration::from_secs(60);
        assert_eq!(after_stop(SC_USER_STOPPED, long), AfterStop::StoppedByUser);
        assert_eq!(after_stop(SC_USER_DECLINED, long), AfterStop::GiveUp);
        assert_eq!(after_stop(-3821, long), AfterStop::Reopen);
        assert_eq!(
            after_stop(-3821, Duration::from_millis(200)),
            AfterStop::GiveUp,
            "no reopen loop"
        );
    }

    #[test]
    fn errors_say_what_to_do() {
        assert!(explain_error(SC_USER_DECLINED, "x").contains("System Settings"));
        assert_eq!(
            explain_error(-3811, "internal"),
            "ScreenCaptureKit error -3811: internal"
        );
    }
}
