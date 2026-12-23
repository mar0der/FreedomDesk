//! The macOS LaunchAgent plist that `scripts/macos-host-agent.sh` generates.
//! `print` needs only sh tools, so this runs on Linux too.

#![cfg(unix)]

use std::path::Path;
use std::process::{Command, Output};

fn script(args: &[&str]) -> Output {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/macos-host-agent.sh");
    Command::new("bash").arg(path).args(args).env("HOME", "/Users/me").output().expect("bash")
}

fn plist(args: &[&str]) -> String {
    let out = script(args);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

/// The <string> values between ProgramArguments' <array> tags.
fn program_arguments(plist: &str) -> Vec<String> {
    let array = plist.split_once("<array>").unwrap().1.split_once("</array>").unwrap().0;
    array
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| l.strip_prefix("<string>").and_then(|l| l.strip_suffix("</string>")).expect(l).to_string())
        .collect()
}

#[test]
fn defaults() {
    let p = plist(&["print"]);
    assert_eq!(program_arguments(&p), ["/Applications/FreedomDesk.app/Contents/MacOS/freedomdesk", "host"]);
    assert_eq!(p.matches("<string>/Users/me/Library/Logs/FreedomDesk/host.log</string>").count(), 2);
    for want in [
        "<key>Label</key><string>org.freedomdesk.host</string>",
        "<key>RunAtLoad</key><true/>",
        "<key>KeepAlive</key><true/>",
        "<key>LimitLoadToSessionType</key><string>Aqua</string>",
    ] {
        assert!(p.contains(want), "{want}");
    }
    assert!(!p.contains("<string>@"), "unfilled placeholder:\n{p}");
}

#[test]
fn host_arguments_are_passed_one_by_one() {
    let p = plist(&["print", "--exe", "/opt/fd", "--log", "/tmp/x.log", "--", "--bind", "192.168.1.20", "--clipboard"]);
    assert_eq!(program_arguments(&p), ["/opt/fd", "host", "--bind", "192.168.1.20", "--clipboard"]);
    assert_eq!(p.matches("<string>/tmp/x.log</string>").count(), 2);
}

#[test]
fn special_characters_stay_literal() {
    let p = plist(&["print", "--exe", "/Apps & Co/<fd>\\1/@LOG@", "--", "a b", "&\\0", "$HOME", "</string>"]);
    assert_eq!(
        program_arguments(&p),
        ["/Apps &amp; Co/&lt;fd&gt;\\1/@LOG@", "host", "a b", "&amp;\\0", "$HOME", "&lt;/string&gt;"]
    );
}

#[test]
fn bad_usage_is_refused() {
    for args in [&[][..], &["frobnicate"], &["print", "--exe"], &["print", "--clipboard"], &["print", "--", "a\nb"]] {
        assert!(!script(args).status.success(), "{args:?}");
    }
    #[cfg(not(target_os = "macos"))]
    for cmd in ["install", "uninstall", "restart", "status"] {
        let out = script(&[cmd]);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("only works on macOS"), "{cmd}");
    }
}
