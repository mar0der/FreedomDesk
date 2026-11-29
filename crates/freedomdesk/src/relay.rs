//! Relay connection options (outbound dial; E2E encryption unchanged).

use anyhow::{bail, Context, Result};
use fd_relay::dial_relay;
use fd_relay_proto::Role;
use std::net::TcpStream;

#[derive(Clone, Debug, Default)]
pub struct RelayConnect {
    pub url: String,
    pub session_id: String,
    pub token: String,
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

pub fn dial(role: Role, relay: &RelayConnect) -> Result<TcpStream> {
    if relay.token.len() < 8 {
        bail!("relay token missing or too short (use --relay-token)");
    }
    let url = normalize_relay_url(&relay.url);
    dial_relay(&url, role, &relay.session_id, &relay.token).with_context(|| {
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
