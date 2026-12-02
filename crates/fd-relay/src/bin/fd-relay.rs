//! `fd-relay` — self-hosted FreedomDesk session relay.

use anyhow::{bail, Context, Result};
use clap::Parser;
use fd_relay::{pairing::PairingTable, server::RelayServer};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "fd-relay", version, about = "FreedomDesk dumb encrypted-session relay")]
struct Args {
    /// Listen address (localhost / LAN / Tailscale only — not the public Internet).
    #[arg(long, default_value = "127.0.0.1:47880")]
    listen: SocketAddr,

    /// Pairing table: lines `session_id host_token viewer_token`.
    #[arg(long, value_name = "PATH")]
    pairing_file: Option<PathBuf>,

    /// Quick single-session pairing (dev / smoke tests).
    #[arg(long, value_name = "SESSION:HOST_TOKEN:VIEWER_TOKEN")]
    pair: Vec<String>,

    #[command(flatten)]
    limits: fd_relay::server::LimitArgs,
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();
    let table = Arc::new(PairingTable::new());
    if let Some(path) = &args.pairing_file {
        let loaded = PairingTable::load_file(path)?;
        for (session, tokens) in loaded.sessions() {
            table.insert(&session, &tokens.0, &tokens.1)?;
        }
    }
    for p in &args.pair {
        let mut it = p.splitn(3, ':');
        let (Some(s), Some(h), Some(v)) = (it.next(), it.next(), it.next()) else {
            bail!("--pair expected SESSION:HOST:VIEWER");
        };
        table.insert(s, h, v)?;
        log::info!("paired session {s} (fp {})", PairingTable::session_fingerprint(s));
        log::warn!("--pair puts tokens on the command line (visible in ps); prefer --pairing-file");
    }
    if table.is_empty() {
        bail!("no sessions configured; use --pair or --pairing-file");
    }
    // Block obvious public binds on well-known ports.
    if args.listen.ip().is_unspecified() && !args.listen.ip().is_loopback() {
        log::warn!("binding on {:?} — keep this on LAN/Tailscale only", args.listen);
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("tokio runtime")?;
    rt.block_on(RelayServer::new(args.listen, table).with_limits(args.limits.to_limits()).run())
}