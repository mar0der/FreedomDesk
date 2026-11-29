//! FreedomDesk — one binary that is both host agent and viewer.

#![cfg_attr(
    all(not(feature = "console"), not(test), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod agent;
#[cfg(test)]
mod agent_loopback;
mod authorized;
mod clipboard;
mod consent;
mod host;
mod keymap;
mod launcher;
mod mcp;
mod netpolicy;
mod relay;
#[cfg(target_os = "linux")]
mod service;
mod viewer;
mod win_console;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "freedomdesk", version, about = "Open-source remote desktop (host + viewer)")]
struct Cli {
    /// Config directory (identity key, pinned hosts, audit log).
    /// Default: $FREEDOMDESK_CONFIG_DIR or ~/.config/freedomdesk
    #[arg(long, global = true)]
    config_dir: Option<PathBuf>,

    /// (Windows) Attach a console for logs even when launching the GUI.
    #[arg(long, global = true, hide = true)]
    console: bool,

    /// No command: open the GUI (saved machines + connect).
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show this device's identity fingerprint (creates the identity on first run).
    Id,
    /// Share this screen: listen for a viewer on the LAN/Tailscale.
    Host(host::HostArgs),
    /// Connect to a host and view/control it.
    View(viewer::ViewArgs),
    /// Allow a viewer to connect to this host without a consent prompt (unattended).
    Authorize(authorized::AuthorizeArgs),
    /// Computer control for AI agents: one-shot commands that print JSON.
    Agent(agent::AgentArgs),
    /// Run an MCP (Model Context Protocol) server on stdio for AI agents.
    Mcp,
    /// Run as a root system service: follow the console (login screen or
    /// desktop) and host it as that session's user. Linux, X11.
    #[cfg(target_os = "linux")]
    Service(service::ServiceArgs),
    /// Run a self-hosted session relay (see `fd-relay` binary).
    Relay {
        /// Listen address (localhost / LAN / Tailscale).
        #[arg(long, default_value = "127.0.0.1:47880")]
        listen: std::net::SocketAddr,
        /// `SESSION:HOST_TOKEN:VIEWER_TOKEN` (repeatable).
        #[arg(long)]
        pair: Vec<String>,
        #[arg(long, value_name = "PATH")]
        pairing_file: Option<PathBuf>,
    },
    /// (internal) Show the host-side consent dialog. Exit code 0 = allowed.
    #[command(hide = true)]
    Consent(consent::ConsentArgs),
}

pub fn config_dir(cli: &Option<PathBuf>) -> PathBuf {
    if let Some(d) = cli {
        return d.clone();
    }
    if let Some(d) = std::env::var_os("FREEDOMDESK_CONFIG_DIR") {
        return PathBuf::from(d);
    }
    directories::ProjectDirs::from("org", "FreedomDesk", "freedomdesk")
        .map(|p| p.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".freedomdesk"))
}

pub fn load_identity(dir: &std::path::Path) -> Result<fd_crypto::Identity> {
    fd_crypto::Identity::load_or_create(&dir.join("identity.key"))
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    win_console::attach_if_needed(cli.console || cli.cmd.is_some());
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let dir = config_dir(&cli.config_dir);
    let Some(cmd) = cli.cmd else {
        return launcher::run_gui(&dir, None);
    };
    match cmd {
        Cmd::Id => {
            let id = load_identity(&dir)?;
            println!("Device fingerprint: {}", id.fingerprint());
            println!("Config dir:         {}", dir.display());
            Ok(())
        }
        Cmd::Host(a) => host::run(&dir, a),
        Cmd::View(a) => viewer::run(&dir, a),
        Cmd::Authorize(a) => authorized::run(&dir, a),
        Cmd::Agent(a) => std::process::exit(agent::run(&dir, a)),
        Cmd::Mcp => mcp::run(&dir),
        Cmd::Relay { listen, pair, pairing_file } => run_relay(listen, pair, pairing_file),
        Cmd::Consent(a) => consent::run(a),
        #[cfg(target_os = "linux")]
        Cmd::Service(a) => service::run(&dir, a),
    }
}

fn run_relay(listen: std::net::SocketAddr, pair: Vec<String>, pairing_file: Option<PathBuf>) -> Result<()> {
    use fd_relay::pairing::PairingTable;
    use fd_relay::server::RelayServer;
    use std::sync::Arc;
    let table = Arc::new(PairingTable::new());
    if let Some(path) = &pairing_file {
        let loaded = PairingTable::load_file(path)?;
        for (session, (h, v)) in loaded.sessions() {
            table.insert(&session, &h, &v)?;
        }
    }
    for p in pair {
        let mut it = p.splitn(3, ':');
        let (Some(s), Some(h), Some(v)) = (it.next(), it.next(), it.next()) else {
            anyhow::bail!("--pair expected SESSION:HOST_TOKEN:VIEWER_TOKEN");
        };
        table.insert(s, h, v)?;
    }
    if table.is_empty() {
        anyhow::bail!("no relay sessions configured");
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("tokio")?;
    rt.block_on(RelayServer::new(listen, table).run())
}
