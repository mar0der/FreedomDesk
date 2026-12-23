//! In-process loopback: a fake host thread speaks the real Noise + protocol to the viewer core.

use fd_capture::Frame;
use fd_codec::{EncoderConfig, VideoEncoder};
use fd_crypto::{Identity, SecureReader, SecureWriter};
use fd_proto::*;
use std::ffi::{c_char, c_void, CStr, CString};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

use fd_viewer_core::ffi;
use fd_viewer_core::{connect, ConnectConfig, Event, ViewerSession};

const W: u32 = 320;
const H: u32 = 240;

fn bgrx(shade: u8) -> Frame {
    let mut data = vec![0u8; (W * H * 4) as usize];
    for y in 0..H {
        for x in 0..W {
            let i = ((y * W + x) * 4) as usize;
            data[i] = (x as u8).wrapping_add(shade);
            data[i + 1] = (y as u8).wrapping_mul(2);
            data[i + 2] = shade;
            data[i + 3] = 255;
        }
    }
    Frame { width: W, height: H, stride: (W * 4) as usize, data }
}

fn send(w: &mut SecureWriter, m: &HostMsg) {
    w.send(&fd_proto::encode(m).unwrap()).unwrap();
}

fn welcome() -> HostMsg {
    HostMsg::Welcome {
        protocol: PROTOCOL_VERSION,
        host_name: "test\u{202e}host".into(),
        screen_width: W,
        screen_height: H,
        video_width: W,
        video_height: H,
        caps: 0,
    }
}

#[derive(Debug)]
struct HostSaw {
    hello: Option<ViewerMsg>,
    inputs: Vec<InputEvent>,
    got_bye: bool,
    keyframe_requests: u32,
}

/// Read viewer messages until Bye or the link drops.
fn drain(r: &mut SecureReader, saw: &mut HostSaw) {
    while let Ok(b) = r.recv() {
        match fd_proto::decode::<ViewerMsg>(&b) {
            Ok(ViewerMsg::Bye) => {
                saw.got_bye = true;
                return;
            }
            Ok(ViewerMsg::Input(i)) => saw.inputs.push(i),
            Ok(ViewerMsg::RequestKeyframe) => saw.keyframe_requests += 1,
            _ => {}
        }
    }
}

/// Fake host. `script` runs after Welcome with the writer; the thread then drains the viewer.
fn spawn_host(
    host_id: Identity,
    reply: impl FnOnce(&mut SecureWriter) + Send + 'static,
) -> (u16, std::thread::JoinHandle<HostSaw>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut saw = HostSaw { hello: None, inputs: vec![], got_bye: false, keyframe_requests: 0 };
        let Ok(mut sess) = fd_crypto::accept(s, &host_id) else { return saw };
        // A viewer that refuses us closes before Hello: recv fails and we return.
        let Ok(b) = sess.reader.recv() else { return saw };
        saw.hello = Some(fd_proto::decode(&b).unwrap());
        reply(&mut sess.writer);
        drain(&mut sess.reader, &mut saw);
        saw
    });
    (port, h)
}

fn cfg(port: u16) -> ConnectConfig {
    let mut c = ConnectConfig::new("127.0.0.1", port, Identity::generate().unwrap());
    c.viewer_name = "unit viewer".into();
    c
}

fn wait_for(s: &ViewerSession, mut pred: impl FnMut(&Event) -> bool) -> Vec<Event> {
    let mut seen = vec![];
    for _ in 0..200 {
        if let Some(e) = s.poll_event(Duration::from_millis(100)) {
            let done = pred(&e);
            seen.push(e);
            if done {
                return seen;
            }
        }
    }
    panic!("timed out; saw {seen:?}");
}

#[test]
fn frames_cursor_bye() {
    let host_id = Identity::generate().unwrap();
    let host_fp = host_id.fingerprint();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (port, host) = spawn_host(host_id, move |w| {
        send(w, &welcome());
        go_rx.recv().unwrap();
        let mut enc = VideoEncoder::new(W, H, EncoderConfig::default()).unwrap();
        let mut sent = 0u64;
        let mut shade = 0u8;
        while sent < 3 {
            shade = shade.wrapping_add(20);
            if let Some(f) = enc.encode(&bgrx(shade), sent == 0).unwrap() {
                send(
                    w,
                    &HostMsg::Video {
                        seq: sent,
                        keyframe: f.keyframe,
                        ts_us: sent * 33_000,
                        region: Rect { x: 0, y: 0, w: W, h: H },
                        screen_width: W,
                        screen_height: H,
                        data: f.data,
                    },
                );
                sent += 1;
                if sent == 1 {
                    // Bad region (outside the screen): must be ignored, not decoded or fatal.
                    send(
                        w,
                        &HostMsg::Video {
                            seq: 99,
                            keyframe: true,
                            ts_us: 0,
                            region: Rect { x: 100, y: 0, w: W, h: H },
                            screen_width: W,
                            screen_height: H,
                            data: vec![0, 0, 0, 1, 0x65],
                        },
                    );
                }
            }
        }
        send(w, &HostMsg::CursorShape { serial: 1, width: 2, height: 2, xhot: 1, yhot: 1, rgba: vec![255; 16] });
        // Wrong-length cursor image: dropped.
        send(w, &HostMsg::CursorShape { serial: 2, width: 4, height: 4, xhot: 0, yhot: 0, rgba: vec![0; 3] });
        send(w, &HostMsg::CursorPos { x: 10, y: 20, visible: true });
        send(w, &HostMsg::Bye { reason: "all done".into() });
    });

    let mut asked = None;
    let s = connect(cfg(port), &mut |fp| {
        asked = Some(fp.to_owned());
        true
    })
    .unwrap();
    assert_eq!(asked.as_deref(), Some(host_fp.as_str()), "TOFU callback got the host fingerprint");
    assert_eq!(s.info().host_name, "testhost", "invisible/bidi characters stripped");
    assert_eq!(s.info().screen, (W, H));
    assert_eq!(s.info().host_fingerprint, host_fp);
    go_tx.send(()).unwrap();

    let mut frames = 0u64;
    let mut last_seq = 0;
    let mut got_shape = false;
    let mut got_pos = false;
    let events = wait_for(&s, |e| {
        match e {
            Event::FrameReady => {
                if let Some(f) = s.take_frame() {
                    assert_eq!((f.width, f.height), (W, H));
                    assert_eq!(f.rgba.len(), (W * H * 4) as usize);
                    assert_eq!(f.region, Rect { x: 0, y: 0, w: W, h: H });
                    assert_eq!(f.screen, (W, H));
                    assert!(f.seq > last_seq);
                    last_seq = f.seq;
                    frames += 1;
                }
            }
            Event::CursorShapeChanged => got_shape = true,
            Event::CursorMoved => got_pos = true,
            Event::Ended(_) => {}
        }
        matches!(e, Event::Ended(_))
    });
    // Frame events are coalesced, but the latest-frame slot always holds the newest picture.
    if let Some(f) = s.take_frame() {
        last_seq = f.seq;
    }
    assert!(last_seq >= 1, "at least one frame decoded, events {events:?}");
    assert!(frames >= 1);
    assert!(got_shape && got_pos);
    assert_eq!(s.cursor_pos(), Some((10, 20, true)));
    let shape = s.cursor_shape().unwrap();
    assert_eq!((shape.width, shape.height, shape.rgba.len()), (2, 2, 16), "bad cursor image was dropped");
    match events.last() {
        Some(Event::Ended(r)) => assert!(r.contains("all done"), "{r}"),
        e => panic!("last event {e:?}"),
    }
    assert!(s.ended_reason().unwrap().contains("all done"));
    // Input after the end: the queue may still accept it or not, but it must not panic or hang.
    let _ = s.mouse_move(1, 1);
    drop(s);
    let saw = host.join().unwrap();
    assert!(matches!(saw.hello, Some(ViewerMsg::Hello { protocol: PROTOCOL_VERSION, ref viewer_name, caps: caps::VIEW_ONLY }) if viewer_name == "unit viewer"));
}

#[test]
fn input_and_clean_close_send_bye() {
    let host_id = Identity::generate().unwrap();
    let fp = host_id.fingerprint();
    let (port, host) = spawn_host(host_id, |w| send(w, &welcome()));
    let mut c = cfg(port);
    c.expect_fingerprint = Some(fd_crypto::normalize_fingerprint(&fp).to_lowercase());
    let mut s = connect(c, &mut |_| panic!("trust must not be asked when a fingerprint is expected")).unwrap();
    assert!(s.mouse_move(100, 200));
    assert!(s.mouse_button(MouseButton::Left, true));
    assert!(s.mouse_button(MouseButton::Left, false));
    assert!(s.scroll(0, -3));
    assert!(s.key(0xff0d, true));
    assert!(s.key(0xff0d, false));
    assert!(s.text('Ж'));
    assert!(s.request_keyframe());
    assert!(s.set_view(0, 0, 1000, 1000, 640, 480));
    s.close();
    assert!(!s.mouse_move(1, 1), "no input after close");
    s.close(); // idempotent
    let saw = host.join().unwrap();
    assert!(saw.got_bye, "host received Bye");
    assert_eq!(
        saw.inputs,
        vec![
            InputEvent::MouseMove { x: 100, y: 200 },
            InputEvent::MouseButton { button: MouseButton::Left, down: true },
            InputEvent::MouseButton { button: MouseButton::Left, down: false },
            InputEvent::Scroll { dx: 0, dy: -3 },
            InputEvent::Key { keysym: 0xff0d, down: true },
            InputEvent::Key { keysym: 0xff0d, down: false },
            InputEvent::Text { ch: 'Ж' },
        ]
    );
    assert_eq!(saw.keyframe_requests, 1);
}

#[test]
fn fingerprint_mismatch_is_refused_and_nothing_is_sent() {
    let host_id = Identity::generate().unwrap();
    let other = Identity::generate().unwrap().fingerprint();
    let (port, host) = spawn_host(host_id, |w| send(w, &welcome()));
    let mut c = cfg(port);
    c.expect_fingerprint = Some(other);
    let err = connect(c, &mut |_| true).err().expect("must refuse").to_string();
    assert!(err.contains("HOST KEY MISMATCH"), "{err}");
    let saw = host.join().unwrap();
    assert!(saw.hello.is_none(), "viewer must not send Hello to an unexpected host");
}

#[test]
fn tofu_refusal_sends_nothing() {
    let host_id = Identity::generate().unwrap();
    let (port, host) = spawn_host(host_id, |w| send(w, &welcome()));
    let err = connect(cfg(port), &mut |_| false).err().expect("must refuse").to_string();
    assert!(err.contains("not trusted"), "{err}");
    assert!(host.join().unwrap().hello.is_none());
}

#[test]
fn denied_and_wrong_protocol_are_errors() {
    let (port, host) = spawn_host(Identity::generate().unwrap(), |w| {
        send(w, &HostMsg::Denied { reason: "nope\n".into() })
    });
    let err = connect(cfg(port), &mut |_| true).err().unwrap().to_string();
    assert!(err.contains("denied") && err.contains("nope"), "{err}");
    host.join().unwrap();

    let (port, host) = spawn_host(Identity::generate().unwrap(), |w| {
        send(
            w,
            &HostMsg::Welcome {
                protocol: PROTOCOL_VERSION + 1,
                host_name: "x".into(),
                screen_width: 1,
                screen_height: 1,
                video_width: 1,
                video_height: 1,
                caps: 0,
            },
        )
    });
    let err = connect(cfg(port), &mut |_| true).err().unwrap().to_string();
    assert!(err.contains("protocol"), "{err}");
    host.join().unwrap();
}

#[test]
fn host_dropping_the_link_ends_the_session() {
    let (port, host) = spawn_host(Identity::generate().unwrap(), |w| {
        send(w, &welcome());
        w.shutdown();
    });
    let s = connect(cfg(port), &mut |_| true).unwrap();
    let ev = wait_for(&s, |e| matches!(e, Event::Ended(_)));
    match ev.last() {
        Some(Event::Ended(r)) => assert!(r.starts_with("Disconnected"), "{r}"),
        _ => unreachable!(),
    }
    drop(s);
    host.join().unwrap();
}

#[test]
fn unexpected_host_messages_do_not_end_the_session() {
    let (port, host) = spawn_host(Identity::generate().unwrap(), |w| {
        let mut m = welcome();
        if let HostMsg::Welcome { caps, .. } = &mut m {
            *caps = caps::KNOWN; // more than we offered
        }
        send(w, &m);
        send(w, &HostMsg::Clipboard { text: "secret".into() });
        w.send(&[200, 1, 2, 3]).unwrap(); // a variant from the future
        w.send(&[]).unwrap();
        send(w, &welcome());
        send(w, &HostMsg::CursorPos { x: 7, y: 8, visible: true });
    });
    let mut s = connect(cfg(port), &mut |_| true).unwrap();
    assert!(s.info().view_only);
    wait_for(&s, |e| matches!(e, Event::CursorMoved));
    assert_eq!(s.cursor_pos(), Some((7, 8, true)));
    assert!(s.ended_reason().is_none());
    s.close();
    host.join().unwrap();
}

#[test]
fn old_host_without_caps_is_accepted() {
    let (port, host) = spawn_host(Identity::generate().unwrap(), |w| {
        let mut b = fd_proto::encode(&welcome()).unwrap();
        b.pop(); // caps: 0 is one trailing byte
        w.send(&b).unwrap();
    });
    let s = connect(cfg(port), &mut |_| true).unwrap();
    assert!(!s.info().view_only);
    drop(s);
    host.join().unwrap();
}

#[test]
fn cancel_unblocks_a_connect_waiting_for_consent() {
    let (port, host) = spawn_host(Identity::generate().unwrap(), |_| {}); // never answers Hello
    let c = cfg(port);
    let cancel = c.cancel.clone();
    let t = std::time::Instant::now();
    let h = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        cancel.cancel();
    });
    let err = connect(c, &mut |_| true).err().expect("cancelled").to_string();
    assert_eq!(err, "cancelled");
    assert!(t.elapsed() < Duration::from_secs(5));
    h.join().unwrap();
    host.join().unwrap();
}

#[test]
fn request_close_says_bye_and_ends_the_poll_loop() {
    let (port, host) = spawn_host(Identity::generate().unwrap(), |w| send(w, &welcome()));
    let s = connect(cfg(port), &mut |_| true).unwrap();
    s.request_close();
    wait_for(&s, |e| matches!(e, Event::Ended(_)));
    assert!(matches!(s.poll_event(Duration::ZERO), Some(Event::Ended(_))), "stays ended");
    drop(s);
    assert!(host.join().unwrap().got_bye);
}

// ------------------------------------------------------------------ C ABI

unsafe extern "C" fn trust_yes(user: *mut c_void, fp: *const c_char) -> i32 {
    let slot = &mut *(user as *mut Option<String>);
    *slot = Some(CStr::from_ptr(fp).to_str().unwrap().to_owned());
    1
}

unsafe fn take_string(p: *mut c_char) -> String {
    assert!(!p.is_null());
    let s = CStr::from_ptr(p).to_str().unwrap().to_owned();
    ffi::fd_string_free(p);
    s
}

#[test]
fn c_abi_smoke() {
    unsafe {
        // identity
        let mut err: *mut c_char = std::ptr::null_mut();
        let id = ffi::fd_identity_generate(&mut err);
        assert!(!id.is_null() && err.is_null());
        let fp = take_string(ffi::fd_identity_fingerprint(id, &mut err));
        assert_eq!(fp.len(), 29, "ABCD-EFGH-... groups: {fp}");
        // bad identity -> error string, no crash
        let bad = CString::new("garbage").unwrap();
        assert!(ffi::fd_identity_fingerprint(bad.as_ptr(), &mut err).is_null());
        assert!(!take_string(err).is_empty());
        // NULLs are tolerated
        assert!(ffi::fd_identity_fingerprint(std::ptr::null(), std::ptr::null_mut()).is_null());
        ffi::fd_session_close(std::ptr::null_mut());
        assert_eq!(ffi::fd_send_mouse_move(std::ptr::null_mut(), 1, 1), 0);
        assert_eq!(ffi::fd_session_poll_event(std::ptr::null_mut(), 1), ffi::FD_EVENT_ERROR);
        ffi::fd_string_free(std::ptr::null_mut());

        // connect to a fake host
        let host_id = Identity::generate().unwrap();
        let host_fp = host_id.fingerprint();
        let (port, host) = spawn_host(host_id, |w| {
            send(w, &welcome());
            let mut enc = VideoEncoder::new(W, H, EncoderConfig::default()).unwrap();
            loop {
                if let Some(f) = enc.encode(&bgrx(7), true).unwrap() {
                    send(
                        w,
                        &HostMsg::Video {
                            seq: 0,
                            keyframe: true,
                            ts_us: 0,
                            region: Rect { x: 0, y: 0, w: W, h: H },
                            screen_width: W,
                            screen_height: H,
                            data: f.data,
                        },
                    );
                    break;
                }
            }
        });
        let host_c = CString::new("127.0.0.1").unwrap();
        // refused without trust callback or expectation
        let r = ffi::fd_session_connect(host_c.as_ptr(), port, id, std::ptr::null(), std::ptr::null(), None, std::ptr::null_mut(), std::ptr::null_mut(), &mut err);
        assert!(r.is_null());
        assert!(take_string(err).contains("not trusted"));
        host.join().unwrap();

        // second host, TOFU accepted
        let host_id = Identity::generate().unwrap();
        let host_fp2 = host_id.fingerprint();
        let (port, host) = spawn_host(host_id, |w| {
            send(w, &welcome());
            let mut enc = VideoEncoder::new(W, H, EncoderConfig::default()).unwrap();
            loop {
                if let Some(f) = enc.encode(&bgrx(7), true).unwrap() {
                    send(
                        w,
                        &HostMsg::Video {
                            seq: 0,
                            keyframe: true,
                            ts_us: 0,
                            region: Rect { x: 0, y: 0, w: W, h: H },
                            screen_width: W,
                            screen_height: H,
                            data: f.data,
                        },
                    );
                    break;
                }
            }
        });
        let _ = host_fp;
        let mut asked: Option<String> = None;
        let s = ffi::fd_session_connect(
            host_c.as_ptr(),
            port,
            id,
            std::ptr::null(),
            std::ptr::null(),
            Some(trust_yes),
            &mut asked as *mut _ as *mut c_void,
            std::ptr::null_mut(),
            &mut err,
        );
        assert!(!s.is_null());
        assert_eq!(asked.as_deref(), Some(host_fp2.as_str()));
        assert_eq!(take_string(ffi::fd_session_host_fingerprint(s)), host_fp2);
        assert_eq!(take_string(ffi::fd_session_host_name(s)), "testhost");
        let mut info = std::mem::zeroed::<ffi::FdHostInfo>();
        assert_eq!(ffi::fd_session_host_info(s, &mut info), 0);
        assert_eq!((info.screen_width, info.video_height), (W, H));

        let mut got = None;
        for _ in 0..100 {
            if ffi::fd_session_poll_event(s, 100) == ffi::FD_EVENT_FRAME {
                got = Some(ffi::fd_session_take_frame(s));
                break;
            }
        }
        let f = got.expect("frame event");
        assert!(!f.is_null());
        assert_eq!(((*f).width, (*f).height, (*f).rgba_len), (W, H, (W * H * 4) as usize));
        assert_eq!((*f).screen_width, W);
        let px = std::slice::from_raw_parts((*f).rgba, (*f).rgba_len);
        assert!(px.iter().any(|&b| b != 0));
        ffi::fd_frame_free(f);
        assert!(ffi::fd_session_take_frame(s).is_null(), "slot is consumed");

        // input via direct calls and via gesture actions
        assert_eq!(ffi::fd_send_mouse_move(s, 5, 6), 1);
        assert_eq!(ffi::fd_send_text(s, 0xD800), 0, "surrogate is not a char");
        assert_eq!(ffi::fd_send_text(s, 'x' as u32), 1);
        let g = ffi::fd_gestures_new(0.0, 0.0, 320.0, 240.0, W, H);
        let t = |phase, ms| ffi::FdTouch { id: 1, phase, x: 100.0, y: 100.0, t_ms: ms };
        ffi::fd_gestures_touch(g, &t(0, 0), 1);
        ffi::fd_gestures_touch(g, &t(2, 80), 1);
        let mut kinds = vec![];
        let mut a = ffi::FdAction::default();
        while ffi::fd_gestures_next_action(g, &mut a) == 1 {
            kinds.push(a.kind);
            assert_eq!(ffi::fd_session_apply_action(s, &a), 1);
        }
        assert_eq!(kinds, vec![ffi::FD_ACT_MOUSE_MOVE, ffi::FD_ACT_MOUSE_BUTTON, ffi::FD_ACT_MOUSE_BUTTON]);
        let mut v = std::mem::zeroed::<ffi::FdView>();
        assert_eq!(ffi::fd_gestures_view(g, &mut v), 0);
        assert!((v.zoom - 1.0).abs() < 1e-3 && v.w == 65535);
        ffi::fd_gestures_free(g);
        ffi::fd_gestures_free(std::ptr::null_mut());

        ffi::fd_session_close(s);
        let saw = host.join().unwrap();
        assert!(saw.got_bye);
        assert_eq!(saw.inputs.len(), 1 + 1 + 3);
        ffi::fd_string_free(id);
    }
}
