use super::*;
use proptest::prelude::*;

const A: &str = "KESU-YEXL-QNSK-VV6G-UHNQ-RAHY";
const B: &str = "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF";

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fd-auth-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn args(fp: &str) -> AuthorizeArgs {
    AuthorizeArgs { fingerprint: Some(fp.into()), label: String::new(), scope: None, kind: "viewer".into(), until: "never".into(), list: false }
}

#[test]
fn v1_files_keep_todays_behaviour() {
    let l = parse("# comment\nkesu-yexl-qnsk-vv6g-uhnq-rahy the20th laptop\nnot-a-fp\n\nAAAABBBBCCCCDDDDEEEEFFFF\n").unwrap();
    assert!(l.v1);
    assert_eq!(l.entries.len(), 2);
    match l.decide(A, now_unix()) {
        Decision::Allowed { scopes, kind, label, until } => {
            assert_eq!(scopes, Scopes::FULL);
            assert_eq!(kind, Kind::Viewer);
            assert_eq!(label, "the20th laptop");
            assert_eq!(until, None);
        }
        d => panic!("{d:?}"),
    }
    assert!(matches!(l.decide(B, 0), Decision::Allowed { .. }));
    assert_eq!(l.decide("ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZZ", 0), Decision::NotListed);
}

#[test]
fn v2_entries() {
    let t = format!(
        "{V2_HEADER}\n# c\n{A} scopes=view kind=viewer label=\"Mum's \\\"tablet\\\"\"\n{B} kind=agent until=2030-01-01T00:00:00Z\n"
    );
    let l = parse(&t).unwrap();
    assert!(!l.v1);
    let a = l.find(A).unwrap();
    assert_eq!(a.scopes, Scopes::VIEW);
    assert_eq!(a.label, "Mum's \"tablet\"");
    let b = l.find(B).unwrap();
    assert_eq!(b.kind, Kind::Agent);
    assert_eq!(b.scopes, Scopes { view: true, control: true, login: false }, "agents never get login by default");
    let until = parse_utc("2030-01-01T00:00:00Z").unwrap();
    assert!(matches!(l.decide(B, until - 1), Decision::Allowed { .. }));
    assert_eq!(l.decide(B, until), Decision::Expired);
    // Round trip.
    assert_eq!(parse(&l.to_text()).unwrap(), AccessList { v1: false, ..l });
}

#[test]
fn v2_is_strict() {
    for bad in [
        format!("{A} scopes=view,admin"),
        format!("{A} scopes=control"),
        format!("{A} scopes=view,view"),
        format!("{A} scopes="),
        format!("{A} kind=robot"),
        format!("{A} until=2030-01-01"),
        format!("{A} until=2030-02-30T00:00:00Z"),
        format!("{A} state=disabled"),
        format!("{A} colour=blue"),
        format!("{A} scopes=view scopes=view"),
        format!("{A} label=unquoted"),
        format!("{A} label=\"open"),
        format!("{A} label=\"a\"b"),
        format!("{A} justaword"),
        "ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZ1".to_string(),
        "KESU_YEXL_QNSK_VV6G_UHNQ_RAHY".to_string(),
        format!("{A}\n{A}"),
    ] {
        let t = format!("{V2_HEADER}\n{bad}\n");
        assert!(parse(&t).is_err(), "accepted: {bad:?}");
    }
}

#[test]
fn damaged_v2_never_falls_back_to_v1() {
    // Regression (found by `corruption_never_unrevokes`): a damaged header
    // made the file parse as v1, giving every key full rights.
    let body = format!("{A} scopes=view state=revoked\n");
    assert!(parse(&format!("#! freedomdesk authorized_viewers v3\n{body}")).is_err());
    assert!(parse(&format!("#! freedomdesk authorizad_viewers v2\n{body}")).is_err());
    assert!(parse(&format!("# freedomdesk authorized_viewers v2\n{body}")).is_err(), "header turned into a comment");
    assert!(parse(&body).is_err(), "header deleted");
    // Plain v1 with a label containing '=' elsewhere is still fine.
    assert!(parse(&format!("{A} my=laptop\n")).is_ok());
}

#[test]
fn revoked_beats_everything() {
    let l = parse(&format!("{V2_HEADER}\n{A} state=revoked scopes=view,control,login\n")).unwrap();
    assert_eq!(l.decide(A, 0), Decision::Revoked);
}

#[test]
fn time_roundtrip_and_edges() {
    for s in ["1970-01-01T00:00:00Z", "2000-02-29T12:34:56Z", "2026-12-31T23:59:59Z", "2100-03-01T00:00:00Z", "9999-12-31T23:59:59Z"] {
        assert_eq!(format_utc(parse_utc(s).unwrap()), s);
    }
    assert_eq!(parse_utc("2026-12-05T00:00:00Z").unwrap(), 1_796_428_800);
    assert!(parse_utc("2100-02-29T00:00:00Z").is_err());
    assert!(parse_utc("2026-12-05T24:00:00Z").is_err());
    assert!(parse_utc("2026-12-05 00:00:00Z").is_err());
    assert!(parse_utc("2026-12-05T00:00:00+04:00").is_err());
    let now = 1_000_000;
    assert_eq!(parse_until_arg("8h", now).unwrap(), Some(now + 8 * 3600));
    assert_eq!(parse_until_arg("2w", now).unwrap(), Some(now + 14 * 86400));
    assert_eq!(parse_until_arg("never", now).unwrap(), None);
    assert!(parse_until_arg("0h", now).is_err());
    assert!(parse_until_arg("1970-01-01T00:00:00Z", now).is_err(), "past");
    assert!(parse_until_arg("soon", now).is_err());
}

#[test]
fn cli_authorize_upgrade_revoke() {
    let d = tmpdir("cli");
    // A v1 file from before H3.
    std::fs::write(path(&d), format!("{A} old-laptop\n")).unwrap();
    // Authorising another key rewrites as v2 and keeps the v1 entry's rights.
    let mut a = args(B);
    a.kind = "agent".into();
    a.until = "7d".into();
    run(&d, a).unwrap();
    let l = load_list(&d).unwrap();
    assert!(!l.v1);
    assert_eq!(l.find(A).unwrap().scopes, Scopes::FULL);
    assert_eq!(l.find(A).unwrap().label, "old-laptop");
    let b = l.find(B).unwrap();
    assert_eq!((b.kind, b.scopes.login), (Kind::Agent, false));
    assert!(b.until.unwrap() > now_unix() + 6 * 86400);
    // Re-authorising replaces (view only now).
    let mut a = args(A);
    a.scope = Some("view".into());
    run(&d, a).unwrap();
    assert_eq!(load_list(&d).unwrap().find(A).unwrap().scopes, Scopes::VIEW);
    // Revoke keeps the line, --delete removes it.
    revoke(&d, RevokeArgs { fingerprint: A.into(), delete: false }).unwrap();
    assert_eq!(load_list(&d).unwrap().decide(A, now_unix()), Decision::Revoked);
    revoke(&d, RevokeArgs { fingerprint: A.into(), delete: true }).unwrap();
    assert_eq!(load_list(&d).unwrap().decide(A, now_unix()), Decision::NotListed);
    // Revoking an unknown key adds a revoked entry (blocks consent prompts too).
    revoke(&d, RevokeArgs { fingerprint: "ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZZ".into(), delete: false }).unwrap();
    assert_eq!(load_list(&d).unwrap().decide("ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZZ", 0), Decision::Revoked);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(path(&d)).unwrap().permissions().mode() & 0o777;
        assert_eq!(m, 0o644, "owner-writable, readable by the session-user host");
    }
    // Bad input.
    assert!(run(&d, args("nope")).is_err());
    let mut a = args(B);
    a.scope = Some("control".into());
    assert!(run(&d, a).is_err());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn invalid_file_fails_closed_for_cli_and_lookup() {
    let d = tmpdir("invalid");
    std::fs::write(path(&d), format!("{V2_HEADER}\n{A} scopes=view,root\n")).unwrap();
    assert!(load_list(&d).is_err());
    assert!(lookup(&d, A).is_none());
    assert!(run(&d, args(B)).is_err(), "must not overwrite an invalid list");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn kill_file_states() {
    let d = tmpdir("kill");
    assert_eq!(kill_state(&d), None);
    kill(&d, KillArgs { hold: false, clear: false }).unwrap();
    let k = kill_state(&d).unwrap();
    assert!(!k.hold && k.at_ms > 0 && k.at_ms <= now_ms());
    kill(&d, KillArgs { hold: true, clear: false }).unwrap();
    assert!(kill_state(&d).unwrap().hold);
    // Garbled = held kill (fail closed).
    std::fs::write(d.join(KILL_FILE), "something").unwrap();
    assert_eq!(kill_state(&d), Some(KillState { at_ms: u64::MAX, hold: true }));
    kill(&d, KillArgs { hold: false, clear: true }).unwrap();
    assert_eq!(kill_state(&d), None);
    let _ = std::fs::remove_dir_all(&d);
}

fn entry() -> impl Strategy<Value = Entry> {
    (
        "[A-Z2-7]{24}",
        any::<bool>(),
        (any::<bool>(), any::<bool>()),
        proptest::option::of(0u64..253_402_300_799),
        any::<bool>(),
        ".{0,40}",
    )
        .prop_map(|(fp, agent, (control, login), until, revoked, label)| Entry {
            fp,
            label: crate::consent::sanitize(&label, 64),
            kind: if agent { Kind::Agent } else { Kind::Viewer },
            scopes: Scopes { view: true, control, login },
            until,
            revoked,
        })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: std::env::var("FD_PROP_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(2000),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Anything at all: no panic; a v2 file either parses or errors.
    #[test]
    fn parse_never_panics(body in ".{0,400}", raw in proptest::collection::vec(any::<u8>(), 0..400)) {
        let _ = parse(&body);
        let _ = parse(&format!("{V2_HEADER}\n{body}"));
        let _ = parse(&String::from_utf8_lossy(&raw));
        let _ = parse(&format!("{V2_HEADER}\n{}", String::from_utf8_lossy(&raw)));
        let _ = parse_utc(&body);
    }

    /// Whatever we write, we read back identically.
    #[test]
    fn write_parse_roundtrip(entries in proptest::collection::vec(entry(), 0..6)) {
        let mut l = AccessList::default();
        for e in entries {
            l.upsert(e);
        }
        prop_assert_eq!(parse(&l.to_text()).unwrap(), l);
    }

    /// Corrupting one byte of a valid v2 file never un-revokes a key: either
    /// the strict parser rejects the file, or the key is still revoked (or its
    /// fingerprint itself changed, which is just a different key).
    #[test]
    fn corruption_never_unrevokes(entries in proptest::collection::vec(entry(), 1..4), pos in any::<usize>(), byte in any::<u8>()) {
        let mut l = AccessList::default();
        for e in entries {
            l.upsert(e);
        }
        let text = l.to_text();
        let mut b = text.into_bytes();
        let i = pos % b.len();
        b[i] = byte;
        if let Ok(m) = parse(&String::from_utf8_lossy(&b)) {
            for orig in l.entries.iter().filter(|e| e.revoked) {
                if let Some(now) = m.find(&orig.fp) {
                    prop_assert!(now.revoked, "revocation lost by a 1-byte corruption");
                }
            }
        }
    }

    #[test]
    fn utc_roundtrip(t in 0u64..253_402_300_799) {
        prop_assert_eq!(parse_utc(&format_utc(t)).unwrap(), t);
    }
}
