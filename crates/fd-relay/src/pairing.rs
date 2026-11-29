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
        let text = std::fs::read_to_string(path)?;
        let t = Self::new();
        for (i, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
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

fn validate_id(s: &str) -> Result<()> {
    if s.is_empty() || s.len() > MAX_SESSION_ID || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("invalid session id");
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

fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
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
    }
}