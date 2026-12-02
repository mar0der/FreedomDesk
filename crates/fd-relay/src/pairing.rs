//! Session pairing tokens (relay never holds long-term device keys).

use anyhow::{bail, Result};
use fd_relay_proto::{Role, MAX_SESSION_ID, MAX_TOKEN};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::sync::RwLock;

#[derive(Clone, Debug)]
struct SessionTokens {
    host: String,
    viewer: String,
}

/// In-memory pairing table, optionally loaded from a simple file.
#[derive(Default)]
pub struct PairingTable {
    inner: RwLock<HashMap<String, SessionTokens>>,
}

impl PairingTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.read().unwrap().is_empty()
    }

    /// Lines: `session_id host_token viewer_token` (whitespace-separated, # comments).
    pub fn load_file(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)?.permissions().mode();
            if mode & 0o077 != 0 {
                log::warn!("pairing file {} is readable by other users (mode {:o}); run chmod 600", path.display(), mode & 0o777);
            }
        }
        let text = std::fs::read_to_string(path)?;
        let t = Self::new();
        for (i, line) in text.lines().enumerate() {
            // `#` starts a comment at the line start or after whitespace only,
            // so tokens may contain `#`.
            let line = strip_comment(line).trim();
            if line.is_empty() {
                continue;
            }
            let mut it = line.split_whitespace();
            let (Some(session), Some(host), Some(viewer)) = (it.next(), it.next(), it.next()) else {
                bail!("pairing file line {}: expected three fields", i + 1);
            };
            t.insert(session, host, viewer)?;
        }
        Ok(t)
    }

    pub fn insert(&self, session_id: &str, host_token: &str, viewer_token: &str) -> Result<()> {
        validate_id(session_id)?;
        validate_token(host_token)?;
        validate_token(viewer_token)?;
        self.inner
            .write()
            .unwrap()
            .insert(session_id.to_string(), SessionTokens { host: host_token.to_string(), viewer: viewer_token.to_string() });
        Ok(())
    }

    pub fn check(&self, session_id: &str, role: Role, token: &str) -> bool {
        let guard = self.inner.read().unwrap();
        let Some(s) = guard.get(session_id) else {
            return false;
        };
        validate_token(token).is_ok()
            && match role {
                Role::Host => constant_time_eq(&s.host, token),
                Role::Viewer => constant_time_eq(&s.viewer, token),
            }
    }

    /// Derive a short pairing code display (not secret).
    pub fn session_fingerprint(session_id: &str) -> String {
        let h = Sha256::digest(session_id.as_bytes());
        data_encoding::BASE32_NOPAD.encode(&h[..10])
    }

    /// (session_id, (host_token, viewer_token)).
    pub fn sessions(&self) -> Vec<(String, (String, String))> {
        self.inner
            .read()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), (v.host.clone(), v.viewer.clone())))
            .collect()
    }
}

fn strip_comment(line: &str) -> &str {
    let b = line.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c == b'#' && (i == 0 || b[i - 1].is_ascii_whitespace()) {
            return &line[..i];
        }
    }
    line
}

/// Session ids are short, printable, no whitespace (safe to log).
pub fn valid_session_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_SESSION_ID && s.chars().all(|c| c.is_ascii_graphic())
}

fn validate_id(s: &str) -> Result<()> {
    if !valid_session_id(s) {
        bail!("invalid session id (1-{MAX_SESSION_ID} printable ASCII characters)");
    }
    Ok(())
}

fn validate_token(s: &str) -> Result<()> {
    if s.len() < 8 || s.len() > MAX_TOKEN {
        bail!("invalid token length");
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("invalid token");
    }
    Ok(())
}

/// Compare secrets without leaking their length or the first differing byte:
/// both sides are hashed to 32 bytes, then compared with a full xor fold.
fn constant_time_eq(a: &str, b: &str) -> bool {
    let (ha, hb) = (Sha256::digest(a.as_bytes()), Sha256::digest(b.as_bytes()));
    let diff = ha.iter().zip(hb.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        let t = PairingTable::new();
        t.insert("petar-home", "hosttok12", "viewtok12").unwrap();
        assert!(t.check("petar-home", Role::Host, "hosttok12"));
        assert!(t.check("petar-home", Role::Viewer, "viewtok12"));
        assert!(!t.check("petar-home", Role::Viewer, "hosttok12"));
        assert!(!t.check("petar-home", Role::Host, "hosttok12x"), "longer token");
        assert!(!t.check("petar-home", Role::Host, "hosttok1"), "prefix");
        assert!(!t.check("other", Role::Host, "hosttok12"));
    }

    #[test]
    fn constant_time_eq_basics() {
        assert!(constant_time_eq("abcdefgh", "abcdefgh"));
        assert!(!constant_time_eq("abcdefgh", "abcdefgi"));
        assert!(!constant_time_eq("abcdefgh", "abcdefgh1"));
        assert!(!constant_time_eq("", "x"));
    }

    #[test]
    fn session_ids() {
        assert!(valid_session_id("the20th"));
        assert!(valid_session_id(&"a".repeat(MAX_SESSION_ID)));
        for bad in ["", "a b", "a\n", "\u{1b}[31m", "é", &"a".repeat(MAX_SESSION_ID + 1)] {
            assert!(!valid_session_id(bad), "{bad:?}");
        }
        let t = PairingTable::new();
        assert!(t.insert("bad id", "hosttok12", "viewtok12").is_err());
        assert!(t.insert("ok", "short", "viewtok12").is_err());
        assert!(t.insert("ok", "host tok12", "viewtok12").is_err());
    }

    #[test]
    fn pairing_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pairing");
        std::fs::write(&p, "# comment\nhome hosttok12 viewtok12 # trailing\n\n").unwrap();
        let t = PairingTable::load_file(&p).unwrap();
        assert!(t.check("home", Role::Viewer, "viewtok12"));
        std::fs::write(&p, "home host#tok12 view#tok12 # c\n").unwrap();
        let t = PairingTable::load_file(&p).unwrap();
        assert!(t.check("home", Role::Host, "host#tok12"));
        std::fs::write(&p, "home onlytwo\n").unwrap();
        assert!(PairingTable::load_file(&p).is_err());
    }
}