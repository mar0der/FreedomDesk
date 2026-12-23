//! Host-side consent prompt (attended mode, SPEC P0-6).
//!
//! Runs as a short-lived child process (`freedomdesk consent …`) so the host
//! agent itself never needs a GUI event loop. Only [`EXIT_ALLOW`]
//! means allowed; anything else (Deny, timeout, window closed, no display) is a
//! denial. That includes 0: on macOS, Quit (Cmd+Q) ends the process with 0.

use anyhow::{Context, Result};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Exit code of the dialog when the user clicked Allow, and only then.
const EXIT_ALLOW: i32 = 42;

#[derive(clap::Args)]
pub struct ConsentArgs {
    #[arg(long)]
    name: String,
    #[arg(long)]
    fingerprint: String,
    #[arg(long)]
    peer: String,
    #[arg(long, default_value_t = 30)]
    timeout: u64,
}

/// Strip control, bidi-override and zero-width characters and bound the length
/// of peer-supplied text before showing it to anyone (dialog, terminal, title).
pub fn sanitize(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control() && !is_invisible_format(*c)).take(max).collect()
}

fn is_invisible_format(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x061C | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB)
}

/// Ask the local user. Blocks until answered, `timeout` elapses, or
/// `still_wanted` returns false (the viewer left): then the dialog is closed
/// and the answer is "no".
pub fn ask(name: &str, fingerprint: &str, peer: &str, timeout: Duration, still_wanted: &mut dyn FnMut() -> bool) -> Outcome {
    let exe = match std::env::current_exe().context("locating own executable") {
        Ok(e) => e,
        Err(e) => {
            log::warn!("consent prompt failed ({e:#}); denying");
            return Outcome::Denied;
        }
    };
    let mut cmd = Command::new(exe);
    // `--flag=value` form: peer-chosen text starting with '-' can't be read as a flag.
    cmd.arg("consent")
        .arg(format!("--name={name}"))
        .arg(format!("--fingerprint={fingerprint}"))
        .arg(format!("--peer={peer}"))
        .arg(format!("--timeout={}", timeout.as_secs()));
    match wait_for_answer(cmd, timeout + Duration::from_secs(5), still_wanted) {
        Ok(o) => o,
        Err(e) => {
            log::warn!("consent prompt failed ({e:#}); denying");
            Outcome::Denied
        }
    }
}

/// How a consent request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Allowed,
    /// Deny, closed window, dialog timeout, no display, or a failure.
    Denied,
    /// Nobody answered in time; the dialog was killed.
    TimedOut,
    /// The viewer went away; the dialog was killed.
    ViewerLeft,
}

impl Outcome {
    pub fn allowed(self) -> bool {
        self == Outcome::Allowed
    }
}

const POLL: Duration = Duration::from_millis(100);

/// Run the dialog child and wait for its exit status ([`EXIT_ALLOW`] = allowed). Kills it
/// at `deadline_after` or as soon as `still_wanted` says the request is moot.
/// Generic over the command so tests can use a plain process (no UI).
fn wait_for_answer(mut cmd: Command, deadline_after: Duration, still_wanted: &mut dyn FnMut() -> bool) -> Result<Outcome> {
    let mut child = cmd.stdin(Stdio::null()).spawn().context("spawning consent dialog")?;
    let deadline = Instant::now() + deadline_after;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(if status.code() == Some(EXIT_ALLOW) { Outcome::Allowed } else { Outcome::Denied });
        }
        let outcome = if Instant::now() > deadline {
            Some(Outcome::TimedOut)
        } else if !still_wanted() {
            Some(Outcome::ViewerLeft)
        } else {
            None
        };
        if let Some(o) = outcome {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(o);
        }
        std::thread::sleep(POLL);
    }
}

struct Dialog {
    args: ConsentArgs,
    started: Instant,
}

impl eframe::App for Dialog {
    fn update(&mut self, ctx: &eframe::egui::Context, _frame: &mut eframe::Frame) {
        use eframe::egui;
        let left = self.args.timeout.saturating_sub(self.started.elapsed().as_secs());
        if left == 0 {
            std::process::exit(2);
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(8.0);
            ui.heading("Remote access request");
            ui.add_space(8.0);
            ui.label("Someone wants to SEE and CONTROL this computer.");
            ui.label(format!("Name they gave (not verified): “{}”", self.args.name));
            ui.label(format!("Network address: {}", self.args.peer));
            ui.label("Their device fingerprint:");
            ui.monospace(&self.args.fingerprint);
            ui.add_space(8.0);
            ui.label("Only allow this if you are expecting help from this person.");
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button(egui::RichText::new("  Deny  ").size(18.0)).clicked() {
                    std::process::exit(1);
                }
                ui.add_space(24.0);
                if ui.button(egui::RichText::new("  Allow  ").size(18.0)).clicked() {
                    std::process::exit(EXIT_ALLOW);
                }
            });
            ui.add_space(8.0);
            ui.weak(format!("Denying automatically in {left} s"));
        });
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

pub fn run(args: ConsentArgs) -> Result<()> {
    let args = ConsentArgs {
        name: sanitize(&args.name, 64),
        fingerprint: sanitize(&args.fingerprint, 64),
        peer: sanitize(&args.peer, 80),
        timeout: args.timeout.clamp(5, 300),
    };
    let opts = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("FreedomDesk — allow remote access?")
            .with_icon(crate::theme::app_icon())
            .with_inner_size([480.0, 300.0])
            .with_always_on_top()
            .with_resizable(false),
        ..Default::default()
    };
    let started = Instant::now();
    eframe::run_native("freedomdesk-consent", opts, Box::new(move |_| Ok(Box::new(Dialog { args, started }))))
        .map_err(|e| anyhow::anyhow!("consent window: {e}"))?;
    // Window closed without a choice = deny.
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    //! Drive `wait_for_answer` with ordinary processes in place of the dialog:
    //! nothing is ever shown on a display.
    use super::*;

    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.arg("-c").arg(script);
        c
    }

    #[test]
    fn exit_status_is_the_answer() {
        let answer = |script: &str| wait_for_answer(sh(script), Duration::from_secs(5), &mut || true).unwrap();
        assert_eq!(answer(&format!("exit {EXIT_ALLOW}")), Outcome::Allowed);
        // 0 is what quitting the app (Cmd+Q on macOS) produces: not consent.
        for script in ["exit 0", "exit 1", "exit 2", "kill -9 $$"] {
            assert_eq!(answer(script), Outcome::Denied, "{script}");
        }
    }

    #[test]
    fn viewer_leaving_kills_the_dialog() {
        let t = Instant::now();
        let mut polls = 0;
        // The "dialog" would wait 30 s; the viewer leaves after ~3 polls.
        let o = wait_for_answer(sh("exec sleep 30"), Duration::from_secs(60), &mut || {
            polls += 1;
            polls < 3
        })
        .unwrap();
        assert_eq!(o, Outcome::ViewerLeft);
        assert!(t.elapsed() < Duration::from_secs(3), "took {:?}", t.elapsed());
    }

    #[test]
    fn deadline_kills_the_dialog() {
        let t = Instant::now();
        let o = wait_for_answer(sh("exec sleep 30"), Duration::from_millis(300), &mut || true).unwrap();
        assert_eq!(o, Outcome::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn killed_dialog_process_is_gone() {
        // The child must be reaped, not left running.
        let marker = std::env::temp_dir().join(format!("fd-consent-test-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let script = format!("sleep 1; touch {}", marker.display());
        let o = wait_for_answer(sh(&script), Duration::from_secs(10), &mut || false).unwrap();
        assert_eq!(o, Outcome::ViewerLeft);
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!marker.exists(), "dialog process kept running after being cancelled");
    }

    #[test]
    fn spawn_failure_is_an_error() {
        assert!(wait_for_answer(Command::new("/nonexistent/fd-consent"), Duration::from_secs(1), &mut || true).is_err());
    }
}
