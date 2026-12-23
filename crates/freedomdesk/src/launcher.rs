//! GUI launcher: saved machines, connect, first-connection fingerprint check,
//! then the remote session in the same window. Used by the macOS .app and by
//! `freedomdesk` with no arguments on any platform.

use crate::platform::{self, Platform};
use crate::theme;
use crate::viewer::{
    self, format_connect_error, ConnectOpts, ConnectUi, Connected, ShowResult, TrustPrompt,
    ViewerApp,
};
use anyhow::{bail, Context, Result};
use eframe::egui;
use fd_crypto::{normalize_fingerprint, ShutdownHandle};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ------------------------------------------------------------ saved machines

/// One saved machine. Stored as `name<TAB>address<TAB>fingerprint` lines in
/// `<config>/machines` (0600). The fingerprint, once set, is enforced on every
/// connect, exactly like `--expect-fingerprint`.
#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    pub name: String,
    pub address: String,
    pub fingerprint: Option<String>,
}

const FP_LEN: usize = 24; // base32 chars of a fingerprint (120 bits)

/// Canonical `XXXX-XXXX-…` form, or an error if it is not a fingerprint.
pub fn parse_fingerprint(s: &str) -> Result<Option<String>> {
    let n = normalize_fingerprint(s);
    if n.is_empty() {
        return Ok(None);
    }
    if n.len() != FP_LEN
        || !n
            .chars()
            .all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c))
    {
        bail!("a fingerprint is 24 letters/digits, like ABCD-EFGH-IJKL-MNOP-QRST-UVWX");
    }
    let groups: Vec<String> = n
        .as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect();
    Ok(Some(groups.join("-")))
}

impl Machine {
    /// Validate and normalise user input.
    pub fn new(name: &str, address: &str, fingerprint: &str) -> Result<Machine> {
        let name = crate::consent::sanitize(name.trim(), 64);
        let address = address.trim().to_string();
        if address.is_empty() {
            bail!("address is empty");
        }
        if address.len() > 255 || address.chars().any(|c| c.is_whitespace() || c.is_control()) {
            bail!("address must be a host name or IP, optionally with :port");
        }
        let name = if name.is_empty() {
            address.clone()
        } else {
            name
        };
        Ok(Machine {
            name,
            address,
            fingerprint: parse_fingerprint(fingerprint)?,
        })
    }
}

fn machines_path(dir: &Path) -> PathBuf {
    dir.join("machines")
}

pub fn load_machines(dir: &Path) -> Result<Vec<Machine>> {
    let text = match std::fs::read_to_string(machines_path(dir)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).context("reading machines"),
    };
    let mut out = Vec::new();
    for line in text.lines() {
        // Comments are whole lines without a tab (a name may start with '#').
        if line.trim().is_empty() || (line.starts_with('#') && !line.contains('\t')) {
            continue;
        }
        let mut f = line.split('\t');
        let (name, addr, fp) = (
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
        );
        match Machine::new(name, addr, fp) {
            Ok(m) => out.push(m),
            Err(e) => log::warn!("skipping bad line in machines file: {e:#}"),
        }
    }
    Ok(out)
}

pub fn save_machines(dir: &Path, machines: &[Machine]) -> Result<()> {
    let mut text = String::from("# FreedomDesk saved machines: name<TAB>address<TAB>fingerprint\n");
    for m in machines {
        // Fields were validated: no tabs/newlines can be in them.
        let fp = m.fingerprint.as_deref().unwrap_or("");
        text += &format!("{}\t{}\t{fp}\n", m.name, m.address);
    }
    write_private(&machines_path(dir), &text)
}

/// Atomically replace `path` with a file only the owner can read.
pub fn write_private(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp); // a stale tmp could carry looser permissions
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    fd_crypto::restrict_to_owner(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Apply a machine edit to the saved relay tokens: move the token when the
/// address changed, store a newly typed one, or forget it on request.
fn update_saved_token(
    dir: &Path,
    old_address: Option<&str>,
    new_address: &str,
    typed: &str,
    clear: bool,
) -> Result<()> {
    if let Some(old) = old_address {
        if clear {
            crate::relay::set_saved_token(dir, old, None)?;
        } else {
            crate::relay::rename_saved_token(dir, old, new_address)?;
        }
    }
    if !new_address.starts_with("relay://") {
        return crate::relay::set_saved_token(dir, new_address, None);
    }
    if clear && typed.is_empty() {
        return crate::relay::set_saved_token(dir, new_address, None);
    }
    if !typed.is_empty() {
        crate::relay::set_saved_token(dir, new_address, Some(typed))?;
    }
    Ok(())
}

// ------------------------------------------------------------ connect worker

enum WorkerMsg {
    Status(String),
    Trust(TrustPrompt, Sender<bool>),
    Done(Result<Connected>),
}

/// Cancel flag and the socket to shut down, under one lock so neither side
/// can miss the other.
#[derive(Default)]
struct CancelState {
    cancelled: bool,
    socket: Option<ShutdownHandle>,
}

type Cancel = Arc<Mutex<CancelState>>;

struct GuiUi {
    tx: Sender<WorkerMsg>,
    ctx: egui::Context,
    cancel: Cancel,
}

impl ConnectUi for GuiUi {
    fn status(&mut self, msg: &str) {
        log::info!("{msg}");
        let _ = self.tx.send(WorkerMsg::Status(msg.to_string()));
        self.ctx.request_repaint();
    }
    fn trust(&mut self, p: &TrustPrompt) -> bool {
        let (rtx, rrx) = mpsc::channel();
        if self
            .tx
            .send(WorkerMsg::Trust(
                TrustPrompt {
                    label: p.label.clone(),
                    fingerprint: p.fingerprint.clone(),
                },
                rtx,
            ))
            .is_err()
        {
            return false;
        }
        self.ctx.request_repaint();
        rrx.recv().unwrap_or(false) // launcher dropped the sender (cancel) = no
    }
    fn cancel_handle(&mut self, h: ShutdownHandle) {
        let mut c = self.cancel.lock().unwrap();
        if c.cancelled {
            h.shutdown();
        }
        c.socket = Some(h);
    }
    fn cancelled(&self) -> bool {
        self.cancel.lock().unwrap().cancelled
    }
}

struct Connecting {
    machine: Machine,
    /// Index in the saved list, or None for a quick connect.
    index: Option<usize>,
    rx: Receiver<WorkerMsg>,
    status: String,
    trust: Option<(TrustPrompt, Sender<bool>)>,
    cancel: Cancel,
    /// >0 while auto-reconnecting after a drop.
    reconnect_attempt: u32,
    /// Wait until this time before spawning the next dial (backoff).
    retry_after: Option<Instant>,
}

fn reconnect_backoff(attempt: u32) -> Duration {
    let secs = 1u64 << attempt.min(5);
    Duration::from_secs(secs.min(30))
}

impl Connecting {
    fn abort(&self) {
        let mut c = self.cancel.lock().unwrap();
        c.cancelled = true;
        if let Some(h) = &c.socket {
            h.shutdown();
        }
    }
}

// ------------------------------------------------------------ app

struct Editor {
    /// None = adding a new machine.
    index: Option<usize>,
    name: String,
    address: String,
    fingerprint: String,
    /// New relay token typed in (masked). Empty = keep the saved one.
    relay_token: String,
    /// A token is already saved for the address being edited.
    has_token: bool,
    /// User asked to forget the saved token.
    clear_token: bool,
    /// Computer type picked by the user. None = guess from name and address.
    platform: Option<Platform>,
    error: Option<String>,
}

impl Editor {
    /// Add dialog, optionally prefilled. Nothing is stored until Save.
    fn add(name: &str, address: &str) -> Editor {
        Editor {
            index: None,
            name: name.into(),
            address: address.into(),
            fingerprint: String::new(),
            relay_token: String::new(),
            has_token: false,
            clear_token: false,
            platform: None,
            error: None,
        }
    }
}

/// Suggestions shown while the list is empty: (name, address). The Mac mini's
/// address depends on the network, so the user fills that in.
const QUICK_ADD: [(&str, &str); 3] = [
    ("Mac mini", ""),
    ("the20th", "the20th"),
    ("the21th", "the21th"),
];

enum CardAction {
    Connect,
    Edit,
    Remove,
}

enum Screen {
    Launcher,
    Connecting(Box<Connecting>),
    Session(Box<ViewerApp>),
}

pub struct FdApp {
    dir: PathBuf,
    my_fingerprint: String,
    machines: Vec<Machine>,
    /// Computer types picked by hand, by address.
    platforms: platform::Overrides,
    logo: egui::TextureHandle,
    screen: Screen,
    editor: Option<Editor>,
    confirm_remove: Option<usize>,
    quick: String,
    error: Option<String>,
    notice: Option<String>,
    /// The machines file exists but could not be read: never overwrite it.
    load_failed: bool,
    /// Machine for an in-flight or recent session (reconnect after drop).
    session_machine: Option<(Machine, Option<usize>)>,
}

const TITLE: &str = "FreedomDesk";

impl FdApp {
    fn new(dir: &Path, conn: Option<Connected>, ctx: &egui::Context) -> FdApp {
        let my_fingerprint = crate::load_identity(dir)
            .map(|i| i.fingerprint())
            .unwrap_or_else(|e| format!("(error: {e:#})"));
        let (machines, error) = match load_machines(dir) {
            Ok(m) => (m, None),
            Err(e) => (
                Vec::new(),
                Some(format!(
                    "{e:#} — saved machines are read-only until this is fixed"
                )),
            ),
        };
        let load_failed = error.is_some();
        let mut app = FdApp {
            dir: dir.to_path_buf(),
            my_fingerprint,
            machines,
            platforms: platform::load_overrides(dir),
            logo: theme::load_logo(ctx),
            screen: Screen::Launcher,
            editor: None,
            confirm_remove: None,
            quick: String::new(),
            error,
            notice: None,
            load_failed,
            session_machine: None,
        };
        if let Some(c) = conn {
            app.enter_session(c, ctx);
        }
        app
    }

    fn enter_session(&mut self, conn: Connected, ctx: &egui::Context) {
        // The launcher window is small; grow it for the remote screen.
        let (vw, vh) = conn.video_size();
        let cur = ctx
            .input(|i| i.viewport().inner_rect)
            .map(|r| r.size())
            .unwrap_or_default();
        let mon = ctx
            .input(|i| i.viewport().monitor_size)
            .unwrap_or(egui::vec2(1600.0, 1000.0));
        let want = egui::vec2((vw as f32).min(mon.x * 0.85), (vh as f32).min(mon.y * 0.85));
        if cur.x < want.x && cur.y < want.y {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(want));
        }
        match ViewerApp::start(conn, ctx) {
            Ok(v) => self.screen = Screen::Session(Box::new(v)),
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    fn save(&mut self) {
        if self.load_failed {
            return;
        }
        if let Err(e) = save_machines(&self.dir, &self.machines) {
            self.error = Some(format!("could not save machines: {e:#}"));
        }
    }

    fn start_connect(&mut self, machine: Machine, index: Option<usize>, ctx: &egui::Context) {
        self.error = None;
        self.notice = None;
        self.spawn_connect(machine, index, 0, None, ctx);
    }

    fn start_reconnect(
        &mut self,
        machine: Machine,
        index: Option<usize>,
        reason: &str,
        ctx: &egui::Context,
    ) {
        self.error = None;
        self.notice = Some(format!("Session dropped — reconnecting… ({reason})"));
        self.spawn_connect(machine, index, 1, None, ctx);
    }

    fn schedule_reconnect(
        &mut self,
        machine: Machine,
        index: Option<usize>,
        attempt: u32,
        err: &anyhow::Error,
        ctx: &egui::Context,
    ) {
        let wait = reconnect_backoff(attempt);
        let msg = format_connect_error(err);
        self.spawn_connect(machine, index, attempt, Some(Instant::now() + wait), ctx);
        if let Screen::Connecting(c) = &mut self.screen {
            c.status = format!("{msg} — retry in {}s", wait.as_secs().max(1));
        }
    }

    fn spawn_connect(
        &mut self,
        machine: Machine,
        index: Option<usize>,
        reconnect_attempt: u32,
        retry_after: Option<Instant>,
        ctx: &egui::Context,
    ) {
        let (tx, rx) = mpsc::channel();
        let cancel: Cancel = Arc::default();
        if retry_after.is_none() {
            let mut ui = GuiUi {
                tx: tx.clone(),
                ctx: ctx.clone(),
                cancel: cancel.clone(),
            };
            let relay = crate::relay::parse_relay_address(&machine.address).map(|(_, r)| r);
            let opts = ConnectOpts {
                host: machine.address.clone(),
                expect_fingerprint: machine.fingerprint.clone(),
                name: None,
                clipboard: false,
                relay,
            };
            let dir = self.dir.clone();
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                let r = viewer::connect(&dir, &opts, &mut ui);
                let _ = tx.send(WorkerMsg::Done(r));
                ctx2.request_repaint();
            });
        }
        let status = if reconnect_attempt > 0 {
            format!("Reconnecting to {} …", machine.address)
        } else {
            format!("Connecting to {} …", machine.address)
        };
        self.screen = Screen::Connecting(Box::new(Connecting {
            status,
            machine,
            index,
            rx,
            trust: None,
            cancel,
            reconnect_attempt,
            retry_after,
        }));
    }

    fn maybe_spawn_delayed_connect(&mut self, ctx: &egui::Context) {
        let due = match &self.screen {
            Screen::Connecting(c) => {
                let Some(until) = c.retry_after else {
                    return;
                };
                if Instant::now() < until {
                    return;
                }
                Some((c.machine.clone(), c.index, c.reconnect_attempt))
            }
            _ => None,
        };
        let Some((machine, index, attempt)) = due else {
            return;
        };
        self.spawn_connect(machine, index, attempt, None, ctx);
    }

    /// Drain worker messages. Returns a finished connection, if any.
    fn poll_connect(&mut self) -> Option<Result<(Connected, Machine, Option<usize>)>> {
        let Screen::Connecting(c) = &mut self.screen else {
            return None;
        };
        while let Ok(m) = c.rx.try_recv() {
            match m {
                WorkerMsg::Status(s) => c.status = s,
                WorkerMsg::Trust(p, reply) => c.trust = Some((p, reply)),
                WorkerMsg::Done(r) => {
                    return Some(r.map(|conn| (conn, c.machine.clone(), c.index)))
                }
            }
        }
        None
    }

    fn connected(
        &mut self,
        conn: Connected,
        mut machine: Machine,
        index: Option<usize>,
        ctx: &egui::Context,
    ) {
        self.session_machine = Some((machine.clone(), index));
        // Remember what we learned: the pinned fingerprint, and quick connects.
        let fp = parse_fingerprint(&conn.host_fingerprint).ok().flatten();
        match index {
            Some(i) if i < self.machines.len() && self.machines[i] == machine => {
                if self.machines[i].fingerprint.is_none() {
                    self.machines[i].fingerprint = fp;
                    self.save();
                }
            }
            _ => {
                if !self.machines.iter().any(|m| m.address == machine.address) {
                    if machine.name == machine.address && !conn.host_name.is_empty() {
                        machine.name = crate::consent::sanitize(&conn.host_name, 64);
                    }
                    machine.fingerprint = machine.fingerprint.or(fp);
                    self.machines.push(machine);
                    self.save();
                }
            }
        }
        self.enter_session(conn, ctx);
    }

    fn platform_of(&self, m: &Machine) -> Platform {
        let picked = self.platforms.get(&m.address).copied();
        picked.unwrap_or_else(|| Platform::detect(&m.name, &m.address))
    }

    /// Record (or with None, forget) the picked type for an address, and drop
    /// entries whose machine is gone.
    fn set_platform(&mut self, address: &str, picked: Option<Platform>) {
        let before = self.platforms.clone();
        match picked {
            Some(p) => self.platforms.insert(address.to_string(), p),
            None => self.platforms.remove(address),
        };
        let machines = &self.machines;
        self.platforms
            .retain(|a, _| machines.iter().any(|m| m.address == *a));
        if self.platforms != before && !self.load_failed {
            if let Err(e) = platform::save_overrides(&self.dir, &self.platforms) {
                self.error = Some(format!("{e:#}"));
            }
        }
    }

    // -------------------------------------------------------- drawing

    fn launcher_ui(&mut self, ctx: &egui::Context) {
        let mut connect: Option<(Machine, Option<usize>)> = None;
        let idle = self.editor.is_none() && self.confirm_remove.is_none();
        theme::brand_header(ctx, &self.logo, |ui| {
            if theme::header_button(ui, "+ Add machine", idle).clicked() {
                self.editor = Some(Editor::add("", ""));
            }
        });
        self.this_device_ui(ctx);
        egui::TopBottomPanel::bottom("fd-quick")
            .frame(
                egui::Frame::side_top_panel(&ctx.style())
                    .inner_margin(egui::Margin::symmetric(14, 8)),
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(idle, |ui| {
                    if let Some(c) = self.quick_connect_ui(ui) {
                        connect = Some(c);
                    }
                });
            });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin {
                    left: 14,
                    right: 6,
                    top: 10,
                    bottom: 10,
                }),
            )
            .show(ctx, |ui| {
                // Keep a gutter at the right edge for the scroll bar.
                let width = ui.available_width() - 8.0;
                if self.error.is_some() || self.notice.is_some() {
                    ui.scope(|ui| {
                        ui.set_max_width(width);
                        if let Some(e) = &self.error {
                            theme::banner(ui, e, theme::palette(ui).bad);
                        }
                        if let Some(n) = &self.notice {
                            theme::banner(ui, n, theme::palette(ui).warn);
                        }
                    });
                }
                ui.add_enabled_ui(idle, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            ui.set_max_width(width);
                            if self.machines.is_empty() {
                                self.empty_ui(ui);
                            }
                            let mut action = None;
                            for (i, m) in self.machines.iter().enumerate() {
                                let clicked =
                                    ui.push_id(i, |ui| machine_card(ui, m, self.platform_of(m)));
                                if let Some(a) = clicked.inner {
                                    action = Some((i, a));
                                }
                            }
                            match action {
                                Some((i, CardAction::Connect)) => {
                                    connect = Some((self.machines[i].clone(), Some(i)))
                                }
                                Some((i, CardAction::Edit)) => self.edit_machine(i),
                                Some((i, CardAction::Remove)) => self.confirm_remove = Some(i),
                                None => {}
                            }
                        });
                });
            });

        self.editor_window(ctx);
        self.remove_window(ctx);
        if let Some((m, i)) = connect {
            self.start_connect(m, i, ctx);
        }
    }

    /// Footer: this device's own fingerprint.
    fn this_device_ui(&self, ctx: &egui::Context) {
        const HELP: &str = "Give this to a host owner so they can authorize you.";
        egui::TopBottomPanel::bottom("fd-me")
            .frame(
                egui::Frame::side_top_panel(&ctx.style())
                    .inner_margin(egui::Margin::symmetric(14, 5)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.weak("This device:");
                    ui.monospace(&self.my_fingerprint).on_hover_text(HELP);
                    if ui.small_button("Copy").on_hover_text(HELP).clicked() {
                        ctx.copy_text(self.my_fingerprint.clone());
                    }
                    ui.add(egui::Label::new(egui::RichText::new(HELP).weak()).truncate());
                });
            });
    }

    fn quick_connect_ui(&mut self, ui: &mut egui::Ui) -> Option<(Machine, Option<usize>)> {
        ui.horizontal(|ui| {
            ui.strong("Quick connect");
            let width = (ui.available_width() - 90.0).clamp(120.0, 360.0);
            let field = egui::TextEdit::singleline(&mut self.quick)
                .hint_text("name or IP[:port]")
                .margin(egui::Margin::symmetric(8, 5))
                .desired_width(width);
            let r = ui.add(field);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui.button("Connect").clicked();
            if !(clicked || enter) || self.quick.trim().is_empty() {
                return None;
            }
            match Machine::new("", &self.quick, "") {
                Ok(m) => {
                    self.quick.clear();
                    // Same address as a saved machine: use it, so its pinned fingerprint applies.
                    Some(
                        match self.machines.iter().position(|s| s.address == m.address) {
                            Some(i) => (self.machines[i].clone(), Some(i)),
                            None => (m, None),
                        },
                    )
                }
                Err(e) => {
                    self.error = Some(format!("{e:#}"));
                    None
                }
            }
        })
        .inner
    }

    /// No saved machines yet: say so and offer suggestions that prefill the
    /// Add dialog.
    fn empty_ui(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.12).min(40.0));
            ui.heading("Add your first machine");
            ui.weak("Pick a suggestion, add your own, or type an address below.");
        });
        ui.add_space(10.0);
        let gap = ui.spacing().item_spacing.x;
        let width = ((ui.available_width() - 2.0 * gap) / 3.0).min(190.0);
        let row = 3.0 * width + 2.0 * gap;
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - row) / 2.0 - gap).max(0.0));
            for (name, address) in QUICK_ADD {
                if suggestion(ui, name, Platform::detect(name, address), width).clicked() {
                    self.editor = Some(Editor::add(name, address));
                }
            }
        });
    }

    fn edit_machine(&mut self, i: usize) {
        let m = &self.machines[i];
        self.editor = Some(Editor {
            index: Some(i),
            name: m.name.clone(),
            address: m.address.clone(),
            fingerprint: m.fingerprint.clone().unwrap_or_default(),
            relay_token: String::new(),
            has_token: crate::relay::saved_token(&self.dir, &m.address).is_some(),
            clear_token: false,
            platform: self.platforms.get(&m.address).copied(),
            error: None,
        });
    }

    fn editor_window(&mut self, ctx: &egui::Context) {
        let Some(ed) = &mut self.editor else { return };
        let mut close = false;
        let mut save: Option<Machine> = None;
        dialog(if ed.index.is_some() {
            "Edit machine"
        } else {
            "Add machine"
        })
        .show(ctx, |ui| {
            // Scrolls when the window is at its minimum size.
            let max = (ctx.content_rect().height() - 120.0).max(100.0);
            egui::ScrollArea::vertical().max_height(max).show(ui, |ui| {
                editor_fields(ui, ed);
                if let Some(e) = &ed.error {
                    theme::banner(ui, e, theme::palette(ui).bad);
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if theme::primary_button(ui, "Save").clicked() {
                    match Machine::new(&ed.name, &ed.address, &ed.fingerprint) {
                        Ok(m)
                            if m.address.starts_with("relay://")
                                && crate::relay::parse_relay_address(&m.address).is_none() =>
                        {
                            ed.error = Some(
                                "relay address must look like relay://SESSION@wss://host/path"
                                    .into(),
                            );
                        }
                        Ok(m) => save = Some(m),
                        Err(e) => ed.error = Some(format!("{e:#}")),
                    }
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        if let Some(m) = save {
            let index = ed.index;
            let platform = ed.platform;
            let old_address = index
                .and_then(|i| self.machines.get(i))
                .map(|o| o.address.clone());
            let token = std::mem::take(&mut ed.relay_token);
            let clear = ed.clear_token;
            if let Err(e) = update_saved_token(
                &self.dir,
                old_address.as_deref(),
                &m.address,
                token.trim(),
                clear,
            ) {
                ed.error = Some(format!("{e:#}"));
                ed.relay_token = token;
                return;
            }
            let address = m.address.clone();
            match index {
                Some(i) if i < self.machines.len() => self.machines[i] = m,
                _ => self.machines.push(m),
            }
            self.save();
            self.set_platform(&address, platform);
            close = true;
        }
        if close {
            self.editor = None;
        }
    }

    fn remove_window(&mut self, ctx: &egui::Context) {
        let Some(i) = self.confirm_remove else { return };
        let Some(m) = self.machines.get(i) else {
            self.confirm_remove = None;
            return;
        };
        let name = m.name.clone();
        let (mut yes, mut no) = (false, false);
        dialog("Remove machine").show(ctx, |ui| {
            ui.label(format!("Remove “{name}” from the list?"));
            ui.weak("Its pinned key stays in known_hosts.");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let red = theme::palette(ui).bad;
                yes = ui
                    .button(egui::RichText::new("Remove").color(red).strong())
                    .clicked();
                no = ui.button("Cancel").clicked();
            });
        });
        if yes {
            let gone = self.machines.remove(i);
            // Forget its relay token unless another saved machine uses the same address.
            if !self.machines.iter().any(|o| o.address == gone.address) {
                if let Err(e) = crate::relay::set_saved_token(&self.dir, &gone.address, None) {
                    self.error = Some(format!("could not forget relay token: {e:#}"));
                }
            }
            self.save();
            let kept = self.platforms.get(&gone.address).copied();
            self.set_platform(&gone.address, kept);
        }
        if yes || no {
            self.confirm_remove = None;
        }
    }

    fn connecting_ui(&mut self, ctx: &egui::Context) {
        let Screen::Connecting(c) = &self.screen else {
            return;
        };
        let platform = self.platform_of(&c.machine);
        theme::brand_header(ctx, &self.logo, |_| {});
        let Screen::Connecting(c) = &mut self.screen else {
            return;
        };
        let mut cancel = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            let color = platform.color(ui.visuals().dark_mode);
            let width = (ui.available_width() - 24.0).min(460.0);
            ui.add_space(((ui.available_height() - 190.0) / 2.5).max(4.0));
            ui.vertical_centered(|ui| {
                ui.set_max_width(width);
                theme::card(ui, color, |ui| {
                    ui.set_width(ui.available_width());
                    machine_heading(ui, &c.machine, platform);
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(20.0).color(color));
                        let relay = c.machine.address.starts_with("relay://");
                        theme::badge(ui, if relay { "Via relay" } else { "Direct" }, color);
                        ui.add(egui::Label::new(&c.status).wrap());
                    });
                    ui.add_space(4.0);
                    ui.vertical_centered(|ui| cancel = ui.button("Cancel").clicked());
                });
            });
        });
        if let Some((p, reply)) = &c.trust {
            let mut answer = None;
            dialog("New machine — check its fingerprint").show(ctx, |ui| {
                ui.set_width(410.0);
                ui.label(format!("First connection to {}. It identifies itself as:", p.label));
                egui::Frame::NONE
                    .fill(ui.visuals().faint_bg_color)
                    .corner_radius(8)
                    .inner_margin(10)
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(egui::RichText::new(&p.fingerprint).monospace().size(20.0).strong());
                        });
                    });
                ui.label("Compare it with the fingerprint shown on that machine\n(`freedomdesk id`, or read out over the phone).");
                ui.colored_label(ui.visuals().warn_fg_color, "Only continue if they are identical.");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if theme::primary_button(ui, "They match — trust and connect").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(false);
                    }
                });
            });
            if let Some(a) = answer {
                let _ = reply.send(a);
                c.trust = None;
                if !a {
                    cancel = true;
                }
            }
        }
        if cancel {
            c.abort();
            self.screen = Screen::Launcher;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

/// Centered, fixed dialog window.
fn dialog(title: &str) -> egui::Window<'_> {
    egui::Window::new(egui::RichText::new(title).size(16.0).strong())
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
}

fn editor_fields(ui: &mut egui::Ui, ed: &mut Editor) {
    const WIDTH: f32 = 300.0;
    egui::Grid::new("fd-edit")
        .num_columns(2)
        .spacing([10.0, 7.0])
        .show(ui, |ui| {
            ui.label("Name");
            ui.add(
                egui::TextEdit::singleline(&mut ed.name)
                    .hint_text("Mum's laptop")
                    .desired_width(WIDTH),
            );
            ui.end_row();
            ui.label("Address");
            let hint = "100.x.y.z, name[:port], or relay://session@host";
            ui.add(
                egui::TextEdit::singleline(&mut ed.address)
                    .hint_text(hint)
                    .desired_width(WIDTH),
            );
            ui.end_row();
            ui.label("Computer");
            let guess = format!("Auto ({})", Platform::detect(&ed.name, &ed.address).label());
            egui::ComboBox::from_id_salt("fd-platform")
                .selected_text(ed.platform.map_or(guess.clone(), |p| p.label().into()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut ed.platform, None, &guess);
                    for p in Platform::ALL {
                        let label =
                            egui::RichText::new(p.label()).color(p.color(ui.visuals().dark_mode));
                        ui.selectable_value(&mut ed.platform, Some(p), label);
                    }
                });
            ui.end_row();
            ui.label("Fingerprint");
            ui.add(
                egui::TextEdit::singleline(&mut ed.fingerprint)
                    .hint_text("optional: XXXX-XXXX-…")
                    .font(egui::TextStyle::Monospace)
                    .desired_width(WIDTH),
            );
            ui.end_row();
            if ed.address.trim().starts_with("relay://") {
                ui.label("Relay token");
                ui.vertical(|ui| {
                    let hint = if ed.has_token && !ed.clear_token {
                        "saved — leave empty to keep it"
                    } else {
                        "viewer token from the relay pairing"
                    };
                    ui.add(
                        egui::TextEdit::singleline(&mut ed.relay_token)
                            .password(true)
                            .hint_text(hint)
                            .desired_width(WIDTH),
                    );
                    if ed.has_token {
                        ui.checkbox(&mut ed.clear_token, "Forget the saved token");
                    }
                });
                ui.end_row();
            }
        });
    ui.weak("Fingerprint: run `freedomdesk id` on that machine. Leave it empty to check it on the first connection; it is saved after that.");
}

/// One saved machine: glyph, name, address and badges, with its buttons.
fn machine_card(ui: &mut egui::Ui, m: &Machine, platform: Platform) -> Option<CardAction> {
    let mut action = None;
    let color = platform.color(ui.visuals().dark_mode);
    theme::card(ui, color, |ui| {
        let size = egui::vec2(ui.available_width(), 44.0);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(size, layout, |ui| {
            if ui.button("Remove").clicked() {
                action = Some(CardAction::Remove);
            }
            if ui.button("Edit").clicked() {
                action = Some(CardAction::Edit);
            }
            if theme::primary_button(ui, "Connect").clicked() {
                action = Some(CardAction::Connect);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                machine_heading(ui, m, platform);
            });
        });
    });
    action
}

/// Glyph tile, then name + platform badge over address + pin badge.
fn machine_heading(ui: &mut egui::Ui, m: &Machine, platform: Platform) {
    ui.horizontal(|ui| {
        theme::platform_tile(ui, platform, 42.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.spacing_mut().interact_size.y = 0.0; // rows as tall as their text
            let p = theme::palette(ui);
            let gap = ui.spacing().item_spacing.x;
            let color = platform.color(ui.visuals().dark_mode);
            let name = egui::RichText::new(&m.name).size(15.0).strong();
            text_and_badge(ui, name, platform.label(), |ui| {
                theme::badge(ui, platform.label(), color);
            });

            let (pin, pin_color) = match m.fingerprint {
                Some(_) => ("Pinned", p.good),
                None => ("Not pinned", p.warn),
            };
            let address = egui::RichText::new(&m.address).weak();
            text_and_badge(ui, address, pin, |ui| {
                let r = theme::badge(ui, pin, pin_color);
                match &m.fingerprint {
                    Some(fp) => {
                        r.on_hover_text(format!(
                            "{fp}\nPinned host fingerprint: the connection is refused if the host presents another key."
                        ));
                        // The fingerprint itself, where there is room for it.
                        let font = egui::FontId::monospace(11.0);
                        if theme::text_width(ui, fp, font.clone()) + gap < ui.available_width() {
                            ui.label(egui::RichText::new(fp).font(font).weak());
                        }
                    }
                    None => {
                        r.on_hover_text("Its fingerprint is checked on the first connection and pinned after that.");
                    }
                }
            });
        });
    });
}

/// A line of text that gives way (…) so the badge after it always fits.
fn text_and_badge(
    ui: &mut egui::Ui,
    text: egui::RichText,
    badge: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        let room =
            ui.available_width() - theme::badge_width(ui, badge) - ui.spacing().item_spacing.x;
        ui.scope(|ui| {
            ui.set_max_width(room.max(20.0));
            ui.add(egui::Label::new(text).truncate());
        });
        add(ui);
    });
}

/// Quick-add tile shown while the machine list is empty.
fn suggestion(ui: &mut egui::Ui, name: &str, platform: Platform, width: f32) -> egui::Response {
    let color = platform.color(ui.visuals().dark_mode);
    let height = 78.0;
    let r = ui.add(
        egui::Button::new("")
            .min_size(egui::vec2(width, height))
            .corner_radius(10),
    );
    r.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, r.enabled(), format!("Add {name}"))
    });
    let glyph = egui::Rect::from_center_size(
        r.rect.center_top() + egui::vec2(0.0, 26.0),
        egui::vec2(32.0, 32.0),
    );
    platform.paint_glyph(ui.painter(), glyph, color);
    let font = egui::FontId::proportional(13.5);
    let at = r.rect.center_bottom() - egui::vec2(0.0, 18.0);
    ui.painter().text(
        at,
        egui::Align2::CENTER_CENTER,
        format!("+ {name}"),
        font,
        ui.visuals().text_color(),
    );
    r.on_hover_text("Opens the Add dialog with this filled in")
}

impl eframe::App for FdApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.maybe_spawn_delayed_connect(ctx);
        if let Some(r) = self.poll_connect() {
            match r {
                Ok((conn, m, i)) => {
                    self.notice = None;
                    self.connected(conn, m, i, ctx);
                }
                Err(e) => {
                    let Screen::Connecting(c) = &self.screen else {
                        self.screen = Screen::Launcher;
                        self.error = Some(format_connect_error(&e));
                        return;
                    };
                    if c.reconnect_attempt > 0 {
                        let attempt = c.reconnect_attempt + 1;
                        if attempt > 20 {
                            self.screen = Screen::Launcher;
                            self.error = Some(format_connect_error(&e));
                            self.notice = None;
                        } else {
                            self.schedule_reconnect(c.machine.clone(), c.index, attempt, &e, ctx);
                        }
                    } else {
                        self.screen = Screen::Launcher;
                        self.error = Some(format_connect_error(&e));
                    }
                }
            }
        }
        match &mut self.screen {
            Screen::Launcher => self.launcher_ui(ctx),
            Screen::Connecting(_) => self.connecting_ui(ctx),
            Screen::Session(v) => {
                match v.show(ctx) {
                    ShowResult::Active => {}
                    ShowResult::Leave => {
                        self.session_machine = None;
                        self.screen = Screen::Launcher;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Title(TITLE.into()));
                    }
                    ShowResult::Reconnect(reason) => {
                        if let Some((m, i)) = self.session_machine.clone() {
                            self.screen = Screen::Launcher; // drop session threads cleanly
                            ctx.send_viewport_cmd(egui::ViewportCommand::Title(TITLE.into()));
                            self.start_reconnect(m, i, &reason, ctx);
                        } else {
                            self.screen = Screen::Launcher;
                            self.error = Some(reason);
                        }
                    }
                }
            }
        }
    }
}

/// Run the GUI. With `conn`, start straight in that session (`freedomdesk view`).
pub fn run_gui(dir: &Path, conn: Option<Connected>) -> Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_app_id("freedomdesk")
            .with_icon(theme::app_icon())
            .with_inner_size(if conn.is_some() {
                [1600.0, 900.0]
            } else {
                [760.0, 520.0]
            })
            .with_min_inner_size([480.0, 320.0]),
        ..Default::default()
    };
    let dir = dir.to_path_buf();
    let r = eframe::run_native(
        "freedomdesk-viewer",
        opts,
        Box::new(move |cc| {
            cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(FdApp::new(&dir, conn, &cc.egui_ctx)))
        }),
    );
    viewer::join_closers();
    r.map_err(|e| anyhow::anyhow!("viewer window: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_parsing() {
        assert_eq!(parse_fingerprint("").unwrap(), None);
        assert_eq!(
            parse_fingerprint("l4o7lflsptvehw7urr6pvzwo")
                .unwrap()
                .unwrap(),
            "L4O7-LFLS-PTVE-HW7U-RR6P-VZWO"
        );
        assert!(parse_fingerprint("L4O7-LFLS").is_err());
        assert!(parse_fingerprint("L4O7-LFLS-PTVE-HW7U-RR6P-VZW1").is_err()); // 1 is not base32
    }

    #[test]
    fn editor_token_lifecycle() {
        let d = std::env::temp_dir().join(format!("fd-launcher-tok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let a = "relay://home@wss://r.example/v1/relay";
        let b = "relay://home@wss://r2.example/v1/relay";
        // new machine with a typed token
        update_saved_token(&d, None, a, "viewer-token-1", false).unwrap();
        assert_eq!(
            crate::relay::saved_token(&d, a).as_deref(),
            Some("viewer-token-1")
        );
        // edit name only, token field left empty: kept
        update_saved_token(&d, Some(a), a, "", false).unwrap();
        assert_eq!(
            crate::relay::saved_token(&d, a).as_deref(),
            Some("viewer-token-1")
        );
        // address changed: token follows
        update_saved_token(&d, Some(a), b, "", false).unwrap();
        assert_eq!(crate::relay::saved_token(&d, a), None);
        assert_eq!(
            crate::relay::saved_token(&d, b).as_deref(),
            Some("viewer-token-1")
        );
        // replace token
        update_saved_token(&d, Some(b), b, "viewer-token-2", false).unwrap();
        assert_eq!(
            crate::relay::saved_token(&d, b).as_deref(),
            Some("viewer-token-2")
        );
        // switched to a direct address: token dropped
        update_saved_token(&d, Some(b), "100.1.2.3", "", false).unwrap();
        assert_eq!(crate::relay::saved_token(&d, b), None);
        // forget
        update_saved_token(&d, None, a, "viewer-token-3", false).unwrap();
        update_saved_token(&d, Some(a), a, "", true).unwrap();
        assert_eq!(crate::relay::saved_token(&d, a), None);
        // machines file never contains the token
        save_machines(&d, &[Machine::new("Home", a, "").unwrap()]).unwrap();
        update_saved_token(&d, None, a, "viewer-token-4", false).unwrap();
        assert!(!std::fs::read_to_string(d.join("machines"))
            .unwrap()
            .contains("viewer-token-4"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn machine_validation() {
        assert!(Machine::new("x", "", "").is_err());
        assert!(Machine::new("x", "a b", "").is_err());
        let m = Machine::new("  ", "100.1.2.3:47801", "").unwrap();
        assert_eq!(m.name, "100.1.2.3:47801");
        let m = Machine::new("Mum\t\n", "mum-laptop", "").unwrap();
        assert_eq!(m.name, "Mum");
    }

    #[test]
    fn machines_roundtrip() {
        let dir = std::env::temp_dir().join(format!("fd-machines-{}", std::process::id()));
        let ms = vec![
            Machine::new("the21th", "100.116.143.66", "L4O7-LFLS-PTVE-HW7U-RR6P-VZWO").unwrap(),
            Machine::new("Mum", "mum:47801", "").unwrap(),
        ];
        save_machines(&dir, &ms).unwrap();
        assert_eq!(load_machines(&dir).unwrap(), ms);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(machines_path(&dir))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
