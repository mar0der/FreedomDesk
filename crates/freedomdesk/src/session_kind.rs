//! What the host is currently showing: the login screen (greeter), a locked
//! session, or an unlocked desktop. Keys without the `login` scope may not
//! use the first two (SPEC §16, H3).
//!
//! `freedomdesk service` knows the console session's loginctl class and id
//! and passes them to the host (`--console-class`, `--console-session`); a
//! host started by hand uses `$XDG_SESSION_ID` if set. The lock state comes
//! from loginctl's `LockedHint` (set by GNOME's screen shield and others).
//! On macOS both come from the window server's session dictionary.

use crate::authorized::Scopes;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionKind {
    /// GDM (or another display manager) login screen.
    Greeter,
    /// A user session behind its lock screen.
    Locked,
    /// An unlocked user session (or unknown: a host without loginctl).
    Desktop,
}

/// Source of the current session kind (loginctl in production, a mock in tests).
pub trait SessionProbe: Send + Sync {
    fn kind(&self) -> SessionKind;
}

/// May a session with `scopes` see and drive `kind`? Err = user-facing reason.
pub fn login_gate(kind: SessionKind, scopes: Scopes) -> Result<(), &'static str> {
    match kind {
        SessionKind::Desktop => Ok(()),
        _ if scopes.login => Ok(()),
        SessionKind::Greeter => Err("this host is at its login screen, and this key has no 'login' permission"),
        SessionKind::Locked => Err("this host's screen is locked, and this key has no 'login' permission"),
    }
}

/// The probe for this platform. `class` / `session` come from
/// `freedomdesk service` (Linux) and are unused on macOS.
pub fn default_probe(class: Option<String>, session: Option<String>) -> std::sync::Arc<dyn SessionProbe> {
    #[cfg(target_os = "macos")]
    {
        let _ = (class, session);
        std::sync::Arc::new(MacProbe)
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::sync::Arc::new(LoginctlProbe::new(class, session))
    }
}

/// Window-server probe. Anything but this user's own unlocked desktop needs
/// the `login` scope.
#[cfg(target_os = "macos")]
struct MacProbe;

#[cfg(target_os = "macos")]
impl SessionProbe for MacProbe {
    fn kind(&self) -> SessionKind {
        match fd_capture::console_state() {
            fd_capture::ConsoleState::Desktop => SessionKind::Desktop,
            fd_capture::ConsoleState::Locked => SessionKind::Locked,
            fd_capture::ConsoleState::NotOnConsole => SessionKind::Greeter,
        }
    }
}

/// loginctl-backed probe.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub struct LoginctlProbe {
    class: Option<String>,
    session: Option<String>,
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
impl LoginctlProbe {
    pub fn new(class: Option<String>, session: Option<String>) -> LoginctlProbe {
        let session = session.or_else(|| std::env::var("XDG_SESSION_ID").ok()).filter(|s| valid_session_id(s));
        LoginctlProbe { class, session }
    }
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
/// loginctl session ids are short alphanumerics (e.g. "2", "c1").
fn valid_session_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_alphanumeric())
}

impl SessionProbe for LoginctlProbe {
    fn kind(&self) -> SessionKind {
        if self.class.as_deref() == Some("greeter") {
            return SessionKind::Greeter;
        }
        let Some(id) = &self.session else { return SessionKind::Desktop };
        let out = std::process::Command::new("loginctl")
            .args(["show-session", id, "-p", "LockedHint", "-p", "Class"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        match out {
            Ok(o) if o.status.success() => classify(&String::from_utf8_lossy(&o.stdout)),
            // No loginctl / no such session: nothing to protect beyond the desktop.
            _ => SessionKind::Desktop,
        }
    }
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
/// `Key=Value` lines from `loginctl show-session` → kind.
pub fn classify(props: &str) -> SessionKind {
    let get = |k: &str| props.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::trim);
    if get("Class") == Some("greeter") {
        SessionKind::Greeter
    } else if get("LockedHint") == Some("yes") {
        SessionKind::Locked
    } else {
        SessionKind::Desktop
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU8, Ordering};

    /// Test double: the kind can be flipped while a session runs.
    pub struct MockProbe(pub AtomicU8);
    impl MockProbe {
        pub fn new(k: SessionKind) -> MockProbe {
            let m = MockProbe(AtomicU8::new(0));
            m.set(k);
            m
        }
        pub fn set(&self, k: SessionKind) {
            self.0.store(k as u8, Ordering::SeqCst);
        }
    }
    impl SessionProbe for MockProbe {
        fn kind(&self) -> SessionKind {
            match self.0.load(Ordering::SeqCst) {
                0 => SessionKind::Greeter,
                1 => SessionKind::Locked,
                _ => SessionKind::Desktop,
            }
        }
    }

    #[test]
    fn gate_matrix() {
        let no_login = Scopes { view: true, control: true, login: false };
        let login = Scopes::FULL;
        for (kind, scopes, ok) in [
            (SessionKind::Desktop, no_login, true),
            (SessionKind::Desktop, Scopes::VIEW, true),
            (SessionKind::Greeter, no_login, false),
            (SessionKind::Locked, no_login, false),
            (SessionKind::Locked, Scopes::VIEW, false),
            (SessionKind::Greeter, login, true),
            (SessionKind::Locked, login, true),
        ] {
            assert_eq!(login_gate(kind, scopes).is_ok(), ok, "{kind:?} {scopes:?}");
        }
        assert!(login_gate(SessionKind::Greeter, no_login).unwrap_err().contains("login screen"));
        assert!(login_gate(SessionKind::Locked, no_login).unwrap_err().contains("locked"));
    }

    #[test]
    fn mock_probe_flips() {
        let m = MockProbe::new(SessionKind::Desktop);
        assert_eq!(m.kind(), SessionKind::Desktop);
        m.set(SessionKind::Locked);
        assert_eq!(m.kind(), SessionKind::Locked);
    }

    #[test]
    fn loginctl_output() {
        assert_eq!(classify("LockedHint=yes\nClass=user\n"), SessionKind::Locked);
        assert_eq!(classify("LockedHint=no\nClass=user\n"), SessionKind::Desktop);
        assert_eq!(classify("Class=greeter\nLockedHint=no\n"), SessionKind::Greeter);
        assert_eq!(classify(""), SessionKind::Desktop);
        assert_eq!(classify("LockedHintX=yes\n"), SessionKind::Desktop);
    }

    #[test]
    fn greeter_class_from_service_wins_without_loginctl() {
        let p = LoginctlProbe::new(Some("greeter".into()), Some("c1".into()));
        assert_eq!(p.kind(), SessionKind::Greeter);
        let p = LoginctlProbe::new(Some("user".into()), Some("bad id; rm".into()));
        assert!(p.session.is_none(), "unsafe session ids are ignored");
    }
}
