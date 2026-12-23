//! macOS input injection with CGEvent (needs the Accessibility permission).
//!
//! Every event carries explicit modifier flags computed from the keys *we*
//! hold, so the local user's keyboard state never leaks into remote shortcuts.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use fd_proto::{InputEvent, MouseButton};
use objc2_core_foundation::{
    kCFBooleanTrue, CFBoolean, CFDictionary, CFRetained, CFString, CGPoint,
};
use objc2_core_graphics::{
    CGDisplayBounds, CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID,
    CGEventTapLocation, CGEventType, CGMainDisplayID, CGMouseButton, CGScrollEventUnit,
};

use crate::mac_keys::{self, ClickTracker, MacKey, PointRect};
use crate::{InputInjector, Options};

/// Remote can hold at most this many distinct keys at once.
const MAX_HELD_KEYS: usize = 16;
/// How often to re-check that the permission is still granted.
const TRUST_CHECK_EVERY: Duration = Duration::from_secs(5);

/// Modifiers that turn a character into a shortcut.
const SHORTCUT_FLAGS: u64 = mac_keys::FLAG_CONTROL | mac_keys::FLAG_COMMAND | mac_keys::FLAG_OPTION;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    // `Boolean` is an unsigned char.
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: Option<&CFDictionary>) -> u8;
    static kAXTrustedCheckOptionPrompt: &'static CFString;
}

/// May this process post input events (System Settings > Privacy & Security >
/// Accessibility)? Updates live: no restart needed after granting.
pub fn accessibility_granted() -> bool {
    // SAFETY: no arguments; callable from any thread.
    unsafe { AXIsProcessTrusted() != 0 }
}

/// Like [`accessibility_granted`], but also makes macOS show its prompt and
/// list this program in the Accessibility pane if it is not granted yet.
pub fn request_accessibility() -> bool {
    // SAFETY: the statics are constants exported by the frameworks; the
    // dictionary holds the documented key and a CFBoolean.
    unsafe {
        let Some(yes) = kCFBooleanTrue else {
            return accessibility_granted();
        };
        let opts = CFDictionary::<CFString, CFBoolean>::from_slices(
            &[kAXTrustedCheckOptionPrompt],
            &[yes],
        );
        AXIsProcessTrustedWithOptions(Some(opts.as_opaque())) != 0
    }
}

#[derive(Debug, Clone, Copy)]
struct Held {
    key: MacKey,
}

pub struct CgEventInjector {
    source: CFRetained<CGEventSource>,
    opts: Options,
    held: HashMap<u32, Held>,
    buttons: Vec<MouseButton>,
    clicks: ClickTracker,
    /// Where we last put the pointer (global points). Events are posted
    /// asynchronously, so asking the system right after a move can be stale.
    at: CGPoint,
    trusted: bool,
    trust_checked: Instant,
}

// SAFETY: a CGEventSource is an immutable-after-setup CF object without thread
// affinity, and the injector is only used through `&mut self`.
unsafe impl Send for CgEventInjector {}

impl CgEventInjector {
    pub fn open(opts: Options) -> anyhow::Result<Self> {
        if !accessibility_granted() {
            bail!(
                "macOS Accessibility permission is missing, so remote mouse and keyboard input would be dropped. \
                 Allow FreedomDesk in System Settings > Privacy & Security > Accessibility \
                 (run `freedomdesk permissions --request`)"
            );
        }
        let source = CGEventSource::new(CGEventSourceStateID::Private)
            .ok_or_else(|| anyhow!("fd-input: cannot create a CGEventSource"))?;
        // By default macOS ignores the real mouse and keyboard for 0.25 s after
        // each posted event, which would lock the local user out.
        CGEventSource::set_local_events_suppression_interval(Some(&source), 0.0);
        let at = CGEvent::location(CGEvent::new(None).as_deref());
        Ok(Self {
            source,
            opts,
            held: HashMap::new(),
            buttons: Vec::new(),
            clicks: ClickTracker::default(),
            at,
            trusted: true,
            trust_checked: Instant::now(),
        })
    }

    /// False (after one clear log line) while the permission is revoked.
    fn still_trusted(&mut self) -> bool {
        if self.trust_checked.elapsed() >= TRUST_CHECK_EVERY {
            self.trust_checked = Instant::now();
            let now = accessibility_granted();
            if now != self.trusted {
                if now {
                    log::info!("fd-input: Accessibility permission is back; remote input works");
                } else {
                    log::error!(
                        "fd-input: the macOS Accessibility permission was removed; remote input is dropped \
                         until FreedomDesk is allowed again in System Settings > Privacy & Security > Accessibility"
                    );
                }
                self.trusted = now;
            }
        }
        self.trusted
    }

    fn post(event: &CGEvent) {
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
    }

    /// Flags of the modifier keys we hold.
    fn held_flags(&self) -> u64 {
        self.held.values().fold(0, |f, h| match h.key {
            MacKey::Modifier { flags, .. } => f | flags,
            _ => f,
        })
    }

    /// Post a key event; `text` overrides the characters it produces.
    fn key_event(
        &self,
        vk: u16,
        down: bool,
        flags: u64,
        text: Option<char>,
        repeat: bool,
    ) -> anyhow::Result<()> {
        let ev = CGEvent::new_keyboard_event(Some(&self.source), vk, down)
            .ok_or_else(|| anyhow!("fd-input: cannot create a keyboard event"))?;
        CGEvent::set_flags(Some(&ev), CGEventFlags(flags));
        if let Some(ch) = text {
            let mut buf = [0u16; 2];
            let s = ch.encode_utf16(&mut buf);
            // SAFETY: `s` is valid for its length; the call copies it.
            unsafe { CGEvent::keyboard_set_unicode_string(Some(&ev), s.len() as _, s.as_ptr()) };
        }
        if repeat {
            CGEvent::set_integer_value_field(Some(&ev), CGEventField::KeyboardEventAutorepeat, 1);
        }
        Self::post(&ev);
        Ok(())
    }

    fn modifier_event(&self, vk: u16, down: bool) -> anyhow::Result<()> {
        let ev = CGEvent::new_keyboard_event(Some(&self.source), vk, down)
            .ok_or_else(|| anyhow!("fd-input: cannot create a keyboard event"))?;
        CGEvent::set_type(Some(&ev), CGEventType::FlagsChanged);
        CGEvent::set_flags(Some(&ev), CGEventFlags(self.held_flags()));
        Self::post(&ev);
        Ok(())
    }

    fn press_or_release(&self, key: MacKey, down: bool, repeat: bool) -> anyhow::Result<()> {
        let held = self.held_flags();
        match key {
            MacKey::Modifier { vk, .. } => self.modifier_event(vk, down),
            MacKey::Key { vk, flags } => self.key_event(vk, down, held | flags, None, repeat),
            // Key code 0 is the "A" key: with Command held this would be Cmd+A.
            MacKey::Unicode(ch) if held & SHORTCUT_FLAGS != 0 => {
                log::debug!("fd-input: no key for a shortcut with {ch:?}, ignored");
                Ok(())
            }
            MacKey::Unicode(ch) => self.key_event(0, down, held, Some(ch), repeat),
        }
    }

    fn key(&mut self, keysym: u32, down: bool) -> anyhow::Result<()> {
        let keysym = mac_keys::remap_ctrl(keysym, self.opts.ctrl_as_command);
        if !down {
            return match self.held.remove(&keysym) {
                // Removed first: a modifier's release must not carry its own flag.
                Some(h) => self.press_or_release(h.key, false, false),
                None => {
                    log::debug!("fd-input: release of unheld keysym {keysym:#x} ignored");
                    Ok(())
                }
            };
        }
        if let Some(h) = self.held.get(&keysym).copied() {
            return match h.key {
                MacKey::Modifier { .. } => Ok(()),
                key => self.press_or_release(key, true, true),
            };
        }
        let Some(key) = mac_keys::lookup(keysym) else {
            log::debug!("fd-input: keysym {keysym:#x} has no macOS key, ignored");
            return Ok(());
        };
        if self.held.len() >= MAX_HELD_KEYS {
            log::warn!("fd-input: too many held keys, ignoring keysym {keysym:#x}");
            return Ok(());
        }
        // Inserted first: a modifier's press carries its own flag.
        self.held.insert(keysym, Held { key });
        self.press_or_release(key, true, false)
    }

    fn text(&mut self, ch: char) -> anyhow::Result<()> {
        // Shift is already part of the character. Other held modifiers make it a
        // shortcut, and those are resolved from the key code, not the text.
        let shortcut = self.held_flags() & SHORTCUT_FLAGS;
        let (vk, flags, text) = match ch {
            '\n' | '\r' => (36, shortcut, None),
            '\t' => (48, shortcut, None),
            c if c.is_control() => {
                log::debug!("fd-input: ignoring untypeable char {c:?}");
                return Ok(());
            }
            c => match mac_keys::char_key(c) {
                // The real key plus the exact character: right in apps that read
                // key codes and in those that read text, whatever the layout.
                Some((vk, shift)) => {
                    let flags = if shift { mac_keys::FLAG_SHIFT } else { 0 };
                    (vk, flags | shortcut, (shortcut == 0).then_some(c))
                }
                None => (0, 0, Some(c)),
            },
        };
        self.key_event(vk, true, flags, text, false)?;
        self.key_event(vk, false, flags, text, false)
    }

    /// The captured display in global points, read on every move so that
    /// resolution and arrangement changes apply at once.
    fn display() -> PointRect {
        let r = CGDisplayBounds(CGMainDisplayID());
        PointRect {
            x: r.origin.x,
            y: r.origin.y,
            w: r.size.width,
            h: r.size.height,
        }
    }

    fn mouse_event(&self, kind: CGEventType, button: u32, clicks: i64) -> anyhow::Result<()> {
        self.mouse_event_by(kind, button, clicks, (0.0, 0.0))
    }

    fn mouse_event_by(
        &self,
        kind: CGEventType,
        button: u32,
        clicks: i64,
        delta: (f64, f64),
    ) -> anyhow::Result<()> {
        let ev = CGEvent::new_mouse_event(Some(&self.source), kind, self.at, CGMouseButton(button))
            .ok_or_else(|| anyhow!("fd-input: cannot create a mouse event"))?;
        let set = |field, v| CGEvent::set_integer_value_field(Some(&ev), field, v);
        set(CGEventField::MouseEventButtonNumber, i64::from(button));
        set(CGEventField::MouseEventClickState, clicks);
        set(CGEventField::MouseEventDeltaX, delta.0.round() as i64);
        set(CGEventField::MouseEventDeltaY, delta.1.round() as i64);
        CGEvent::set_flags(Some(&ev), CGEventFlags(self.held_flags()));
        Self::post(&ev);
        Ok(())
    }

    fn mouse_move(&mut self, x: u16, y: u16) -> anyhow::Result<()> {
        let (x, y) = mac_keys::norm_to_point(x, y, Self::display());
        let delta = (x - self.at.x, y - self.at.y);
        self.at = CGPoint { x, y };
        // With a button down macOS expects "dragged" events of that button.
        let (kind, button, clicks) = match self.buttons.first() {
            None => (CGEventType::MouseMoved, 0, 0),
            Some(b) => {
                let kind = match b {
                    MouseButton::Left => CGEventType::LeftMouseDragged,
                    MouseButton::Right => CGEventType::RightMouseDragged,
                    _ => CGEventType::OtherMouseDragged,
                };
                (kind, mac_keys::button_number(*b), self.clicks.current())
            }
        };
        self.mouse_event_by(kind, button, clicks, delta)
    }

    fn mouse_button(&mut self, button: MouseButton, down: bool) -> anyhow::Result<()> {
        let held = self.buttons.contains(&button);
        if down == held {
            return Ok(()); // duplicate press / release of an unpressed button
        }
        let clicks = if down {
            self.buttons.push(button);
            self.clicks
                .press(button, (self.at.x, self.at.y), Instant::now())
        } else {
            self.buttons.retain(|b| *b != button);
            self.clicks.current()
        };
        let kind = match (button, down) {
            (MouseButton::Left, true) => CGEventType::LeftMouseDown,
            (MouseButton::Left, false) => CGEventType::LeftMouseUp,
            (MouseButton::Right, true) => CGEventType::RightMouseDown,
            (MouseButton::Right, false) => CGEventType::RightMouseUp,
            (_, true) => CGEventType::OtherMouseDown,
            (_, false) => CGEventType::OtherMouseUp,
        };
        self.mouse_event(kind, mac_keys::button_number(button), clicks)
    }

    fn scroll(&self, dx: i16, dy: i16) -> anyhow::Result<()> {
        let (vertical, horizontal) = mac_keys::scroll_lines(dx, dy);
        if vertical == 0 && horizontal == 0 {
            return Ok(());
        }
        let ev = CGEvent::new_scroll_wheel_event2(
            Some(&self.source),
            CGScrollEventUnit::Line,
            2,
            vertical,
            horizontal,
            0,
        )
        .ok_or_else(|| anyhow!("fd-input: cannot create a scroll event"))?;
        CGEvent::set_flags(Some(&ev), CGEventFlags(self.held_flags()));
        Self::post(&ev);
        Ok(())
    }
}

impl InputInjector for CgEventInjector {
    fn inject(&mut self, ev: &InputEvent) -> anyhow::Result<()> {
        if !self.still_trusted() {
            return Ok(()); // logged once by still_trusted
        }
        match *ev {
            InputEvent::MouseMove { x, y } => self.mouse_move(x, y),
            InputEvent::MouseButton { button, down } => self.mouse_button(button, down),
            InputEvent::Scroll { dx, dy } => self.scroll(dx, dy),
            InputEvent::Key { keysym, down } => self.key(keysym, down),
            InputEvent::Text { ch } => self.text(ch),
        }
    }

    fn release_all(&mut self) -> anyhow::Result<()> {
        // Best effort: try everything even if one step fails, report the first error.
        let mut result = Ok(());
        let mut keysyms: Vec<(u32, Held)> = self.held.drain().collect();
        // Ordinary keys first, then modifiers, as a person would.
        keysyms.sort_by_key(|(_, h)| matches!(h.key, MacKey::Modifier { .. }));
        for (_, h) in keysyms {
            result = result.and(self.press_or_release(h.key, false, false));
        }
        for b in self.buttons.clone() {
            result = result.and(self.mouse_button(b, false));
        }
        result
    }

    /// Nothing to store: positions map onto the display's current bounds in
    /// points, not onto captured pixels.
    fn set_screen_size(&mut self, _width: u32, _height: u32) {}
}

impl Drop for CgEventInjector {
    fn drop(&mut self) {
        if let Err(e) = self.release_all() {
            log::warn!("fd-input: release_all on drop failed: {e:#}");
        }
    }
}
