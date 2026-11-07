//! egui keys → X11 keysyms (the wire key namespace, see fd-proto).

use eframe::egui::{Key, Modifiers};

pub const SHIFT_L: u32 = 0xffe1;
pub const CONTROL_L: u32 = 0xffe3;
pub const ALT_L: u32 = 0xffe9;
pub const SUPER_L: u32 = 0xffeb;

/// Keys that never produce text: always forwarded as key events.
pub fn special(key: Key) -> Option<u32> {
    use Key::*;
    Some(match key {
        ArrowLeft => 0xff51,
        ArrowUp => 0xff52,
        ArrowRight => 0xff53,
        ArrowDown => 0xff54,
        Escape => 0xff1b,
        Tab => 0xff09,
        Backspace => 0xff08,
        Enter => 0xff0d,
        Insert => 0xff63,
        Delete => 0xffff,
        Home => 0xff50,
        End => 0xff57,
        PageUp => 0xff55,
        PageDown => 0xff56,
        F1 => 0xffbe,
        F2 => 0xffbf,
        F3 => 0xffc0,
        F4 => 0xffc1,
        F5 => 0xffc2,
        F6 => 0xffc3,
        F7 => 0xffc4,
        F8 => 0xffc5,
        F9 => 0xffc6,
        F10 => 0xffc7,
        F11 => 0xffc8,
        F12 => 0xffc9,
        _ => return None,
    })
}

/// Text-producing keys. Forwarded as key events only when a shortcut
/// modifier (Ctrl/Alt/Cmd) is held; otherwise the `Text` event types them.
pub fn character(key: Key) -> Option<u32> {
    use Key::*;
    let c = match key {
        A => 'a', B => 'b', C => 'c', D => 'd', E => 'e', F => 'f', G => 'g', H => 'h',
        I => 'i', J => 'j', K => 'k', L => 'l', M => 'm', N => 'n', O => 'o', P => 'p',
        Q => 'q', R => 'r', S => 's', T => 't', U => 'u', V => 'v', W => 'w', X => 'x',
        Y => 'y', Z => 'z',
        Num0 => '0', Num1 => '1', Num2 => '2', Num3 => '3', Num4 => '4',
        Num5 => '5', Num6 => '6', Num7 => '7', Num8 => '8', Num9 => '9',
        Space => ' ', Colon => ':', Comma => ',', Backslash => '\\', Slash => '/',
        Pipe => '|', Questionmark => '?', Exclamationmark => '!', OpenBracket => '[',
        CloseBracket => ']', OpenCurlyBracket => '{', CloseCurlyBracket => '}',
        Backtick => '`', Minus => '-', Period => '.', Plus => '+', Equals => '=',
        Semicolon => ';', Quote => '\'',
        _ => return None,
    };
    Some(c as u32) // ASCII keysyms equal their code points
}

/// Which OS the *viewer* runs on. Passed explicitly so every policy below is
/// testable on any platform.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Platform {
    Mac,
    Windows,
    Other,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Other
        }
    }
}

/// Modifier keys held on the host.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub sup: bool,
}

impl Mods {
    /// What the user holds, as the host should see it for a shortcut or special key.
    /// macOS Cmd acts as Ctrl on the (Linux/Windows) host, so Cmd+C/V/T do what a Mac user expects.
    /// Super isn't reported by egui; the toolbar sends it explicitly.
    pub fn full(m: Modifiers) -> Self {
        Self { shift: m.shift, ctrl: m.ctrl || m.mac_cmd, alt: m.alt, sup: false }
    }

    /// Modifiers to *keep held* on the host between key events. Where Alt (macOS
    /// Option) or Ctrl+Alt (Windows AltGr) is a character-composing modifier, the
    /// host must not see it held, or the composed character arrives as Alt+char.
    /// `dragging`: a mouse button is down, so Alt-drag etc. keep working.
    pub fn idle(p: Platform, m: Modifiers, dragging: bool) -> Self {
        let mut f = Self::full(m);
        if !dragging && composing(p, m) {
            f.alt = false;
            if p == Platform::Windows {
                f.ctrl = false;
            }
        }
        f
    }
}

/// Is the modifier combination one that composes characters on this platform?
fn composing(p: Platform, m: Modifiers) -> bool {
    match p {
        Platform::Mac => m.alt && !m.ctrl && !m.mac_cmd,
        // Windows reports AltGr as Ctrl+Alt.
        Platform::Windows => m.alt && m.ctrl && !m.mac_cmd,
        Platform::Other => false,
    }
}

/// Viewer-only shortcuts are Ctrl+Alt (Control+Option on a Mac) + key/scroll; never forwarded.
/// Windows reports AltGr as Ctrl+Alt, so there the chord is Ctrl+Alt+Shift (AltGr typing must work).
pub fn is_view_hotkey(p: Platform, m: Modifiers) -> bool {
    m.ctrl && m.alt && !m.mac_cmd && (p != Platform::Windows || m.shift)
}

/// May a `Text`/IME-commit string be typed on the host with these modifiers held?
/// Never with Ctrl/Cmd (a shortcut, not typing); Alt alone is a shortcut on
/// Linux/Windows but composes characters on macOS (Option); Ctrl+Alt is AltGr on Windows.
pub fn text_allowed(p: Platform, m: Modifiers) -> bool {
    if m.mac_cmd {
        return false;
    }
    match p {
        Platform::Mac => !m.ctrl,
        Platform::Windows => m.ctrl == m.alt,
        Platform::Other => !m.ctrl && !m.alt,
    }
}

/// What a text-producing key press (letter, digit, punctuation) should do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CharKey {
    /// Nothing: the `Text` event types it (or it is a dead key / composition start).
    Skip,
    /// A shortcut: tap the key with the modifiers held.
    Tap,
    /// Ambiguous (Windows Ctrl+Alt = AltGr or a real shortcut): wait for a
    /// `Text` event this frame; if none arrives, treat as a shortcut.
    Defer,
}

pub fn char_key_plan(p: Platform, m: Modifiers) -> CharKey {
    if !(m.ctrl || m.alt || m.mac_cmd) {
        return CharKey::Skip;
    }
    if composing(p, m) {
        return match p {
            Platform::Windows => CharKey::Defer,
            _ => CharKey::Skip, // Option+key on macOS: composition, incl. dead keys
        };
    }
    CharKey::Tap
}

#[cfg(test)]
mod tests {
    use super::*;

    use Platform::*;
    fn m(shift: bool, ctrl: bool, alt: bool, cmd: bool) -> Modifiers {
        Modifiers { shift, ctrl, alt, mac_cmd: cmd, command: if cmd { true } else { ctrl } }
    }
    const NONE: Modifiers = Modifiers::NONE;

    #[test]
    fn mac_option_composes() {
        let opt = m(false, false, true, false);
        assert!(text_allowed(Mac, opt));
        assert!(text_allowed(Mac, m(true, false, true, false)));
        assert_eq!(char_key_plan(Mac, opt), CharKey::Skip); // Option+e dead key, Option+2 = TM
        assert_eq!(char_key_plan(Mac, m(true, false, true, false)), CharKey::Skip);
        // Host must not see Alt held while Option composes.
        assert!(!Mods::idle(Mac, opt, false).alt);
        assert!(Mods::full(opt).alt); // but special keys (Option+Backspace) still carry it
        assert!(Mods::idle(Mac, opt, true).alt); // Alt-drag
    }

    #[test]
    fn mac_cmd_is_ctrl() {
        let cmd = m(false, false, false, true);
        assert!(!text_allowed(Mac, cmd));
        assert_eq!(char_key_plan(Mac, cmd), CharKey::Tap);
        assert!(Mods::idle(Mac, cmd, false).ctrl);
        let cmd_opt = m(false, false, true, true);
        assert!(!text_allowed(Mac, cmd_opt));
        assert_eq!(char_key_plan(Mac, cmd_opt), CharKey::Tap);
        let ctrl = m(false, true, false, false);
        assert!(!text_allowed(Mac, ctrl));
        assert_eq!(char_key_plan(Mac, ctrl), CharKey::Tap);
    }

    #[test]
    fn windows_altgr() {
        let altgr = m(false, true, true, false);
        assert!(text_allowed(Windows, altgr));
        assert_eq!(char_key_plan(Windows, altgr), CharKey::Defer);
        let i = Mods::idle(Windows, altgr, false);
        assert!(!i.ctrl && !i.alt);
        assert!(Mods::full(altgr).ctrl && Mods::full(altgr).alt);
        // Plain Ctrl and plain Alt stay shortcuts.
        assert!(!text_allowed(Windows, m(false, true, false, false)));
        assert!(!text_allowed(Windows, m(false, false, true, false)));
        assert_eq!(char_key_plan(Windows, m(false, true, false, false)), CharKey::Tap);
        assert_eq!(char_key_plan(Windows, m(false, false, true, false)), CharKey::Tap);
        // Shift+AltGr (e.g. uppercase composed) also composes.
        assert!(text_allowed(Windows, m(true, true, true, false)));
    }

    #[test]
    fn linux_alt_and_ctrl_are_shortcuts() {
        for mm in [m(false, true, false, false), m(false, false, true, false), m(false, true, true, false)] {
            assert!(!text_allowed(Other, mm));
            assert_eq!(char_key_plan(Other, mm), CharKey::Tap);
            assert_eq!(Mods::idle(Other, mm, false), Mods::full(mm));
        }
    }

    #[test]
    fn plain_and_shift_type_text() {
        for p in [Mac, Windows, Other] {
            assert!(text_allowed(p, NONE));
            assert!(text_allowed(p, m(true, false, false, false)));
            assert_eq!(char_key_plan(p, NONE), CharKey::Skip);
            assert_eq!(char_key_plan(p, m(true, false, false, false)), CharKey::Skip);
        }
    }

    #[test]
    fn view_hotkeys() {
        let ca = m(false, true, true, false);
        assert!(is_view_hotkey(Mac, ca)); // Control+Option
        assert!(is_view_hotkey(Other, ca));
        assert!(!is_view_hotkey(Windows, ca)); // that is AltGr
        assert!(is_view_hotkey(Windows, m(true, true, true, false)));
        assert!(!is_view_hotkey(Mac, m(false, true, true, true))); // Cmd involved
        assert!(!is_view_hotkey(Mac, m(false, false, true, false)));
        assert!(!is_view_hotkey(Other, m(false, true, false, false)));
    }

    #[test]
    fn full_maps_cmd_to_ctrl() {
        let f = Mods::full(m(true, false, false, true));
        assert!(f.shift && f.ctrl && !f.alt && !f.sup);
    }
    #[test]
    fn basics() {
        assert_eq!(special(Key::Enter), Some(0xff0d));
        assert_eq!(character(Key::C), Some(0x63));
        assert_eq!(special(Key::C), None);
        assert_eq!(character(Key::Enter), None);
    }
}
