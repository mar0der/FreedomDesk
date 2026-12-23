//! Pure macOS input logic: X11 keysym -> virtual key code, modifier flags,
//! pointer mapping and click counting. No macOS API calls, so it is compiled
//! for tests on every platform.

use std::time::{Duration, Instant};

use fd_proto::MouseButton;

use crate::keysym::keysym_to_char;

/// `CGEventFlags` bits (IOKit `IOLLEvent.h`): the generic mask plus the
/// left/right device bit, which some apps (VMs, remote desktops) look at.
pub const FLAG_SHIFT: u64 = 0x0002_0000;
pub const FLAG_CONTROL: u64 = 0x0004_0000;
pub const FLAG_OPTION: u64 = 0x0008_0000;
pub const FLAG_COMMAND: u64 = 0x0010_0000;
pub const FLAG_NUMPAD: u64 = 0x0020_0000;
pub const FLAG_FN: u64 = 0x0080_0000;

const DEV_LCTL: u64 = 0x0001;
const DEV_LSHIFT: u64 = 0x0002;
const DEV_RSHIFT: u64 = 0x0004;
const DEV_LCMD: u64 = 0x0008;
const DEV_RCMD: u64 = 0x0010;
const DEV_LALT: u64 = 0x0020;
const DEV_RALT: u64 = 0x0040;
const DEV_RCTL: u64 = 0x2000;

const XK_CONTROL_L: u32 = 0xffe3;
const XK_SUPER_L: u32 = 0xffeb;

/// How to press a keysym on a Mac.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacKey {
    /// A modifier key: `flags` are set on every event while it is held.
    Modifier { vk: u16, flags: u64 },
    /// An ordinary key: `flags` are added to the held modifiers' flags.
    Key { vk: u16, flags: u64 },
    /// Not on a US keyboard: only typeable as a Unicode string.
    Unicode(char),
}

/// Translate a wire keysym. `None`: no macOS equivalent (ignored).
///
/// Character keys use US (ANSI) positions. Text goes through Unicode strings
/// and is layout-independent; only shortcuts depend on this. Asking the active
/// layout instead needs the Text Input Source API, which aborts off the main
/// thread.
pub fn lookup(keysym: u32) -> Option<MacKey> {
    if let Some((vk, flags)) = modifier(keysym) {
        return Some(MacKey::Modifier { vk, flags });
    }
    if let Some((vk, flags)) = special(keysym) {
        return Some(MacKey::Key { vk, flags });
    }
    let ch = keysym_to_char(keysym)?;
    Some(match char_key(ch) {
        Some((vk, shift)) => MacKey::Key {
            vk,
            flags: if shift { FLAG_SHIFT | DEV_LSHIFT } else { 0 },
        },
        None => MacKey::Unicode(ch),
    })
}

fn modifier(keysym: u32) -> Option<(u16, u64)> {
    Some(match keysym {
        0xffe1 => (56, FLAG_SHIFT | DEV_LSHIFT),
        0xffe2 => (60, FLAG_SHIFT | DEV_RSHIFT),
        XK_CONTROL_L => (59, FLAG_CONTROL | DEV_LCTL),
        0xffe4 => (62, FLAG_CONTROL | DEV_RCTL),
        0xffe9 => (58, FLAG_OPTION | DEV_LALT),
        0xffea => (61, FLAG_OPTION | DEV_RALT),
        // Super and Meta are both the Command key.
        XK_SUPER_L | 0xffe7 => (55, FLAG_COMMAND | DEV_LCMD),
        0xffec | 0xffe8 => (54, FLAG_COMMAND | DEV_RCMD),
        _ => return None,
    })
}

fn special(keysym: u32) -> Option<(u16, u64)> {
    /// Virtual key codes of F1..F20.
    const F: [u16; 20] = [
        122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
    ];
    /// Keypad 0..9.
    const KP: [u16; 10] = [82, 83, 84, 85, 86, 87, 88, 89, 91, 92];
    const ARROW: u64 = FLAG_NUMPAD | FLAG_FN;
    Some(match keysym {
        0xff08 => (51, 0),           // BackSpace
        0xff09 => (48, 0),           // Tab
        0xff0d => (36, 0),           // Return
        0xff1b => (53, 0),           // Escape
        0xffff => (117, FLAG_FN),    // Delete (forward)
        0xff63 => (114, FLAG_FN),    // Insert = Help
        0xff50 => (115, FLAG_FN),    // Home
        0xff57 => (119, FLAG_FN),    // End
        0xff55 => (116, FLAG_FN),    // Page Up
        0xff56 => (121, FLAG_FN),    // Page Down
        0xff51 => (123, ARROW),      // Left
        0xff52 => (126, ARROW),      // Up
        0xff53 => (124, ARROW),      // Right
        0xff54 => (125, ARROW),      // Down
        0xff61 => (105, FLAG_FN),    // Print = F13
        0xff67 => (110, FLAG_FN),    // Menu = contextual menu
        0xff7f => (71, FLAG_NUMPAD), // Num Lock = Clear
        0xff8d => (76, FLAG_NUMPAD), // Keypad Enter
        0xffaa => (67, FLAG_NUMPAD), // *
        0xffab => (69, FLAG_NUMPAD), // +
        0xffad => (78, FLAG_NUMPAD), // -
        0xffae => (65, FLAG_NUMPAD), // .
        0xffaf => (75, FLAG_NUMPAD), // /
        0xffbd => (81, FLAG_NUMPAD), // =
        0xffb0..=0xffb9 => (KP[(keysym - 0xffb0) as usize], FLAG_NUMPAD),
        0xffbe..=0xffd1 => (F[(keysym - 0xffbe) as usize], FLAG_FN),
        _ => return None,
    })
}

/// US ANSI key (virtual key code, needs Shift) producing an ASCII character.
pub fn char_key(ch: char) -> Option<(u16, bool)> {
    const PLAIN: &[(char, u16)] = &[
        ('a', 0),
        ('s', 1),
        ('d', 2),
        ('f', 3),
        ('h', 4),
        ('g', 5),
        ('z', 6),
        ('x', 7),
        ('c', 8),
        ('v', 9),
        ('b', 11),
        ('q', 12),
        ('w', 13),
        ('e', 14),
        ('r', 15),
        ('y', 16),
        ('t', 17),
        ('1', 18),
        ('2', 19),
        ('3', 20),
        ('4', 21),
        ('6', 22),
        ('5', 23),
        ('=', 24),
        ('9', 25),
        ('7', 26),
        ('-', 27),
        ('8', 28),
        ('0', 29),
        (']', 30),
        ('o', 31),
        ('u', 32),
        ('[', 33),
        ('i', 34),
        ('p', 35),
        ('l', 37),
        ('j', 38),
        ('\'', 39),
        ('k', 40),
        (';', 41),
        ('\\', 42),
        (',', 43),
        ('/', 44),
        ('n', 45),
        ('m', 46),
        ('.', 47),
        (' ', 49),
        ('`', 50),
    ];
    const SHIFTED: &str = "!1@2#3$4%5^6&7*8(9)0_-+={[}]|\\:;\"'<,>.?/~`";
    let plain = |c: char| PLAIN.iter().find(|(p, _)| *p == c).map(|(_, vk)| *vk);
    if let Some(vk) = plain(ch) {
        return Some((vk, false));
    }
    if ch.is_ascii_uppercase() {
        return plain(ch.to_ascii_lowercase()).map(|vk| (vk, true));
    }
    let mut pairs = SHIFTED.chars();
    while let (Some(s), Some(base)) = (pairs.next(), pairs.next()) {
        if s == ch {
            return plain(base).map(|vk| (vk, true));
        }
    }
    None
}

/// With `--ctrl-as-command`, the viewer's (left) Ctrl presses Command. Viewers
/// already turn a Mac keyboard's Cmd into Ctrl, so this makes Cmd+C / Ctrl+C
/// mean "copy" on a Mac host. Right Ctrl stays Control.
pub fn remap_ctrl(keysym: u32, ctrl_as_command: bool) -> u32 {
    if ctrl_as_command && keysym == XK_CONTROL_L {
        XK_SUPER_L
    } else {
        keysym
    }
}

/// A display's rectangle in global (point) coordinates, top-left origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Normalised 0..=65535 pointer position -> global point. CGEvent works in
/// points, so the Retina scale and the captured size do not matter here. The
/// far edge maps to the last point, not one past it (which would be off-screen
/// or on the neighbouring display).
pub fn norm_to_point(x: u16, y: u16, r: PointRect) -> (f64, f64) {
    let axis = |v: u16, origin: f64, size: f64| {
        origin + f64::from(v) / f64::from(u16::MAX) * (size - 1.0).max(0.0)
    };
    (axis(x, r.x, r.w), axis(y, r.y, r.h))
}

/// CGMouseButton number.
pub fn button_number(b: MouseButton) -> u32 {
    match b {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
    }
}

/// Lines per wheel notch, about what three X11 wheel clicks' worth of lines is.
const LINES_PER_NOTCH: i32 = 3;

/// (vertical, horizontal) line deltas for `CGEventCreateScrollWheelEvent2`.
/// The wire has positive = up / right; CGEvent has positive = up / *left*.
pub fn scroll_lines(dx: i16, dy: i16) -> (i32, i32) {
    let max = crate::keysym::MAX_SCROLL_NOTCHES as i32;
    let lines = |v: i16| i32::from(v).clamp(-max, max) * LINES_PER_NOTCH;
    (lines(dy), -lines(dx))
}

/// Counts consecutive clicks. macOS takes the double/triple-click count from
/// the event itself; it does not derive it from timing for posted events.
#[derive(Debug, Default)]
pub struct ClickTracker {
    last: Option<(MouseButton, Instant, (f64, f64))>,
    count: i64,
}

/// macOS default double-click interval.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
/// Movement (points) that still counts as the same spot.
const CLICK_SLOP: f64 = 4.0;

impl ClickTracker {
    /// A button went down: returns the click count for the event.
    pub fn press(&mut self, button: MouseButton, at: (f64, f64), now: Instant) -> i64 {
        let again = self.last.is_some_and(|(b, t, p)| {
            b == button
                && now.saturating_duration_since(t) <= DOUBLE_CLICK
                && (p.0 - at.0).abs() <= CLICK_SLOP
                && (p.1 - at.1).abs() <= CLICK_SLOP
        });
        self.count = if again { self.count + 1 } else { 1 };
        self.last = Some((button, now, at));
        self.count
    }

    /// Click count to put on the matching release and on drags.
    pub fn current(&self) -> i64 {
        self.count.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(vk: u16, flags: u64) -> Option<MacKey> {
        Some(MacKey::Key { vk, flags })
    }

    #[test]
    fn modifiers() {
        for (ks, vk, generic) in [
            (0xffe1, 56, FLAG_SHIFT),
            (0xffe2, 60, FLAG_SHIFT),
            (0xffe3, 59, FLAG_CONTROL),
            (0xffe4, 62, FLAG_CONTROL),
            (0xffe9, 58, FLAG_OPTION),
            (0xffea, 61, FLAG_OPTION),
            (0xffeb, 55, FLAG_COMMAND),
            (0xffec, 54, FLAG_COMMAND),
        ] {
            let Some(MacKey::Modifier { vk: got, flags }) = lookup(ks) else {
                panic!("{ks:#x} is not a modifier");
            };
            assert_eq!((got, flags & 0xffff_0000), (vk, generic), "{ks:#x}");
            assert_eq!((flags & 0xffff).count_ones(), 1, "{ks:#x} device bit");
        }
    }

    #[test]
    fn navigation_and_function_keys() {
        assert_eq!(lookup(0xff0d), key(36, 0));
        assert_eq!(lookup(0xff08), key(51, 0));
        assert_eq!(lookup(0xffff), key(117, FLAG_FN));
        assert_eq!(lookup(0xff51), key(123, FLAG_FN | FLAG_NUMPAD));
        assert_eq!(lookup(0xffbe), key(122, FLAG_FN)); // F1
        assert_eq!(lookup(0xffc9), key(111, FLAG_FN)); // F12
        assert_eq!(lookup(0xffd1), key(90, FLAG_FN)); // F20
        assert_eq!(lookup(0xffb8), key(91, FLAG_NUMPAD)); // keypad 8
        assert_eq!(lookup(0xffb9), key(92, FLAG_NUMPAD));
    }

    /// Everything the viewer's key map and the agent's named keys can send.
    #[test]
    fn every_key_a_viewer_sends_is_mapped() {
        let specials = [
            0xff51, 0xff52, 0xff53, 0xff54, 0xff1b, 0xff09, 0xff08, 0xff0d, 0xff63, 0xffff, 0xff50,
            0xff57, 0xff55, 0xff56, 0xff61, 0xffe1, 0xffe3, 0xffe9, 0xffeb,
        ];
        for ks in specials.into_iter().chain(0xffbe..=0xffc9) {
            assert!(lookup(ks).is_some(), "{ks:#x}");
        }
    }

    #[test]
    fn all_printable_ascii_has_a_unique_key() {
        let mut seen = std::collections::HashSet::new();
        for c in 0x20u8..=0x7e {
            let k = char_key(c as char).unwrap_or_else(|| panic!("{:?}", c as char));
            assert!(seen.insert(k), "{:?} shares a key", c as char);
        }
        assert_eq!(char_key('c'), Some((8, false)));
        assert_eq!(char_key('C'), Some((8, true)));
        assert_eq!(char_key('?'), Some((44, true)));
        assert_eq!(char_key('|'), Some((42, true)));
        assert_eq!(char_key('"'), Some((39, true)));
    }

    #[test]
    fn other_characters_are_unicode() {
        assert_eq!(lookup(0x0100_0416), Some(MacKey::Unicode('Ж')));
        assert_eq!(lookup(0x6d6), Some(MacKey::Unicode('ж'))); // legacy Cyrillic
        assert_eq!(lookup(0xe9), Some(MacKey::Unicode('é')));
        assert_eq!(lookup(0x0101_f600), Some(MacKey::Unicode('😀')));
    }

    #[test]
    fn unknown_keysyms_are_ignored() {
        // None, Caps Lock (posted events cannot toggle it), VT switch, vendor keys.
        for ks in [0, 0xffe5, 0xfe03, 0x1008_fe01, 0x1008_ff13, u32::MAX] {
            assert_eq!(lookup(ks), None, "{ks:#x}");
        }
    }

    #[test]
    fn ctrl_remap() {
        assert_eq!(remap_ctrl(XK_CONTROL_L, false), XK_CONTROL_L);
        assert_eq!(remap_ctrl(XK_CONTROL_L, true), XK_SUPER_L);
        assert_eq!(remap_ctrl(0xffe4, true), 0xffe4, "right Ctrl stays Control");
        assert_eq!(remap_ctrl(0x63, true), 0x63);
    }

    #[test]
    fn pointer_mapping_uses_points() {
        // A 2880x1800 Retina panel is 1440x900 points.
        let r = PointRect {
            x: 0.0,
            y: 0.0,
            w: 1440.0,
            h: 900.0,
        };
        assert_eq!(norm_to_point(0, 0, r), (0.0, 0.0));
        assert_eq!(norm_to_point(u16::MAX, u16::MAX, r), (1439.0, 899.0));
        let (x, y) = norm_to_point(32768, 32768, r);
        assert!((x - 719.5).abs() < 0.1 && (y - 449.5).abs() < 0.1);
        // A display left of / above the origin.
        let r = PointRect {
            x: -1920.0,
            y: -200.0,
            w: 1920.0,
            h: 1080.0,
        };
        assert_eq!(norm_to_point(0, 0, r), (-1920.0, -200.0));
        assert_eq!(norm_to_point(u16::MAX, u16::MAX, r), (-1.0, 879.0));
        // Degenerate size: stays at the origin.
        let r = PointRect {
            x: 5.0,
            y: 6.0,
            w: 0.0,
            h: 0.0,
        };
        assert_eq!(norm_to_point(u16::MAX, 9, r), (5.0, 6.0));
    }

    #[test]
    fn scrolling() {
        assert_eq!(scroll_lines(0, 1), (3, 0));
        assert_eq!(scroll_lines(0, -2), (-6, 0));
        assert_eq!(scroll_lines(1, 0), (0, -3), "wire right = CGEvent negative");
        assert_eq!(scroll_lines(i16::MIN, i16::MAX), (60, 60));
    }

    #[test]
    fn buttons() {
        use MouseButton::*;
        assert_eq!(
            [Left, Right, Middle, Back, Forward].map(button_number),
            [0, 1, 2, 3, 4]
        );
    }

    #[test]
    fn click_counting() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut c = ClickTracker::default();
        assert_eq!(c.current(), 1);
        assert_eq!(c.press(MouseButton::Left, (10.0, 10.0), ms(0)), 1);
        assert_eq!(c.press(MouseButton::Left, (11.0, 9.0), ms(200)), 2);
        assert_eq!(c.current(), 2);
        assert_eq!(c.press(MouseButton::Left, (11.0, 9.0), ms(400)), 3);
        assert_eq!(c.press(MouseButton::Left, (11.0, 9.0), ms(1000)), 1, "slow");
        assert_eq!(c.press(MouseButton::Left, (40.0, 9.0), ms(1100)), 1, "far");
        assert_eq!(c.press(MouseButton::Right, (40.0, 9.0), ms(1150)), 1);
    }
}
