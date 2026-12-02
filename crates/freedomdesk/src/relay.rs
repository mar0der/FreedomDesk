//! Relay connection options (outbound dial; E2E encryption unchanged).

use anyhow::{bail, Context, Result};
use fd_relay::{dial_relay_opts, DialOptions};
use fd_relay_proto::Role;
use std::net::TcpStream;

#[derive(Clone, Default)]
pub struct RelayConnect {
    pub url: String,
    pub session_id: String,
    pub token: String,
}

/// Never prints the token.
impl std::fmt::Debug for RelayConnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayConnect")
            .field("url", &self.url)
            .field("session_id", &self.session_id)
            .field("token", &if self.token.is_empty() { "<none>" } else { "<redacted>" })
            .finish()
    }
}

/// `relay://SESSION@HOST:PORT` or `relay+direct` fields from CLI.
pub fn parse_relay_address(address: &str) -> Option<(String, RelayConnect)> {
    let rest = address.strip_prefix("relay://")?;
    let (session, url) = rest.rsplit_once('@')?;
    if session.is_empty() || url.is_empty() {
        return None;
    }
    Some((url.to_string(), RelayConnect { url: url.to_string(), session_id: session.to_string(), token: String::new() }))
}

pub fn normalize_relay_url(url: &str) -> String {
    if url.contains("://") {
        url.to_string()
    } else {
        format!("tcp://{url}")
    }
}

/// How long a viewer waits for the host to be on the relay. A host that
/// just lost its link re-registers within seconds (see host relay backoff).
pub const VIEWER_PEER_WAIT: std::time::Duration = std::time::Duration::from_secs(45);

pub fn dial(role: Role, relay: &RelayConnect) -> Result<TcpStream> {
    let opts = DialOptions {
        peer_wait: (role == Role::Viewer).then_some(VIEWER_PEER_WAIT),
        ..DialOptions::default()
    };
    dial_with(role, relay, &opts)
}

pub fn dial_with(role: Role, relay: &RelayConnect, opts: &DialOptions) -> Result<TcpStream> {
    if relay.token.len() < 8 {
        bail!("relay token missing or too short (save it on the machine, or use --relay-token-file)");
    }
    let url = normalize_relay_url(&relay.url);
    dial_relay_opts(&url, role, &relay.session_id, &relay.token, opts).with_context(|| {
        format!(
            "relay {} session {} ({})",
            url,
            relay.session_id,
            match role {
                Role::Host => "host",
                Role::Viewer => "viewer",
            }
        )
    })
}
/// Load a relay token from --relay-token-file or --relay-token.
pub fn resolve_relay_token(cli: Option<&str>, file: Option<&std::path::Path>) -> Result<String> {
    if let Some(path) = file {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("read relay token file {}", path.display()))?;
        let token = raw.trim().to_string();
        if token.len() < 8 {
            bail!("relay token file is missing or too short");
        }
        return Ok(token);
    }
    if let Some(token) = cli {
        let token = token.trim();
        if token.len() < 8 {
            bail!("relay token missing or too short (use --relay-token or --relay-token-file)");
        }
        return Ok(token.to_string());
    }
    bail!("relay token missing (use --relay-token or --relay-token-file)")
}

// ------------------------------------------------------------ saved tokens

/// Saved relay tokens for `relay://` machines, so the GUI (and agent/MCP) can
/// connect without `--relay-token`. Stored as `address<TAB>token` lines in
/// `<config>/relay-tokens` (0600 on Unix; per-user %APPDATA% ACL on Windows).
/// Kept out of `machines` so that file never holds a secret.
fn tokens_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("relay-tokens")
}

fn load_tokens(dir: &std::path::Path) -> Result<Vec<(String, String)>> {
    let text = match std::fs::read_to_string(tokens_path(dir)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).context("reading relay-tokens"),
    };
    Ok(text
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('\t'))
        .map(|(a, t)| (a.to_string(), t.trim().to_string()))
        .filter(|(a, t)| !a.is_empty() && !t.is_empty())
        .collect())
}

/// The saved token for this `relay://…` address, if any.
pub fn saved_token(dir: &std::path::Path, address: &str) -> Option<String> {
    #[cfg(windows)]
    if tokens_path(dir).exists() {
        if let Err(e) = fd_crypto::restrict_to_owner(&tokens_path(dir)) {
            log::warn!("{e:#}");
        }
    }
    load_tokens(dir).ok()?.into_iter().find(|(a, _)| a == address).map(|(_, t)| t)
}

/// Save (Some) or forget (None) the token for an address.
pub fn set_saved_token(dir: &std::path::Path, address: &str, token: Option<&str>) -> Result<()> {
    use std::io::Write;
    if let Some(t) = token {
        let t = t.trim();
        if t.len() < 8 || t.len() > fd_relay_proto::MAX_TOKEN || t.chars().any(|c| c.is_whitespace() || c.is_control()) {
            bail!("relay token must be 8–{} characters with no spaces", fd_relay_proto::MAX_TOKEN);
        }
    }
    let mut tokens = load_tokens(dir)?;
    tokens.retain(|(a, _)| a != address);
    if let Some(t) = token {
        tokens.push((address.to_string(), t.trim().to_string()));
    }
    std::fs::create_dir_all(dir)?;
    let path = tokens_path(dir);
    if tokens.is_empty() {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => return Ok(()),
        }
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).with_context(|| format!("writing {}", tmp.display()))?;
    fd_crypto::restrict_to_owner(&tmp)?;
    writeln!(f, "# FreedomDesk relay tokens: address<TAB>token — keep private")?;
    for (a, t) in &tokens {
        writeln!(f, "{a}\t{t}")?;
    }
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Move a saved token when a machine's address is edited.
pub fn rename_saved_token(dir: &std::path::Path, old: &str, new: &str) -> Result<()> {
    if old == new {
        return Ok(());
    }
    match saved_token(dir, old) {
        Some(t) => {
            set_saved_token(dir, old, None)?;
            if new.starts_with("relay://") {
                set_saved_token(dir, new, Some(&t))?;
            }
            Ok(())
        }
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("fd-relaytok-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn save_load_rename_forget() {
        let d = tmpdir("a");
        let a = "relay://home@wss://r.example/v1/relay";
        assert_eq!(saved_token(&d, a), None);
        set_saved_token(&d, a, Some("abcdefgh123")).unwrap();
        assert_eq!(saved_token(&d, a).as_deref(), Some("abcdefgh123"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(tokens_path(&d)).unwrap().permissions().mode();
            assert_eq!(m & 0o777, 0o600);
        }
        let b = "relay://home2@wss://r.example/v1/relay";
        rename_saved_token(&d, a, b).unwrap();
        assert_eq!(saved_token(&d, a), None);
        assert_eq!(saved_token(&d, b).as_deref(), Some("abcdefgh123"));
        set_saved_token(&d, b, None).unwrap();
        assert!(!tokens_path(&d).exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rejects_bad_tokens() {
        let d = tmpdir("b");
        assert!(set_saved_token(&d, "relay://x@y", Some("short")).is_err());
        assert!(set_saved_token(&d, "relay://x@y", Some("has space inside")).is_err());
        assert!(set_saved_token(&d, "relay://x@y", Some(&"a".repeat(fd_relay_proto::MAX_TOKEN + 1))).is_err());
        let rc = RelayConnect { url: "u".into(), session_id: "s".into(), token: "sekrit-token".into() };
        assert!(!format!("{rc:?}").contains("sekrit"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
