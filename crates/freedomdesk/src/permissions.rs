//! macOS privacy permissions of the host: Screen Recording (to see the screen)
//! and Accessibility (to control it). `freedomdesk permissions` shows them and
//! can ask for them; `freedomdesk host` checks them at start.
//!
//! macOS ties a permission to the *responsible* program. Started from Terminal
//! that is Terminal; started by the LaunchAgent it is FreedomDesk itself.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub screen_recording: bool,
    pub accessibility: bool,
}

pub const SCREEN_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
pub const ACCESSIBILITY_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

/// Told to a viewer that connects while the screen cannot be captured.
pub const VIEWER_REASON: &str = "this Mac has not allowed FreedomDesk to record its screen yet; \
     someone at the Mac must allow it in System Settings > Privacy & Security";

impl Status {
    pub fn complete(self) -> bool {
        self.screen_recording && self.accessibility
    }

    /// System Settings panes for what is missing.
    pub fn missing_urls(self) -> Vec<&'static str> {
        let mut urls = Vec::new();
        if !self.screen_recording {
            urls.push(SCREEN_URL);
        }
        if !self.accessibility {
            urls.push(ACCESSIBILITY_URL);
        }
        urls
    }

    /// What `freedomdesk permissions` prints.
    pub fn report(self) -> String {
        let word = |ok| if ok { "granted" } else { "MISSING" };
        let mut s = format!(
            "Screen Recording:  {}   (needed to show this Mac's screen)\n\
             Accessibility:     {}   (needed for remote mouse and keyboard)\n",
            word(self.screen_recording),
            word(self.accessibility),
        );
        if self.complete() {
            s += "This Mac can be hosted and controlled.\n";
            return s;
        }
        s += "\nTo fix, at this Mac:\n";
        if !self.screen_recording {
            s += &format!(
                "  - System Settings > Privacy & Security > Screen & System Audio Recording:\n    \
                 turn on FreedomDesk, then restart the host.\n    open \"{SCREEN_URL}\"\n"
            );
        }
        if !self.accessibility {
            s += &format!(
                "  - System Settings > Privacy & Security > Accessibility: turn on FreedomDesk.\n    \
                 open \"{ACCESSIBILITY_URL}\"\n"
            );
        }
        s += "`freedomdesk permissions --request` shows the macOS prompts, `--open` opens these panes.\n";
        s
    }

    /// One line for the host log.
    pub fn summary(self) -> String {
        match (self.screen_recording, self.accessibility) {
            (true, true) => "macOS permissions: Screen Recording and Accessibility granted".into(),
            (true, false) => "macOS permission missing: Accessibility. Sessions are view-only until FreedomDesk \
                 is allowed in System Settings > Privacy & Security > Accessibility"
                .into(),
            (false, a) => format!(
                "macOS permission missing: Screen Recording{}. Viewers are refused until FreedomDesk is allowed \
                 in System Settings > Privacy & Security > Screen & System Audio Recording",
                if a { "" } else { " and Accessibility" }
            ),
        }
    }
}

#[cfg(target_os = "macos")]
pub use mac::*;

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use anyhow::{Context, Result};
    use std::os::unix::process::CommandExt as _;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    #[derive(clap::Args)]
    pub struct PermissionsArgs {
        /// Show the macOS prompts for what is missing (adds this program to the lists in System Settings).
        #[arg(long)]
        request: bool,
        /// Open the System Settings panes for what is missing.
        #[arg(long)]
        open: bool,
        /// (internal) Print nothing; exit 0 if Screen Recording is granted.
        #[arg(long, hide = true, conflicts_with_all = ["request", "open"])]
        check_screen: bool,
    }

    impl Status {
        pub fn current() -> Status {
            Status {
                screen_recording: fd_capture::screen_recording_granted(),
                accessibility: fd_input::accessibility_granted(),
            }
        }

        fn request_missing(self) {
            if !self.screen_recording {
                fd_capture::request_screen_recording();
            }
            if !self.accessibility {
                fd_input::request_accessibility();
            }
        }
    }

    /// `freedomdesk permissions`: exit code 0 = everything granted, 1 = not.
    pub fn run(args: PermissionsArgs) -> Result<()> {
        if args.check_screen {
            std::process::exit(i32::from(!fd_capture::screen_recording_granted()));
        }
        let status = Status::current();
        print!("{}", status.report());
        if std::env::var_os("TERM_PROGRAM").is_some() || std::env::var_os("SSH_CONNECTION").is_some() {
            println!(
                "\nNote: from a terminal, macOS reports the terminal's own permissions. The background host\n\
                 logs its own at start: ~/Library/Logs/FreedomDesk/host.log"
            );
        }
        if args.request {
            status.request_missing();
        }
        if args.open {
            for url in status.missing_urls() {
                Command::new("/usr/bin/open").arg(url).status().context("opening System Settings")?;
            }
        }
        std::process::exit(i32::from(!status.complete()));
    }

    /// Set when the host restarted itself after a grant: do not prompt again.
    const RESTARTED: &str = "FREEDOMDESK_PERMISSIONS_ASKED";
    const RECHECK_EVERY: Duration = Duration::from_secs(5);

    /// At host start: log the state, show the macOS prompts once, and wait in
    /// the background for a missing Screen Recording grant.
    pub fn prepare_host(may_restart: bool) {
        let status = Status::current();
        if status.complete() {
            log::info!("{}", status.summary());
            return;
        }
        log::error!("{}", status.summary());
        if std::env::var_os(RESTARTED).is_none() {
            status.request_missing();
        }
        if !status.screen_recording && may_restart {
            std::thread::spawn(restart_when_granted);
        }
    }

    /// macOS caches the Screen Recording answer per process, so ask through a
    /// fresh child process and, once granted, start over in place (exec). No
    /// session can be running: without the grant every viewer is refused.
    fn restart_when_granted() {
        let Ok(exe) = std::env::current_exe() else { return };
        loop {
            std::thread::sleep(RECHECK_EVERY);
            let granted = Command::new(&exe)
                .args(["permissions", "--check-screen"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if granted {
                log::info!("Screen Recording was granted; restarting the host to use it");
                let e = Command::new(&exe).args(std::env::args_os().skip(1)).env(RESTARTED, "1").exec();
                log::error!("could not restart ({e}); please restart the host by hand");
                return;
            }
        }
    }
}

/// Why a viewer cannot be served right now, if so. Always `None` off macOS.
pub fn capture_block() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    if !fd_capture::screen_recording_granted() {
        return Some(VIEWER_REASON);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(screen_recording: bool, accessibility: bool) -> Status {
        Status { screen_recording, accessibility }
    }

    #[test]
    fn all_granted() {
        let s = st(true, true);
        assert!(s.complete() && s.missing_urls().is_empty());
        let r = s.report();
        assert_eq!(r.matches("granted").count(), 2);
        assert!(!r.contains("MISSING") && !r.contains("To fix"));
        assert!(s.summary().contains("granted"));
    }

    #[test]
    fn only_what_is_missing_is_explained() {
        let s = st(true, false);
        assert_eq!(s.missing_urls(), [ACCESSIBILITY_URL]);
        let r = s.report();
        assert!(r.contains(ACCESSIBILITY_URL) && !r.contains(SCREEN_URL));
        assert!(s.summary().contains("view-only"));

        let s = st(false, true);
        assert_eq!(s.missing_urls(), [SCREEN_URL]);
        let r = s.report();
        assert!(r.contains(SCREEN_URL) && !r.contains(ACCESSIBILITY_URL));
        assert!(r.contains("restart the host"));
        assert!(s.summary().contains("refused") && !s.summary().contains("Accessibility"));

        let s = st(false, false);
        assert!(!s.complete());
        assert_eq!(s.missing_urls().len(), 2);
        assert_eq!(s.report().matches("MISSING").count(), 2);
        assert!(s.summary().contains("Screen Recording and Accessibility"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn never_blocks_other_platforms() {
        assert_eq!(capture_block(), None);
    }
}
