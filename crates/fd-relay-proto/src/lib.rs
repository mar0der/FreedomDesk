//! Relay control plane: pairing before opaque byte forwarding.
//! The relay never sees Noise ciphertext semantics — only length-delimited
//! control frames, then a raw splice.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub const CTRL_PREFIX: &[u8] = b"FDRL/1";
pub const MAX_SESSION_ID: usize = 64;
pub const MAX_TOKEN: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Host,
    Viewer,
}

#[derive(Serialize, Deserialize)]
pub enum ClientMsg {
    Join {
        role: Role,
        session_id: String,
        /// HMAC or shared secret; relay validates against its pairing table.
        token: Zeroizing<String>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum ServerMsg {
    /// Waiting for the other peer.
    WaitPeer,
    /// Both peers present; switch to opaque forwarding.
    Ready,
    Error { message: String },
}

/// Never prints the token.
impl std::fmt::Debug for ClientMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientMsg::Join { role, session_id, .. } => f
                .debug_struct("Join")
                .field("role", role)
                .field("session_id", session_id)
                .field("token", &"<redacted>")
                .finish(),
        }
    }
}

pub fn encode_ctrl<T: Serialize>(msg: &T) -> Result<Vec<u8>, postcard::Error> {
    let mut out = CTRL_PREFIX.to_vec();
    out.extend(postcard::to_allocvec(msg)?);
    Ok(out)
}

pub fn decode_ctrl_client(buf: &[u8]) -> Result<ClientMsg, postcard::Error> {
    let body = strip_prefix(buf).map_err(|_| postcard::Error::DeserializeUnexpectedEnd)?;
    postcard::from_bytes(body)
}

pub fn decode_ctrl_server(buf: &[u8]) -> Result<ServerMsg, postcard::Error> {
    let body = strip_prefix(buf).map_err(|_| postcard::Error::DeserializeUnexpectedEnd)?;
    postcard::from_bytes(body)
}

fn strip_prefix(buf: &[u8]) -> Result<&[u8], &'static str> {
    let plen = CTRL_PREFIX.len();
    if buf.len() >= plen && &buf[..plen] == CTRL_PREFIX {
        Ok(&buf[plen..])
    } else {
        Err("not a relay control frame")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let m = ClientMsg::Join {
            role: Role::Viewer,
            session_id: "home-pc".into(),
            token: Zeroizing::new("sekrit".into()),
        };
        let enc = encode_ctrl(&m).unwrap();
        match decode_ctrl_client(&enc).unwrap() {
            ClientMsg::Join { role, session_id, .. } => {
                assert_eq!(role, Role::Viewer);
                assert_eq!(session_id, "home-pc");
            }
        }
    }

    #[test]
    fn debug_redacts_token() {
        let m = ClientMsg::Join { role: Role::Host, session_id: "s".into(), token: Zeroizing::new("sekrit-token".into()) };
        let d = format!("{m:?}");
        assert!(!d.contains("sekrit") && d.contains("redacted"), "{d}");
    }

    mod prop {
        use super::super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig {
                cases: std::env::var("FD_PROP_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(3000),
                ..ProptestConfig::default()
            })]

            #[test]
            fn decode_arbitrary_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
                let _ = decode_ctrl_client(&bytes);
                let _ = decode_ctrl_server(&bytes);
                let mut p = CTRL_PREFIX.to_vec();
                p.extend_from_slice(&bytes);
                let _ = decode_ctrl_client(&p);
                let _ = decode_ctrl_server(&p);
            }

            #[test]
            fn join_roundtrip(host in any::<bool>(), session in "[!-~]{1,64}", token in "[!-~]{8,128}") {
                let role = if host { Role::Host } else { Role::Viewer };
                let m = ClientMsg::Join { role, session_id: session.clone(), token: Zeroizing::new(token.clone()) };
                match decode_ctrl_client(&encode_ctrl(&m).unwrap()).unwrap() {
                    ClientMsg::Join { role: r, session_id, token: t } => {
                        prop_assert_eq!(r, role);
                        prop_assert_eq!(session_id, session);
                        prop_assert_eq!(t.as_str(), token.as_str());
                    }
                }
            }

            #[test]
            fn server_msg_roundtrip(kind in 0u8..3, message in ".{0,200}") {
                let m = match kind { 0 => ServerMsg::WaitPeer, 1 => ServerMsg::Ready, _ => ServerMsg::Error { message: message.clone() } };
                let d = decode_ctrl_server(&encode_ctrl(&m).unwrap()).unwrap();
                prop_assert_eq!(format!("{d:?}"), format!("{m:?}"));
            }
        }
    }
}
