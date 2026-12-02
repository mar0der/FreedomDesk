//! Property tests: decoding untrusted bytes never panics, and every message
//! survives an encode/decode roundtrip. Long runs: `FD_PROP_CASES=200000
//! cargo test -p fd-proto prop -- --include-ignored`.
use super::*;
use proptest::prelude::*;

fn cases(default: u32) -> ProptestConfig {
    let n = std::env::var("FD_PROP_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(default);
    ProptestConfig { cases: n, ..ProptestConfig::default() }
}

fn rect() -> impl Strategy<Value = Rect> {
    (any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>()).prop_map(|(x, y, w, h)| Rect { x, y, w, h })
}

fn input() -> impl Strategy<Value = InputEvent> {
    prop_oneof![
        (any::<u16>(), any::<u16>()).prop_map(|(x, y)| InputEvent::MouseMove { x, y }),
        (0u8..5, any::<bool>()).prop_map(|(b, down)| InputEvent::MouseButton {
            button: [MouseButton::Left, MouseButton::Middle, MouseButton::Right, MouseButton::Back, MouseButton::Forward][b as usize],
            down
        }),
        (any::<i16>(), any::<i16>()).prop_map(|(dx, dy)| InputEvent::Scroll { dx, dy }),
        (any::<u32>(), any::<bool>()).prop_map(|(keysym, down)| InputEvent::Key { keysym, down }),
        any::<char>().prop_map(|ch| InputEvent::Text { ch }),
    ]
}

fn viewer_msg() -> impl Strategy<Value = ViewerMsg> {
    prop_oneof![
        (any::<u16>(), ".{0,80}", any::<u32>()).prop_map(|(protocol, viewer_name, caps)| ViewerMsg::Hello { protocol, viewer_name, caps }),
        input().prop_map(ViewerMsg::Input),
        Just(ViewerMsg::RequestKeyframe),
        (any::<u16>(), any::<u16>(), any::<u16>(), any::<u16>(), any::<u32>(), any::<u32>())
            .prop_map(|(x, y, w, h, max_width, max_height)| ViewerMsg::SetView { x, y, w, h, max_width, max_height }),
        any::<u64>().prop_map(|ts_us| ViewerMsg::Ping { ts_us }),
        Just(ViewerMsg::Bye),
        ".{0,200}".prop_map(|text| ViewerMsg::Clipboard { text }),
    ]
}

fn host_msg() -> impl Strategy<Value = HostMsg> {
    prop_oneof![
        (any::<u16>(), ".{0,80}", any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>()).prop_map(
            |(protocol, host_name, screen_width, screen_height, video_width, video_height, caps)| HostMsg::Welcome {
                protocol,
                host_name,
                screen_width,
                screen_height,
                video_width,
                video_height,
                caps
            }
        ),
        ".{0,80}".prop_map(|reason| HostMsg::Denied { reason }),
        (any::<u64>(), any::<bool>(), any::<u64>(), rect(), any::<u32>(), any::<u32>(), proptest::collection::vec(any::<u8>(), 0..512))
            .prop_map(|(seq, keyframe, ts_us, region, screen_width, screen_height, data)| HostMsg::Video {
                seq,
                keyframe,
                ts_us,
                region,
                screen_width,
                screen_height,
                data
            }),
        (any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(), proptest::collection::vec(any::<u8>(), 0..256))
            .prop_map(|(serial, width, height, xhot, yhot, rgba)| HostMsg::CursorShape { serial, width, height, xhot, yhot, rgba }),
        (any::<i32>(), any::<i32>(), any::<bool>()).prop_map(|(x, y, visible)| HostMsg::CursorPos { x, y, visible }),
        any::<u64>().prop_map(|ts_us| HostMsg::Pong { ts_us }),
        ".{0,80}".prop_map(|reason| HostMsg::Bye { reason }),
        ".{0,200}".prop_map(|text| HostMsg::Clipboard { text }),
    ]
}

proptest! {
    #![proptest_config(cases(2000))]

    #[test]
    fn prop_decode_arbitrary_bytes_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let _ = decode_viewer(&bytes);
        let _ = decode_host(&bytes);
        let _ = decode::<InputEvent>(&bytes);
    }

    #[test]
    fn prop_viewer_roundtrip(m in viewer_msg()) {
        let b = encode(&m).unwrap();
        prop_assert_eq!(decode_viewer(&b).unwrap(), m);
    }

    #[test]
    fn prop_host_roundtrip(m in host_msg()) {
        let b = encode(&m).unwrap();
        prop_assert_eq!(decode_host(&b).unwrap(), m);
    }

    /// Valid messages with bytes flipped, truncated or extended: no panic.
    #[test]
    fn prop_mutated_valid_messages(
        v in viewer_msg(), h in host_msg(),
        flips in proptest::collection::vec((any::<usize>(), any::<u8>()), 0..8),
        cut in any::<usize>(), tail in proptest::collection::vec(any::<u8>(), 0..16),
    ) {
        for mut b in [encode(&v).unwrap(), encode(&h).unwrap()] {
            for (i, x) in &flips {
                if !b.is_empty() {
                    let n = b.len();
                    b[i % n] ^= x;
                }
            }
            let _ = decode_viewer(&b);
            let _ = decode_host(&b);
            let n = b.len();
            let _ = decode_viewer(&b[..cut % (n + 1)]);
            let _ = decode_host(&b[..cut % (n + 1)]);
            b.extend_from_slice(&tail);
            let _ = decode_viewer(&b);
            let _ = decode_host(&b);
        }
    }
}

/// Huge length prefixes must fail fast, not allocate gigabytes.
#[test]
fn huge_length_prefixes_fail_fast() {
    // Variant 0 (Hello) / 1 (Denied) / 2 (Video) followed by varint lengths near u64::MAX.
    let huge = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01];
    let t = std::time::Instant::now();
    for variant in 0u8..10 {
        for pre in [vec![], vec![0x02], vec![0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]] {
            let mut b = vec![variant];
            b.extend_from_slice(&pre);
            b.extend_from_slice(&huge);
            let _ = decode_viewer(&b);
            let _ = decode_host(&b);
        }
    }
    assert!(t.elapsed() < std::time::Duration::from_secs(1));
}

#[test]
#[ignore = "long run; set FD_PROP_CASES"]
fn prop_long_run_marker() {}
