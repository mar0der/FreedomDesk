//! H3 end-to-end through the real `freedomdesk host` and `freedomdesk view`
//! binaries on loopback, against a private Xvfb display (never the machine's
//! real display). Skipped (with a message) when Xvfb or xdotool is missing.
//!
//! The greeter case uses the host's own `--console-class greeter` input (what
//! `freedomdesk service` passes): no real login screen is touched.

#![cfg(target_os = "linux")]

use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_freedomdesk");

fn have(tool: &str) -> bool {
    Command::new("sh").arg("-c").arg(format!("command -v {tool}")).stdout(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// A private X server on a free display >= :150. Killed on drop.
struct Xvfb {
    child: Child,
    display: String,
}

impl Xvfb {
    fn start() -> Xvfb {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        for _ in 0..40 {
            let n = 150 + (std::process::id() % 50) * 2 + NEXT.fetch_add(1, Ordering::SeqCst);
            if Path::new(&format!("/tmp/.X11-unix/X{n}")).exists() || Path::new(&format!("/tmp/.X{n}-lock")).exists() {
                continue;
            }
            let display = format!(":{n}");
            let child = Command::new("Xvfb")
                .args([&display, "-screen", "0", "1280x720x24", "-nolisten", "tcp", "-noreset"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("Xvfb");
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(5) {
                if Path::new(&format!("/tmp/.X11-unix/X{n}")).exists() {
                    std::thread::sleep(Duration::from_millis(200));
                    return Xvfb { child, display };
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let mut c = child;
            let _ = c.kill();
            let _ = c.wait();
        }
        panic!("no free X display for Xvfb");
    }

    fn pointer(&self) -> (i32, i32) {
        let out = Command::new("xdotool").arg("getmouselocation").env("DISPLAY", &self.display).env_remove("XAUTHORITY").output().unwrap();
        let s = String::from_utf8_lossy(&out.stdout);
        let get = |k: &str| s.split_whitespace().find_map(|t| t.strip_prefix(k)).and_then(|v| v.parse().ok()).unwrap_or(-1);
        (get("x:"), get("y:"))
    }

    fn move_pointer(&self, x: i32, y: i32) {
        Command::new("xdotool")
            .args(["mousemove", &x.to_string(), &y.to_string()])
            .env("DISPLAY", &self.display)
            .env_remove("XAUTHORITY")
            .status()
            .unwrap();
    }
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        // SIGTERM lets Xvfb remove its socket and lock file; SIGKILL as a fallback.
        let _ = Command::new("kill").args(["-TERM", &self.child.id().to_string()]).status();
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(3) {
            if let Ok(Some(_)) = self.child.try_wait() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let n = &self.display[1..];
        let _ = std::fs::remove_file(format!("/tmp/.X11-unix/X{n}"));
        let _ = std::fs::remove_file(format!("/tmp/.X{n}-lock"));
    }
}

/// The host writes a session's end line just after the viewer is gone.
fn wait_audit(d: &Dirs, needle: &str) -> String {
    let t = Instant::now();
    loop {
        let a = d.audit();
        if a.contains(needle) || t.elapsed() > Duration::from_secs(5) {
            return a;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Dirs {
    root: PathBuf,
    host: PathBuf,
    viewer: PathBuf,
}

impl Dirs {
    fn new(tag: &str) -> Dirs {
        let root = std::env::temp_dir().join(format!("fd-h3-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (host, viewer) = (root.join("host"), root.join("viewer"));
        std::fs::create_dir_all(&host).unwrap();
        std::fs::create_dir_all(&viewer).unwrap();
        Dirs { root, host, viewer }
    }
    fn audit(&self) -> String {
        std::fs::read_to_string(self.host.join("audit.log")).unwrap_or_default()
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn fd(dir: &Path, args: &[&str]) -> Output {
    Command::new(BIN).arg("--config-dir").arg(dir).args(args).env_remove("DISPLAY").output().unwrap()
}

fn fingerprint(dir: &Path) -> String {
    let out = fd(dir, &["id"]);
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| l.strip_prefix("Device fingerprint:")).unwrap().trim().to_string()
}

fn ok(o: &Output) -> &Output {
    assert!(o.status.success(), "command failed: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    o
}

/// A running host on 127.0.0.1:<free port> on the Xvfb display. Killed on drop.
struct Host {
    child: Child,
    port: u16,
    log: PathBuf,
}

impl Host {
    fn start(d: &Dirs, x: &Xvfb, extra: &[&str]) -> Host {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let log = d.root.join("host.log");
        let child = Command::new(BIN)
            .arg("--config-dir")
            .arg(&d.host)
            .args(["host", "--bind", "127.0.0.1", "--port", &port.to_string(), "--consent-timeout", "5"])
            .args(extra)
            .env("DISPLAY", &x.display)
            .env_remove("XAUTHORITY")
            .env_remove("XDG_SESSION_ID")
            .env("RUST_LOG", "info")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let t = Instant::now();
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(t.elapsed() < Duration::from_secs(10), "host did not start: {}", std::fs::read_to_string(&log).unwrap_or_default());
            std::thread::sleep(Duration::from_millis(50));
        }
        Host { child, port, log }
    }
    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Start a headless viewer in the background.
fn viewer(d: &Dirs, h: &Host, extra: &[&str]) -> Child {
    Command::new(BIN)
        .arg("--config-dir")
        .arg(&d.viewer)
        .args(["view", &format!("127.0.0.1:{}", h.port), "--trust-new", "--headless"])
        .args(extra)
        .env_remove("DISPLAY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// Wait for a viewer; returns (success, combined output, when it ended).
fn finish(mut c: Child, limit: Duration) -> (bool, String, Instant) {
    let t = Instant::now();
    loop {
        if let Some(st) = c.try_wait().unwrap() {
            let end = Instant::now();
            let mut out = String::new();
            c.stdout.take().unwrap().read_to_string(&mut out).unwrap();
            c.stderr.take().unwrap().read_to_string(&mut out).unwrap();
            return (st.success(), out, end);
        }
        if t.elapsed() > limit {
            let _ = c.kill();
            let _ = c.wait();
            panic!("viewer did not finish within {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Wait until the host log says a session started.
fn wait_session(h: &Host) {
    let t = Instant::now();
    while !h.log().contains("session with") {
        assert!(t.elapsed() < Duration::from_secs(15), "no session started: {}", h.log());
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn utc(t: u64) -> String {
    let out = Command::new("date").args(["-u", "-d", &format!("@{t}"), "+%Y-%m-%dT%H:%M:%SZ"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn skip() -> bool {
    if have("Xvfb") && have("xdotool") {
        return false;
    }
    eprintln!("skipping: Xvfb/xdotool not installed");
    true
}

#[test]
fn view_only_key_cannot_inject_but_control_key_can() {
    if skip() {
        return;
    }
    let x = Xvfb::start();
    let d = Dirs::new("viewonly");
    let vfp = fingerprint(&d.viewer);
    ok(&fd(&d.host, &["authorize", &vfp, "--scope", "view", "--label", "ro"]));
    let h = Host::start(&d, &x, &[]);

    x.move_pointer(5, 5);
    let (good, out, _) = finish(viewer(&d, &h, &["--probe-input", "6", "--seconds", "6"]), Duration::from_secs(30));
    assert!(good, "{out}");
    assert_eq!(x.pointer(), (5, 5), "view-only key moved the pointer");
    let audit = wait_audit(&d, "scopes=view\"");
    assert!(audit.contains("dropped=input reason=no_control_scope"), "{audit}");
    assert!(audit.contains("input/clipboard events (no control scope) scopes=view\""), "{audit}");

    // Same key with control: the pointer moves.
    ok(&fd(&d.host, &["authorize", &vfp, "--scope", "view,control"]));
    let (good, out, _) = finish(viewer(&d, &h, &["--probe-input", "6", "--seconds", "6"]), Duration::from_secs(30));
    assert!(good, "{out}");
    assert_ne!(x.pointer(), (5, 5), "control key did not move the pointer");
}

#[test]
fn global_view_only_caps_a_full_key() {
    if skip() {
        return;
    }
    let x = Xvfb::start();
    let d = Dirs::new("cap");
    let vfp = fingerprint(&d.viewer);
    ok(&fd(&d.host, &["authorize", &vfp]));
    let h = Host::start(&d, &x, &["--view-only"]);
    x.move_pointer(7, 7);
    let (good, out, _) = finish(viewer(&d, &h, &["--probe-input", "4", "--seconds", "5"]), Duration::from_secs(30));
    assert!(good, "{out}");
    assert_eq!(x.pointer(), (7, 7));
}

#[test]
fn expiry_ends_a_live_session() {
    if skip() {
        return;
    }
    let x = Xvfb::start();
    let d = Dirs::new("expiry");
    let vfp = fingerprint(&d.viewer);
    let until = now() + 4;
    std::fs::write(
        d.host.join("authorized_viewers"),
        format!("#! freedomdesk authorized_viewers v2\n{vfp} scopes=view,control until={}\n", utc(until)),
    )
    .unwrap();
    let h = Host::start(&d, &x, &[]);
    let t = Instant::now();
    let (good, out, _) = finish(viewer(&d, &h, &["--seconds", "30", "--frames", "100000"]), Duration::from_secs(40));
    assert!(!good, "session outlived its key: {out}");
    assert!(out.contains("access for this key has expired"), "{out}");
    assert!(t.elapsed() < Duration::from_secs(10), "took {:?}", t.elapsed());
    // And a new connection is refused at connect.
    let (good, out, _) = finish(viewer(&d, &h, &["--seconds", "3"]), Duration::from_secs(20));
    assert!(!good && out.contains("expired"), "{out}");
}

#[test]
fn revoke_and_kill_end_sessions_within_a_second() {
    if skip() {
        return;
    }
    let x = Xvfb::start();
    let d = Dirs::new("revoke");
    let vfp = fingerprint(&d.viewer);
    ok(&fd(&d.host, &["authorize", &vfp]));
    let h = Host::start(&d, &x, &[]);

    // revoke
    let v = viewer(&d, &h, &["--seconds", "60", "--frames", "1000000"]);
    wait_session(&h);
    std::thread::sleep(Duration::from_millis(500));
    ok(&fd(&d.host, &["revoke", &vfp]));
    let revoked_at = Instant::now();
    let (good, out, end) = finish(v, Duration::from_secs(10));
    let took = end.duration_since(revoked_at);
    assert!(!good && out.contains("revoked"), "{out}");
    assert!(took < Duration::from_secs(1), "revoke took {took:?}");
    eprintln!("revoke -> viewer gone: {took:?}");
    // A revoked key cannot even ask for consent.
    let (good, out, _) = finish(viewer(&d, &h, &["--seconds", "3"]), Duration::from_secs(20));
    assert!(!good && out.contains("revoked"), "{out}");

    // kill (another session, consent-free again)
    ok(&fd(&d.host, &["authorize", &vfp]));
    let log_before = h.log().matches("session with").count();
    let v = viewer(&d, &h, &["--seconds", "60", "--frames", "1000000"]);
    let t = Instant::now();
    while h.log().matches("session with").count() <= log_before {
        assert!(t.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(500));
    ok(&fd(&d.host, &["kill", "--hold"]));
    let killed_at = Instant::now();
    let (good, out, end) = finish(v, Duration::from_secs(10));
    let took = end.duration_since(killed_at);
    assert!(!good && out.contains("ended all sessions"), "{out}");
    assert!(took < Duration::from_secs(1), "kill took {took:?}");
    eprintln!("kill -> viewer gone: {took:?}");
    // Held: new sessions refused until cleared.
    let (good, out, _) = finish(viewer(&d, &h, &["--seconds", "3"]), Duration::from_secs(20));
    assert!(!good && out.contains("suspended"), "{out}");
    ok(&fd(&d.host, &["kill", "--clear"]));
    let (good, out, _) = finish(viewer(&d, &h, &["--seconds", "3"]), Duration::from_secs(20));
    assert!(good, "{out}");
}

#[test]
fn v1_file_keeps_full_rights_and_upgrades() {
    if skip() {
        return;
    }
    let x = Xvfb::start();
    let d = Dirs::new("v1");
    let vfp = fingerprint(&d.viewer);
    std::fs::write(d.host.join("authorized_viewers"), format!("{vfp} old laptop\n")).unwrap();
    let h = Host::start(&d, &x, &[]);
    x.move_pointer(9, 9);
    let (good, out, _) = finish(viewer(&d, &h, &["--probe-input", "4", "--seconds", "5"]), Duration::from_secs(30));
    assert!(good, "{out}");
    assert_ne!(x.pointer(), (9, 9), "v1 entry lost control");
    // Authorising another key upgrades the file; the v1 key keeps its rights.
    ok(&fd(&d.host, &["authorize", "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF", "--kind", "agent"]));
    let text = std::fs::read_to_string(d.host.join("authorized_viewers")).unwrap();
    assert!(text.starts_with("#! freedomdesk authorized_viewers v2"));
    assert!(text.contains("scopes=view,control,login kind=viewer label=\"old laptop\""), "{text}");
    x.move_pointer(9, 9);
    let (good, out, _) = finish(viewer(&d, &h, &["--probe-input", "4", "--seconds", "5"]), Duration::from_secs(30));
    assert!(good, "{out}");
    assert_ne!(x.pointer(), (9, 9));
}

#[test]
fn login_scope_at_the_greeter() {
    if skip() {
        return;
    }
    let x = Xvfb::start();
    let d = Dirs::new("greeter");
    let vfp = fingerprint(&d.viewer);
    // An agent key: no login by default.
    ok(&fd(&d.host, &["authorize", &vfp, "--kind", "agent"]));
    let h = Host::start(&d, &x, &["--console-class=greeter"]);
    let (good, out, _) = finish(viewer(&d, &h, &["--seconds", "3"]), Duration::from_secs(20));
    assert!(!good && out.contains("login screen") && out.contains("'login' permission"), "{out}");
    let a = wait_audit(&d, "refused: this host is at its login screen");
    assert!(a.contains("refused: this host is at its login screen"), "{a}");
    // With login explicitly granted: allowed.
    ok(&fd(&d.host, &["authorize", &vfp, "--kind", "agent", "--scope", "view,control,login"]));
    let (good, out, _) = finish(viewer(&d, &h, &["--seconds", "3"]), Duration::from_secs(20));
    assert!(good, "{out}");
}

#[test]
fn invalid_list_refuses_everyone() {
    if skip() {
        return;
    }
    let x = Xvfb::start();
    let d = Dirs::new("invalid");
    let vfp = fingerprint(&d.viewer);
    std::fs::write(d.host.join("authorized_viewers"), format!("#! freedomdesk authorized_viewers v2\n{vfp} scopes=view,sudo\n")).unwrap();
    let h = Host::start(&d, &x, &[]);
    let (good, out, _) = finish(viewer(&d, &h, &["--seconds", "3"]), Duration::from_secs(20));
    assert!(!good && out.contains("access list is invalid"), "{out}");
    assert!(h.log().contains("refusing all connections"), "{}", h.log());
}
