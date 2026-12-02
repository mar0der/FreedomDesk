//! Property tests for text the app parses from the network or from files a
//! user may edit: addresses, fingerprints, viewer names, config files.
use proptest::prelude::*;

fn cfg() -> ProptestConfig {
    let n = std::env::var("FD_PROP_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    ProptestConfig { cases: n, failure_persistence: None, ..ProptestConfig::default() }
}

fn tmpdir() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let d = std::env::temp_dir().join(format!("fd-prop-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&d).unwrap();
    d
}

proptest! {
    #![proptest_config(cfg())]

    #[test]
    fn addresses_and_fingerprints_total(s in ".{0,300}") {
        let _ = crate::viewer::split_host(&s);
        if let Some((url, rc)) = crate::relay::parse_relay_address(&s) {
            prop_assert!(!url.is_empty() && !rc.session_id.is_empty());
        }
        if let Ok(Some(fp)) = crate::launcher::parse_fingerprint(&s) {
            prop_assert_eq!(fp.len(), 29);
        }
        let _ = crate::launcher::Machine::new(&s, &s, &s);
    }

    /// Viewer names arrive from the network and are shown in the consent
    /// dialog and logs: bounded, no control characters.
    #[test]
    fn viewer_name_sanitised(s in ".{0,500}", max in 0usize..100) {
        let out = crate::consent::sanitize(&s, max);
        prop_assert!(out.chars().count() <= max);
        prop_assert!(!out.chars().any(|c| c.is_control()));
    }

    /// Hand-edited or corrupted config files never panic the app.
    #[test]
    fn config_files_total(content in proptest::collection::vec(any::<u8>(), 0..2000), text in "(.{0,40}\t.{0,40}\t.{0,40}\n){0,10}") {
        let d = tmpdir();
        for body in [content.clone(), text.into_bytes()] {
            for name in ["machines", "relay-tokens", "authorized_viewers"] {
                std::fs::write(d.join(name), &body).unwrap();
            }
            let _ = crate::launcher::load_machines(&d);
            let _ = crate::relay::saved_token(&d, "relay://a@b");
            let _ = crate::authorized::load(&d);
            let _ = crate::authorized::lookup(&d, "AAAA");
            let p = d.join("pairing");
            std::fs::write(&p, &body).unwrap();
            let _ = fd_relay::PairingTable::load_file(&p);
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
