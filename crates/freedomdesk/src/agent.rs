//! Computer control for AI agents: `freedomdesk agent <cmd>` (JSON on stdout) and
//! the operations behind `freedomdesk mcp`.
//!
//! Every call is one short session: connect (Noise, pinned host key), act,
//! disconnect. Nothing here weakens the viewer's trust model: a host must
//! already be pinned in `known_hosts`, or the caller must pass its fingerprint
//! (`--expect-fingerprint`); there is no implicit trust-on-first-use.

use crate::viewer::{self, ConnectOpts, ConnectUi, TrustPrompt};
use anyhow::{anyhow, bail, Context, Result};
use fd_crypto::{normalize_fingerprint, ShutdownHandle};
use fd_proto::{caps, HostMsg, InputEvent, MouseButton, ViewerMsg, NORM_MAX};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Kill switch: if this environment variable is set (non-empty, not `0`/`false`) or a
/// file with this name exists in the config dir, input tools are refused immediately.
pub const KILL_NAME: &str = "FREEDOMDESK_AGENT_KILL";
/// Longest text one `type` call accepts (characters).
pub const MAX_TYPE_CHARS: usize = 4096;
/// Pong timestamp marking our own sync pings (the writer thread uses small values).
const SYNC_TS: u64 = u64::MAX - 0xFD;

// ------------------------------------------------------------------ CLI

#[derive(clap::Args)]
pub struct AgentArgs {
    #[command(subcommand)]
    cmd: AgentCmd,
    /// Expected host fingerprint. Required the first time a host is used (it is then pinned).
    #[arg(long, global = true)]
    expect_fingerprint: Option<String>,
    /// Seconds to wait for the first frame (host consent has its own, longer wait).
    #[arg(long, global = true, default_value_t = 30)]
    timeout: u64,
}

#[derive(clap::Subcommand)]
enum AgentCmd {
    /// List pinned hosts from known_hosts (no network).
    Machines,
    /// Capture the host screen as PNG (--out FILE, or base64 in the JSON).
    Screenshot {
        host: String,
        #[arg(long)]
        out: Option<PathBuf>,
        /// Include the PNG as base64 in the JSON even when --out is given.
        #[arg(long)]
        base64: bool,
    },
    /// Click at screenshot pixel coordinates.
    Click {
        host: String,
        x: u32,
        y: u32,
        #[arg(long, default_value = "left")]
        button: String,
        #[arg(long)]
        double: bool,
    },
    /// Type text on the host (never type passwords through an agent).
    Type { host: String, text: String },
    /// Press a key combination, e.g. ctrl+alt+Delete, ctrl+c, Return, F5.
    Key { host: String, combo: String },
    /// Host clipboard (the host must run with --clipboard).
    Clipboard {
        #[command(subcommand)]
        op: ClipOp,
    },
    /// Connect and report screen size and capabilities.
    Status { host: String },
}

#[derive(clap::Subcommand)]
enum ClipOp {
    /// Wait for the host clipboard to change and print the new text.
    Get {
        host: String,
        /// Seconds to wait for a change.
        #[arg(long, default_value_t = 10)]
        wait: u64,
    },
    /// Replace the host clipboard (TEXT, or `-` to read stdin).
    Set { host: String, text: String },
}

/// Entry point of `freedomdesk agent`: prints one JSON object, returns the exit code.
pub fn run(dir: &Path, args: AgentArgs) -> i32 {
    let action = match args.cmd {
        AgentCmd::Machines => Ok(Action::Machines),
        AgentCmd::Screenshot { host, out, base64 } => Ok(Action::Screenshot { host, out, base64 }),
        AgentCmd::Click { host, x, y, button, double } => parse_button(&button).map(|button| Action::Click { host, x, y, button, double }),
        AgentCmd::Type { host, text } => Ok(Action::Type { host, text }),
        AgentCmd::Key { host, combo } => Ok(Action::Key { host, combo }),
        AgentCmd::Clipboard { op: ClipOp::Get { host, wait } } => Ok(Action::ClipboardGet { host, wait: Duration::from_secs(wait) }),
        AgentCmd::Clipboard { op: ClipOp::Set { host, text } } => read_text_arg(text).map(|text| Action::ClipboardSet { host, text }),
        AgentCmd::Status { host } => Ok(Action::Status { host }),
    };
    let result = action.and_then(|a| {
        // Opt-in: the CLI obeys agent.toml too (FREEDOMDESK_AGENT_MCP_ONLY or cli_requires_policy).
        let policy = if cli_policy_enabled(dir)? { Some(crate::mcp::AgentConfig::load(dir)?) } else { None };
        if let Some(cfg) = &policy {
            if let Err(why) = crate::mcp::authorize(cfg, kill_switch(dir).as_deref(), &a) {
                audit(dir, "cli", &a, "outcome=denied reason=policy");
                bail!("{why}");
            }
            if !rate_check_file(dir, cfg.rate_limit_per_minute) {
                audit(dir, "cli", &a, "outcome=rate_limited");
                bail!("rate limit exceeded ({} calls per minute); wait and retry", cfg.rate_limit_per_minute);
            }
        } else if a.is_input() {
            if let Some(why) = kill_switch(dir) {
                audit(dir, "cli", &a, "outcome=denied reason=killed");
                bail!("{why}");
            }
        }
        let rc = crate::mcp::recheck_fn(dir);
        let t = Target {
            dir,
            expect_fp: args.expect_fingerprint.clone(),
            allow: policy.as_ref().map(|c| c.allow_hosts.clone()),
            timeout: Duration::from_secs(args.timeout.max(1)),
            source: "cli",
            recheck: policy.as_ref().map(|_| &rc as &Recheck),
        };
        let mut out = execute(&t, &a)?;
        // CLI screenshot: write the file / attach base64 (the MCP server returns an image instead).
        if let (Action::Screenshot { out: path, base64, .. }, Some(png)) = (&a, out.png.take()) {
            if let Some(p) = path {
                std::fs::write(p, &png).with_context(|| format!("writing {}", p.display()))?;
                out.json["path"] = json!(p.display().to_string());
            }
            if path.is_none() || *base64 {
                out.json["png_base64"] = json!(data_encoding::BASE64.encode(&png));
            }
            out.json["png_bytes"] = json!(png.len());
        }
        Ok(out.json)
    });
    match result {
        Ok(mut v) => {
            v["ok"] = json!(true);
            println!("{v}");
            0
        }
        Err(e) => {
            println!("{}", json!({"ok": false, "error": format!("{e:#}")}));
            1
        }
    }
}

/// Env var: make the CLI obey agent.toml as the MCP server does.
pub const MCP_ONLY_NAME: &str = "FREEDOMDESK_AGENT_MCP_ONLY";

fn env_flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| {
        let v = v.to_string_lossy().trim().to_ascii_lowercase();
        !v.is_empty() && v != "0" && v != "false"
    })
}

/// Does the CLI have to obey agent.toml? Fails closed: an unreadable or invalid
/// agent.toml is an error, never "no policy".
fn cli_policy_enabled(dir: &Path) -> Result<bool> {
    if env_flag(MCP_ONLY_NAME) {
        return Ok(true);
    }
    Ok(crate::mcp::AgentConfig::load(dir).context("agent.toml must be valid (the CLI checks it for cli_requires_policy)")?.cli_requires_policy)
}

/// Rate limit shared between CLI processes: unix timestamps of recent calls in `<config>/agent.rate`.
/// Returns false when over the limit or when the state cannot be written (fail closed).
pub fn rate_check_file(dir: &Path, limit: u32) -> bool {
    let p = dir.join("agent.rate");
    let now = crate::host::unix_time();
    let mut recent: Vec<u64> = std::fs::read_to_string(&p)
        .map(|t| t.lines().filter_map(|l| l.trim().parse().ok()).filter(|t: &u64| now.saturating_sub(*t) < 60).collect())
        .unwrap_or_default();
    if recent.len() >= limit as usize {
        return false;
    }
    recent.push(now);
    let body: String = recent.iter().map(|t| format!("{t}\n")).collect();
    std::fs::write(&p, body).is_ok()
}

fn read_text_arg(text: String) -> Result<String> {
    if text != "-" {
        return Ok(text);
    }
    use std::io::Read;
    let mut s = String::new();
    std::io::stdin().take(fd_proto::CLIPBOARD_MAX_BYTES as u64 + 1).read_to_string(&mut s)?;
    Ok(s)
}

pub fn parse_button(s: &str) -> Result<MouseButton> {
    match s.to_ascii_lowercase().as_str() {
        "left" => Ok(MouseButton::Left),
        "right" => Ok(MouseButton::Right),
        "middle" => Ok(MouseButton::Middle),
        other => bail!("unknown button {other:?} (use left, right or middle)"),
    }
}

// ------------------------------------------------------------------ actions

#[derive(Debug, Clone)]
pub enum Action {
    Machines,
    Screenshot { host: String, out: Option<PathBuf>, base64: bool },
    Click { host: String, x: u32, y: u32, button: MouseButton, double: bool },
    Type { host: String, text: String },
    Key { host: String, combo: String },
    ClipboardGet { host: String, wait: Duration },
    ClipboardSet { host: String, text: String },
    Status { host: String },
}

#[derive(Debug, Default)]
pub struct Output {
    pub json: Value,
    /// PNG bytes (screenshot only).
    pub png: Option<Vec<u8>>,
}

impl Action {
    pub fn host(&self) -> Option<&str> {
        match self {
            Action::Machines => None,
            Action::Screenshot { host, .. }
            | Action::Click { host, .. }
            | Action::Type { host, .. }
            | Action::Key { host, .. }
            | Action::ClipboardGet { host, .. }
            | Action::ClipboardSet { host, .. }
            | Action::Status { host } => Some(host),
        }
    }

    /// Tools that make the host do something (kill switch + `allow_input` apply).
    pub fn is_input(&self) -> bool {
        matches!(self, Action::Click { .. } | Action::Type { .. } | Action::Key { .. } | Action::ClipboardSet { .. })
    }

    pub fn name(&self) -> &'static str {
        match self {
            Action::Machines => "machines",
            Action::Screenshot { .. } => "screenshot",
            Action::Click { .. } => "click",
            Action::Type { .. } => "type",
            Action::Key { .. } => "key",
            Action::ClipboardGet { .. } => "clipboard_get",
            Action::ClipboardSet { .. } => "clipboard_set",
            Action::Status { .. } => "status",
        }
    }

    /// Audit detail: sizes and positions only, never typed text or clipboard contents.
    fn audit_detail(&self) -> String {
        match self {
            Action::Click { x, y, button, double, .. } => format!("x={x} y={y} button={button:?} double={double}"),
            Action::Type { text, .. } => format!("chars={}", text.chars().count()),
            Action::Key { combo, .. } => match parse_combo(combo) {
                // A lone printable key could be one character of a password: not logged.
                // Shift only changes case/symbol, so it does not make a key safe to log.
                Ok(c) if c.printable && c.mods.iter().all(|m| *m == SHIFT) => "key=<printable>".into(),
                Ok(_) => format!("combo={}", audit_clean(combo)),
                Err(_) => "combo=<invalid>".into(),
            },
            Action::ClipboardSet { text, .. } => format!("bytes={}", text.len()),
            _ => String::new(),
        }
    }
}

/// Policy re-check callback (see `Target::recheck`).
pub type Recheck<'a> = dyn Fn(&Action) -> std::result::Result<(), String> + 'a;

/// How a call connects and what it may reach.
pub struct Target<'a> {
    pub dir: &'a Path,
    pub expect_fp: Option<String>,
    /// Allowed host fingerprints (normalised). `None` = unrestricted (the human's own CLI).
    pub allow: Option<Vec<String>>,
    pub timeout: Duration,
    /// "cli" or "mcp", for the audit log.
    pub source: &'static str,
    /// Policy re-check run after connecting and before every input send (the
    /// consent wait can last minutes). `None` = only the kill switch applies.
    pub recheck: Option<&'a Recheck<'a>>,
}

/// Refuse input if the kill switch or policy changed since the call began.
fn guard(t: &Target, a: &Action) -> Result<()> {
    if !a.is_input() {
        return Ok(());
    }
    if let Some(why) = kill_switch(t.dir) {
        bail!("{why}");
    }
    if let Some(r) = t.recheck {
        r(a).map_err(|why| anyhow!("{why}"))?;
    }
    Ok(())
}

/// Coarse error class for the audit log: error texts can echo caller input (key combos, hosts).
fn error_class(e: &anyhow::Error) -> &'static str {
    let m = format!("{e:#}").to_ascii_lowercase();
    let has = |ks: &[&str]| ks.iter().any(|k| m.contains(k));
    if has(&["kill switch", "_agent_kill"]) {
        "killed"
    } else if has(&["input is disabled", "clipboard access is disabled", "clipboard writing is disabled", "rate limit"]) {
        "policy"
    } else if has(&["not pinned"]) {
        "not_pinned"
    } else if has(&["allowlist"]) {
        "not_allowed"
    } else if has(&["mismatch", "host key changed", "does not match"]) {
        "key_mismatch"
    } else if has(&["did not negotiate"]) {
        "no_clipboard"
    } else if has(&["outside the"]) {
        "bad_coordinates"
    } else if has(&["unknown key", "unknown modifier", "unknown button", "empty key", "control character", "longer than", "rejected", "twice", "bad picture", "refusing picture"]) {
        "invalid_input"
    } else if has(&["no frame", "acknowledge", "session ended", "connection", "connecting", "resolv", "timed out", "handshake", "denied", "not trusted", "waiting for host"]) {
        "connection"
    } else {
        "error"
    }
}

/// Run one action and write one audit line (success or failure).
pub fn execute(t: &Target, a: &Action) -> Result<Output> {
    let r = do_execute(t, a);
    let outcome = match &r {
        Ok(_) => "outcome=ok".to_string(),
        Err(e) => format!("outcome=error class={}", error_class(e)),
    };
    audit(t.dir, t.source, a, &outcome);
    r
}

fn do_execute(t: &Target, a: &Action) -> Result<Output> {
    match a {
        Action::Machines => Ok(Output { json: machines(t.dir, t.allow.as_deref())?, png: None }),
        Action::Screenshot { host, .. } => {
            let live = Live::connect(t, host, false)?;
            let (w, h, rgba) = live.screenshot(t.timeout)?;
            let png = encode_png(w, h, &rgba)?;
            let mut j = live.info();
            j["width"] = json!(w);
            j["height"] = json!(h);
            Ok(Output { json: j, png: Some(png) })
        }
        Action::Status { host } => {
            let live = Live::connect(t, host, true)?;
            let started = Instant::now();
            let rtt = live.sync(Duration::from_secs(5)).ok().map(|()| started.elapsed().as_secs_f64() * 1000.0);
            let first = live.wait_frame(Duration::from_secs(3)).ok();
            let mut j = live.info();
            j["rtt_ms"] = json!(rtt.map(|r| (r * 10.0).round() / 10.0));
            j["frame_received"] = json!(first.is_some());
            // Hosts since H3 say when a session is view-only; older hosts say nothing.
            j["login_or_lock_screen"] = json!("unknown");
            if live.view_only {
                j["input_accepted"] = json!(false);
                j["note"] = json!("the host granted this key view-only access (no 'control' scope): input and clipboard writes are refused");
            } else {
                j["input_accepted"] = json!("unknown");
                j["note"] = json!("a host refuses a key without 'login' at its login/lock screen; older hosts do not report view-only mode, take a screenshot to see");
            }
            Ok(Output { json: j, png: None })
        }
        Action::Click { host, x, y, button, double } => {
            let live = Live::connect(t, host, false)?;
            live.require_control()?;
            let (w, h) = live.frame_dims(t.timeout);
            if *x >= w || *y >= h {
                bail!("coordinates ({x},{y}) outside the {w}x{h} screenshot area");
            }
            guard(t, a)?;
            live.send(ViewerMsg::Input(InputEvent::MouseMove { x: norm(*x, w), y: norm(*y, h) }))?;
            std::thread::sleep(Duration::from_millis(40));
            for _ in 0..if *double { 2 } else { 1 } {
                guard(t, a)?;
                live.send(ViewerMsg::Input(InputEvent::MouseButton { button: *button, down: true }))?;
                std::thread::sleep(Duration::from_millis(30));
                live.send(ViewerMsg::Input(InputEvent::MouseButton { button: *button, down: false }))?;
                std::thread::sleep(Duration::from_millis(60));
            }
            live.sync(Duration::from_secs(5))?;
            Ok(Output {
                json: json!({"clicked": {"x": x, "y": y, "button": format!("{button:?}").to_lowercase(), "double": double}, "area": {"width": w, "height": h}}),
                png: None,
            })
        }
        Action::Type { host, text } => {
            if text.chars().count() > MAX_TYPE_CHARS {
                bail!("text longer than {MAX_TYPE_CHARS} characters; split it up");
            }
            let live = Live::connect(t, host, false)?;
            live.require_control()?;
            for ch in text.chars() {
                // Re-checked per character so the kill switch stops a long paste mid-way.
                guard(t, a).map_err(|e| anyhow!("{e:#} (stopped after partial input)"))?;
                match ch {
                    '\n' | '\r' => live.tap(0xff0d)?,
                    '\t' => live.tap(0xff09)?,
                    c if c.is_control() => bail!("control character U+{:04X} cannot be typed", c as u32),
                    c => live.send(ViewerMsg::Input(InputEvent::Text { ch: c }))?,
                }
                std::thread::sleep(Duration::from_millis(3));
            }
            live.sync(Duration::from_secs(10))?;
            Ok(Output { json: json!({"typed_chars": text.chars().count()}), png: None })
        }
        Action::Key { host, combo } => {
            let c = parse_combo(combo)?;
            let live = Live::connect(t, host, false)?;
            live.require_control()?;
            guard(t, a)?;
            for m in &c.mods {
                live.send(ViewerMsg::Input(InputEvent::Key { keysym: *m, down: true }))?;
            }
            std::thread::sleep(Duration::from_millis(30));
            guard(t, a).inspect_err(|_| release_mods(&live, &c.mods))?;
            live.tap(c.key)?;
            std::thread::sleep(Duration::from_millis(30));
            for m in c.mods.iter().rev() {
                live.send(ViewerMsg::Input(InputEvent::Key { keysym: *m, down: false }))?;
            }
            live.sync(Duration::from_secs(5))?;
            Ok(Output { json: json!({"pressed": combo}), png: None })
        }
        Action::ClipboardGet { host, wait } => {
            let live = Live::connect(t, host, true)?;
            if live.caps & caps::CLIPBOARD_TO_VIEWER == 0 {
                bail!("host did not negotiate clipboard sync to the viewer (start the host with --clipboard)");
            }
            match live.wait_clipboard(*wait) {
                Some(text) => Ok(Output { json: json!({"text": text, "bytes": text.len()}), png: None }),
                None => bail!(
                    "no clipboard change within {}s: the host only pushes changes made after we connect, \
                     it cannot be asked for its current clipboard (protocol limitation)",
                    wait.as_secs()
                ),
            }
        }
        Action::ClipboardSet { host, text } => {
            let Some(clean) = crate::clipboard::sanitize(text) else {
                bail!("clipboard text rejected (empty, over {} bytes, or only control characters)", fd_proto::CLIPBOARD_MAX_BYTES);
            };
            let live = Live::connect(t, host, true)?;
            live.require_control()?;
            if live.caps & caps::CLIPBOARD_TO_HOST == 0 {
                bail!("host did not negotiate clipboard sync to the host (needs --clipboard on the host, and not --view-only)");
            }
            let n = clean.len();
            guard(t, a)?;
            live.send(ViewerMsg::Clipboard { text: clean })?;
            live.sync(Duration::from_secs(5))?;
            Ok(Output { json: json!({"bytes": n}), png: None })
        }
    }
}

fn release_mods(live: &Live, mods: &[u32]) {
    for m in mods.iter().rev() {
        let _ = live.send(ViewerMsg::Input(InputEvent::Key { keysym: *m, down: false }));
    }
}

/// Map a pixel coordinate inside `dim` pixels onto the wire's 0..=NORM_MAX range.
pub fn norm(v: u32, dim: u32) -> u16 {
    if dim <= 1 {
        return 0;
    }
    let v = v.min(dim - 1) as u64;
    ((v * NORM_MAX as u64 + (dim as u64 - 1) / 2) / (dim as u64 - 1)) as u16
}

// ------------------------------------------------------------------ audit + kill switch

pub fn kill_switch(dir: &Path) -> Option<String> {
    if let Some(v) = std::env::var_os(KILL_NAME) {
        let v = v.to_string_lossy().trim().to_ascii_lowercase();
        if !v.is_empty() && v != "0" && v != "false" {
            return Some(format!("{KILL_NAME} is set: input tools are disabled"));
        }
    }
    let f = dir.join(KILL_NAME);
    match std::fs::symlink_metadata(&f) {
        Ok(_) => Some(format!("kill switch file {} exists: input tools are disabled", f.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        // Cannot tell (permissions, I/O error): fail closed.
        Err(e) => Some(format!("kill switch file {} cannot be checked ({e}): input tools are disabled", f.display())),
    }
}

/// Make a value safe for one audit line: no control characters, quotes or spaces.
pub fn audit_clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() || c == '"' || c == ' ' { '_' } else { c }).collect()
}

pub fn audit(dir: &Path, source: &str, a: &Action, tail: &str) {
    let host = audit_clean(a.host().unwrap_or("-"));
    let line = format!(
        "{} agent=\"{source}\" action={} host=\"{host}\" {} {}\n",
        crate::host::unix_time(),
        a.name(),
        a.audit_detail(),
        // control characters out; spaces and quotes are fine in the fixed tail
        tail.chars().map(|c| if c.is_control() { '_' } else { c }).collect::<String>()
    );
    crate::host::write_audit(&dir.join("audit.log"), &line);
}

// ------------------------------------------------------------------ machines

/// One pinned host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub label: String,
    pub fingerprint: String,
}

/// Parse `<config>/known_hosts` (no network). A missing file is an empty list.
pub fn known_machines(dir: &Path) -> Result<Vec<Machine>> {
    let path = dir.join("known_hosts");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(anyhow!("reading {}: {e}", path.display())),
    };
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut it = line.split_whitespace();
        let (Some(label), Some(key)) = (it.next(), it.next()) else { continue };
        let Ok(bytes) = data_encoding::HEXLOWER_PERMISSIVE.decode(key.as_bytes()) else { continue };
        if bytes.len() != 32 {
            continue;
        }
        out.push(Machine { label: label.to_string(), fingerprint: fd_crypto::fingerprint(&bytes) });
    }
    Ok(out)
}

fn machines(dir: &Path, allow: Option<&[String]>) -> Result<Value> {
    let list: Vec<Value> = known_machines(dir)?
        .into_iter()
        .map(|m| {
            let name = m.label.rsplit_once(':').map(|(n, _)| n.to_string()).unwrap_or_else(|| m.label.clone());
            let mut v = json!({"name": name, "addr": m.label, "fingerprint": m.fingerprint});
            if let Some(allow) = allow {
                v["allowed"] = json!(allow.contains(&normalize_fingerprint(&m.fingerprint)));
            }
            v
        })
        .collect();
    Ok(json!({"machines": list, "known_hosts": dir.join("known_hosts").display().to_string()}))
}

/// Pre-network pin policy: the host must be pinned (or its fingerprint given), and in the allowlist.
fn precheck(t: &Target, host: &str) -> Result<()> {
    let (h, port) = viewer::split_host(host.trim());
    let label = format!("{h}:{port}").to_ascii_lowercase();
    let pinned = known_machines(t.dir)?.into_iter().find(|m| m.label == label);
    match (&pinned, &t.expect_fp) {
        (None, None) => bail!(
            "host {host} is not pinned and no fingerprint was given: refusing to trust it implicitly. \
             Pass --expect-fingerprint (read it off the host with `freedomdesk id`), or pin it once with `freedomdesk view`"
        ),
        (Some(m), Some(exp)) if normalize_fingerprint(exp) != normalize_fingerprint(&m.fingerprint) => {
            bail!("expected fingerprint {exp} does not match the pinned one for {host}")
        }
        _ => {}
    }
    if let (Some(m), Some(allow)) = (&pinned, &t.allow) {
        if !allow.contains(&normalize_fingerprint(&m.fingerprint)) {
            bail!("host {host} ({}) is not in the agent allowlist (agent.toml allow_hosts)", m.fingerprint);
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ live session

struct AgentUi {
    allow: Option<Vec<String>>,
}

impl ConnectUi for AgentUi {
    fn status(&mut self, msg: &str) {
        log::debug!("{msg}");
    }
    fn trust(&mut self, _p: &TrustPrompt) -> bool {
        false // never trust-on-first-use from an agent
    }
    fn check_peer(&mut self, fp: &str) -> std::result::Result<(), String> {
        match &self.allow {
            Some(a) if !a.contains(&normalize_fingerprint(fp)) => {
                Err(format!("host {fp} is not in the agent allowlist (agent.toml allow_hosts); nothing was sent to it"))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Default)]
struct State {
    frame: Option<fd_codec::DecodedFrame>,
    clip: Option<String>,
    sync_seen: bool,
    ended: Option<String>,
}

type Shared = Arc<(Mutex<State>, Condvar)>;

pub struct Live {
    tx: Option<Sender<ViewerMsg>>,
    writer: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
    shared: Shared,
    shutdown: ShutdownHandle,
    host_name: String,
    fingerprint: String,
    addr: String,
    screen: (u32, u32),
    video: (u32, u32),
    pub caps: u32,
    /// The host granted view only: input would be dropped there.
    view_only: bool,
}

impl Live {
    fn connect(t: &Target, host: &str, clipboard: bool) -> Result<Live> {
        precheck(t, host)?;
        let opts = ConnectOpts {
            host: host.to_string(),
            expect_fingerprint: t.expect_fp.clone(),
            name: Some(format!("agent@{}", crate::host::hostname())),
            clipboard,
            relay: crate::relay::parse_relay_address(host).map(|(_, r)| r),
        };
        let conn = viewer::connect(t.dir, &opts, &mut AgentUi { allow: t.allow.clone() })?;
        let (host_name, fingerprint) = (conn.host_name.clone(), conn.host_fingerprint.clone());
        let (screen, video, caps) = (conn.screen_size(), conn.video_size(), conn.clipboard_caps());
        let view_only = conn.view_only();
        let (mut reader, writer) = conn.into_parts();
        let shutdown = writer.shutdown_handle()?;
        let (tx, rx) = mpsc::channel::<ViewerMsg>();
        let writer = viewer::spawn_writer(writer, rx, Instant::now());
        let shared: Shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let (sh, rtx) = (shared.clone(), tx.clone());
        let reader = std::thread::Builder::new().name("agent-reader".into()).spawn(move || {
            let mut dec = viewer::GatedDecoder::new().ok();
            let end = |why: String| {
                let (m, cv) = &*sh;
                if let Ok(mut s) = m.lock() {
                    s.ended.get_or_insert(why);
                }
                cv.notify_all();
            };
            loop {
                let msg = match reader.recv().and_then(|b| fd_proto::decode::<HostMsg>(&b)) {
                    Ok(m) => m,
                    Err(e) => return end(format!("{e:#}")),
                };
                let (m, cv) = &*sh;
                match msg {
                    HostMsg::Video { data, keyframe, .. } => {
                        if let Some(f) = dec.as_mut().and_then(|d| d.decode(&data, keyframe, &rtx)) {
                            if let Ok(mut s) = m.lock() {
                                s.frame = Some(f);
                            }
                            cv.notify_all();
                        }
                    }
                    HostMsg::Clipboard { text } => {
                        if let Ok(mut s) = m.lock() {
                            s.clip = crate::clipboard::sanitize(&text);
                        }
                        cv.notify_all();
                    }
                    HostMsg::Pong { ts_us } if ts_us == SYNC_TS => {
                        if let Ok(mut s) = m.lock() {
                            s.sync_seen = true;
                        }
                        cv.notify_all();
                    }
                    HostMsg::Bye { reason } => return end(format!("host ended session: {}", viewer::clean(&reason))),
                    _ => {}
                }
            }
        })?;
        let (h, p) = viewer::split_host(host.trim());
        Ok(Live {
            tx: Some(tx),
            writer: Some(writer),
            reader: Some(reader),
            shared,
            shutdown,
            host_name,
            fingerprint,
            addr: format!("{h}:{p}"),
            screen,
            video,
            caps,
            view_only,
        })
    }

    /// Input tools fail clearly instead of "succeeding" into a host that drops them.
    fn require_control(&self) -> Result<()> {
        if self.view_only {
            bail!("the host granted this key view-only access (no 'control' scope); input is not allowed");
        }
        Ok(())
    }

    fn info(&self) -> Value {
        json!({
            "host_name": self.host_name,
            "addr": self.addr,
            "fingerprint": self.fingerprint,
            "screen": {"width": self.screen.0, "height": self.screen.1},
            "video": {"width": self.video.0, "height": self.video.1},
            "clipboard": {
                "to_host": self.caps & caps::CLIPBOARD_TO_HOST != 0,
                "to_viewer": self.caps & caps::CLIPBOARD_TO_VIEWER != 0,
            },
        })
    }

    fn send(&self, m: ViewerMsg) -> Result<()> {
        if let Some(why) = self.shared.0.lock().ok().and_then(|s| s.ended.clone()) {
            bail!("session ended: {why}");
        }
        self.tx.as_ref().ok_or_else(|| anyhow!("closed"))?.send(m).map_err(|_| anyhow!("connection to host lost"))
    }

    fn tap(&self, keysym: u32) -> Result<()> {
        self.send(ViewerMsg::Input(InputEvent::Key { keysym, down: true }))?;
        std::thread::sleep(Duration::from_millis(10));
        self.send(ViewerMsg::Input(InputEvent::Key { keysym, down: false }))
    }

    /// Ping and wait for the pong: everything sent before has been read by the host.
    fn sync(&self, timeout: Duration) -> Result<()> {
        self.send(ViewerMsg::Ping { ts_us: SYNC_TS })?;
        let (m, cv) = &*self.shared;
        let g = m.lock().map_err(|_| anyhow!("poisoned"))?;
        let (g, res) = cv.wait_timeout_while(g, timeout, |s| !s.sync_seen && s.ended.is_none()).map_err(|_| anyhow!("poisoned"))?;
        if let Some(why) = &g.ended {
            bail!("session ended: {why}");
        }
        if res.timed_out() {
            bail!("host did not acknowledge within {}s", timeout.as_secs());
        }
        Ok(())
    }

    fn wait_frame(&self, timeout: Duration) -> Result<(u32, u32)> {
        let (m, cv) = &*self.shared;
        let g = m.lock().map_err(|_| anyhow!("poisoned"))?;
        let (g, _) = cv.wait_timeout_while(g, timeout, |s| s.frame.is_none() && s.ended.is_none()).map_err(|_| anyhow!("poisoned"))?;
        match (&g.frame, &g.ended) {
            (Some(f), _) => Ok((f.width, f.height)),
            (None, Some(why)) => bail!("session ended before a frame arrived: {why}"),
            (None, None) => bail!("no frame within {}s (is the host's screen available?)", timeout.as_secs()),
        }
    }

    /// Size of the picture coordinates refer to: the first decoded frame, else the
    /// size announced in `Welcome`.
    fn frame_dims(&self, timeout: Duration) -> (u32, u32) {
        self.wait_frame(timeout.min(Duration::from_secs(5))).unwrap_or(self.video)
    }

    fn screenshot(&self, timeout: Duration) -> Result<(u32, u32, Vec<u8>)> {
        self.wait_frame(timeout)?;
        let g = self.shared.0.lock().map_err(|_| anyhow!("poisoned"))?;
        let f = g.frame.as_ref().ok_or_else(|| anyhow!("no frame"))?;
        check_pixels(f.width, f.height)?;
        Ok((f.width, f.height, f.rgba.clone()))
    }

    fn wait_clipboard(&self, timeout: Duration) -> Option<String> {
        let (m, cv) = &*self.shared;
        let g = m.lock().ok()?;
        let (g, _) = cv.wait_timeout_while(g, timeout, |s| s.clip.is_none() && s.ended.is_none()).ok()?;
        g.clip.clone()
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(ViewerMsg::Bye);
        }
        if let Some(h) = self.writer.take() {
            let _ = h.join();
        }
        self.shutdown.shutdown();
        if let Some(h) = self.reader.take() {
            let _ = h.join();
        }
    }
}

// ------------------------------------------------------------------ PNG

/// Largest picture we copy and encode (32 Mpixel covers 8K).
pub const MAX_SCREENSHOT_PIXELS: u64 = 32 * 1024 * 1024;

pub fn check_pixels(w: u32, h: u32) -> Result<()> {
    if w as u64 * h as u64 > MAX_SCREENSHOT_PIXELS {
        bail!("refusing picture of {w}x{h}: over the {} Mpixel screenshot limit", MAX_SCREENSHOT_PIXELS / (1024 * 1024));
    }
    Ok(())
}

/// Encode tightly packed RGBA8 as an RGB PNG (alpha dropped: screens are opaque).
pub fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    check_pixels(w, h)?;
    if w == 0 || h == 0 || rgba.len() != w as usize * h as usize * 4 {
        bail!("bad picture: {w}x{h} with {} bytes", rgba.len());
    }
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    for px in rgba.chunks(4) {
        rgb.extend_from_slice(&px[..3]);
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut wr = enc.write_header()?;
        wr.write_image_data(&rgb)?;
        wr.finish()?;
    }
    Ok(out)
}

// ------------------------------------------------------------------ key combos

#[derive(Debug, PartialEq, Eq)]
pub struct Combo {
    /// Modifier keysyms, pressed in this order and released in reverse.
    pub mods: Vec<u32>,
    pub key: u32,
    /// The key is a single printable character.
    pub printable: bool,
}

const SHIFT: u32 = 0xffe1;
const CTRL: u32 = 0xffe3;
const ALT: u32 = 0xffe9;
const SUPER: u32 = 0xffeb;

/// Parse `ctrl+alt+Delete`, `shift+Tab`, `ctrl+c`, `F5`, `super+l`, `ctrl++` …
pub fn parse_combo(s: &str) -> Result<Combo> {
    let s = s.trim();
    if s.is_empty() {
        bail!("empty key combo");
    }
    let (head, last) = if s == "+" {
        ("", "+")
    } else if let Some(h) = s.strip_suffix("++") {
        (h, "+")
    } else {
        match s.rsplit_once('+') {
            Some((h, l)) => (h, l),
            None => ("", s),
        }
    };
    let mut mods = Vec::new();
    for m in head.split('+').map(str::trim).filter(|m| !m.is_empty()) {
        let k = match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => CTRL,
            "alt" | "option" => ALT,
            "shift" => SHIFT,
            "super" | "meta" | "win" | "windows" | "cmd" | "command" => SUPER,
            other => bail!("unknown modifier {other:?} (ctrl, alt, shift, super)"),
        };
        if mods.contains(&k) {
            bail!("modifier {m:?} given twice");
        }
        mods.push(k);
    }
    let last = last.trim();
    let mut chars = last.chars();
    let (key, printable) = match (chars.next(), chars.next()) {
        (Some(c), None) => {
            if c.is_control() {
                bail!("control character in key combo");
            }
            let lower = c.to_lowercase().next().unwrap_or(c);
            if lower != c && !mods.contains(&SHIFT) {
                mods.push(SHIFT); // "A" means shift+a
            }
            (if (lower as u32) < 0x100 { lower as u32 } else { 0x0100_0000 + lower as u32 }, true)
        }
        _ => (named_key(last)?, false),
    };
    Ok(Combo { mods, key, printable })
}

fn named_key(name: &str) -> Result<u32> {
    let l = name.to_ascii_lowercase();
    Ok(match l.as_str() {
        "enter" | "return" => 0xff0d,
        "esc" | "escape" => 0xff1b,
        "tab" => 0xff09,
        "backspace" => 0xff08,
        "delete" | "del" => 0xffff,
        "insert" | "ins" => 0xff63,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" | "pgup" | "page_up" => 0xff55,
        "pagedown" | "pgdn" | "page_down" => 0xff56,
        "up" => 0xff52,
        "down" => 0xff54,
        "left" => 0xff51,
        "right" => 0xff53,
        "space" => 0x20,
        "print" | "printscreen" => 0xff61,
        _ => {
            if let Some(n) = l.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=12).contains(n)) {
                0xffbe + n - 1
            } else {
                bail!("unknown key {name:?} (single character, F1-F12, Enter, Escape, Tab, Backspace, Delete, Home, End, PageUp, PageDown, Up, Down, Left, Right, Space)")
            }
        }
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn tempdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fd-agent-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn combos() {
        let c = parse_combo("ctrl+alt+Delete").unwrap();
        assert_eq!(c, Combo { mods: vec![CTRL, ALT], key: 0xffff, printable: false });
        assert_eq!(parse_combo("Return").unwrap().key, 0xff0d);
        assert_eq!(parse_combo("f5").unwrap().key, 0xffc2);
        assert_eq!(parse_combo("F12").unwrap().key, 0xffc9);
        let c = parse_combo("Ctrl+C").unwrap();
        assert_eq!((c.mods.clone(), c.key), (vec![CTRL, SHIFT], 'c' as u32));
        let c = parse_combo("super+l").unwrap();
        assert_eq!((c.mods, c.key, c.printable), (vec![SUPER], 'l' as u32, true));
        assert_eq!(parse_combo("ctrl++").unwrap(), Combo { mods: vec![CTRL], key: '+' as u32, printable: true });
        assert_eq!(parse_combo("+").unwrap().key, '+' as u32);
        assert_eq!(parse_combo("ж").unwrap().key, 0x0100_0000 + 'ж' as u32);
        assert_eq!(parse_combo("é").unwrap().key, 0xe9);
    }

    #[test]
    fn bad_combos() {
        for bad in ["", "ctrl+", "ctrl+ctrl+a", "hyper+a", "ctrl+Foo", "f13", "ctrl+\n"] {
            assert!(parse_combo(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn normalisation_covers_the_edges() {
        assert_eq!(norm(0, 1920), 0);
        assert_eq!(norm(1919, 1920), NORM_MAX);
        assert_eq!(norm(5000, 1920), NORM_MAX);
        let mid = norm(960, 1920) as i64;
        assert!((mid - 32785).abs() < 40);
        assert_eq!(norm(3, 1), 0);
    }

    #[test]
    fn png_roundtrip() {
        let (w, h) = (5u32, 3u32);
        let rgba: Vec<u8> = (0..w * h).flat_map(|i| [i as u8, 2 * i as u8, 255 - i as u8, 255]).collect();
        let png = encode_png(w, h, &rgba).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let dec = png::Decoder::new(std::io::Cursor::new(&png));
        let mut r = dec.read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size()];
        let info = r.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height, info.color_type), (w, h, png::ColorType::Rgb));
        for (i, px) in buf[..info.buffer_size()].chunks(3).enumerate() {
            assert_eq!(px, &rgba[i * 4..i * 4 + 3]);
        }
        assert!(encode_png(2, 2, &[0; 3]).is_err());
        assert!(encode_png(0, 2, &[]).is_err());
    }

    #[test]
    fn audit_never_contains_typed_text_or_clipboard() {
        let t = Action::Type { host: "h".into(), text: "hunter2-secret".into() };
        let c = Action::ClipboardSet { host: "h".into(), text: "clip-secret".into() };
        let k = Action::Key { host: "h".into(), combo: "p".into() };
        for a in [&t, &c, &k] {
            let d = a.audit_detail();
            assert!(!d.contains("secret") && !d.contains("hunter") && !d.contains("=p"), "{d}");
        }
        assert_eq!(t.audit_detail(), "chars=14");
        assert_eq!(c.audit_detail(), "bytes=11");
    }

    #[test]
    fn machines_listing_and_precheck() {
        let dir = tempdir("machines");
        let key = [7u8; 32];
        std::fs::write(dir.join("known_hosts"), format!("# c\nbox:47801 {}\nbad line\n", data_encoding::HEXLOWER.encode(&key))).unwrap();
        let m = known_machines(&dir).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].label, "box:47801");
        let fp = m[0].fingerprint.clone();
        let j = machines(&dir, Some(&[normalize_fingerprint(&fp)])).unwrap();
        assert_eq!(j["machines"][0]["name"], "box");
        assert_eq!(j["machines"][0]["allowed"], true);
        let t = |expect: Option<&str>, allow: Option<Vec<String>>| Target {
            dir: &dir,
            expect_fp: expect.map(String::from),
            allow,
            timeout: Duration::from_secs(1),
            source: "test",
            recheck: None,
        };
        assert!(precheck(&t(None, None), "box").is_ok());
        assert!(precheck(&t(None, None), "other").unwrap_err().to_string().contains("not pinned"));
        assert!(precheck(&t(Some("AAAA-AAAA"), None), "box").is_err());
        assert!(precheck(&t(None, Some(vec![])), "box").unwrap_err().to_string().contains("allowlist"));
        assert!(precheck(&t(None, Some(vec![normalize_fingerprint(&fp)])), "box").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lone_printable_keys_are_never_audited() {
        for combo in ["P", "shift+a", "Ж", "p", "shift+Ж", "7"] {
            let d = Action::Key { host: "h".into(), combo: combo.into() }.audit_detail();
            assert_eq!(d, "key=<printable>", "{combo}");
        }
        // with a real modifier or a named key the combo is useful and safe to log
        assert_eq!(Action::Key { host: "h".into(), combo: "ctrl+c".into() }.audit_detail(), "combo=ctrl+c");
        assert_eq!(Action::Key { host: "h".into(), combo: "Return".into() }.audit_detail(), "combo=Return");
    }

    #[test]
    fn error_classes_do_not_echo_input() {
        let e = parse_combo("ctrl+SecretKey").unwrap_err();
        assert!(format!("{e:#}").contains("SecretKey"), "premise: the raw error echoes the combo");
        assert_eq!(error_class(&e), "invalid_input");
        assert_eq!(error_class(&anyhow!("host x is not pinned and no fingerprint")), "not_pinned");
        assert_eq!(error_class(&anyhow!("something odd with hunter2")), "error");
    }

    #[test]
    fn audit_values_have_no_control_characters() {
        let dir = tempdir("auditclean");
        let a = Action::Screenshot { host: "bo\nx\x1b[31m\"y z".into(), out: None, base64: false };
        audit(&dir, "test", &a, "outcome=error\nINJECTED");
        let log = std::fs::read_to_string(dir.join("audit.log")).unwrap();
        assert_eq!(log.lines().count(), 1, "{log:?}");
        assert!(!log.contains('\x1b') && !log.contains("\"y"), "{log:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pixel_cap() {
        assert!(check_pixels(7680, 4320).is_ok());
        assert!(check_pixels(8192, 8192).is_err());
        assert!(encode_png(8192, 8192, &[]).unwrap_err().to_string().contains("limit"));
    }

    #[test]
    fn cli_rate_limit_file() {
        let dir = tempdir("ratefile");
        assert!(rate_check_file(&dir, 2) && rate_check_file(&dir, 2));
        assert!(!rate_check_file(&dir, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kill_switch_fails_closed_when_unreadable() {
        // A path component that is a file makes stat fail with NotADirectory, not NotFound.
        let dir = tempdir("killclosed");
        let file = dir.join("afile");
        std::fs::write(&file, "").unwrap();
        let why = kill_switch(&file).expect("must fail closed");
        assert!(why.contains("cannot be checked"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kill_switch_file() {
        let dir = tempdir("kill");
        assert!(kill_switch(&dir).is_none());
        std::fs::write(dir.join(KILL_NAME), "").unwrap();
        assert!(kill_switch(&dir).unwrap().contains("kill switch"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
