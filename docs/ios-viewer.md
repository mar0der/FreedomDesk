# iPhone / iPad viewer: implementation plan (SPEC 17.1, phase I1)

Status (2026-12-23): I1a-I1d are written: the app is in [`ios/`](../ios/README.md) and the Rust core is ported to the
current protocol. It has not been built with Xcode or run on an iPhone yet; see `ios/CLAUDE-REPORT.md`. The sections
below are the original plan. Where they differ, `ios/README.md` and `gesture.rs` are right.

## 1. Architecture

```
SwiftUI app (UI, Keychain, Face ID, Metal view, UIKit touch capture, Tailscale = separate iOS app)
   |  C ABI (crates/fd-viewer-core/include/freedomdesk.h), opaque handles
libfd_viewer_core.a  (Rust staticlib, in FreedomDesk.xcframework)
   |- session.rs   connect, Noise XX (fd-crypto), pinning check, Hello/Welcome, reader/writer threads
   |- gesture.rs   touch -> input, zoom/pan transform, normalised coordinates (pure, unit tested)
   |- fd-codec     OpenH264 decode (software) -> RGBA
   `- fd-proto     wire messages
```

* One Rust code path for protocol, crypto and pinning, as the SPEC requires. Swift never parses the protocol.
* The C ABI is hand-written (small, stable, easy to audit). `swift-bridge`/UniFFI were considered; they add a
  generator and a build dependency for roughly 40 functions. Revisit if the surface grows.
* Build: `cargo build -p fd-viewer-core --release --target aarch64-apple-ios` and `aarch64-apple-ios-sim`
  (plus `x86_64-apple-ios` only if an Intel simulator is needed), then
  `xcodebuild -create-xcframework -library ... -headers crates/fd-viewer-core/include`. Add a module map so Swift
  can `import FreedomDeskCore`. A `scripts/build-ios.sh` is a milestone I1a deliverable (needs a Mac).
* IMPORTANT: the workspace release profile has `panic = "abort"`. `catch_unwind` in the FFI layer is only a
  real guard when built with unwinding, so the iOS build uses `CARGO_PROFILE_RELEASE_PANIC=unwind`. Either way
  no panic crosses the ABI (abort, or caught and turned into an error return).
* Threading: `fd_session_connect` blocks (call it from a background `Task`). One Swift thread loops on
  `fd_session_poll_event`; input functions may be called from the main thread. Frame events are coalesced:
  the core keeps only the newest picture, so a slow renderer drops frames instead of lagging.
* Cross-compile risks to check first on the Mac: `openh264-sys2` builds OpenH264 from source with `cc`
  (needs the iOS SDK clang; assembly paths for arm64 should be fine), `fd-capture` is X11-only and compiles to
  a stub on non-Linux (it is only a dependency for the `Frame` type), `fd-crypto` uses `libc` only under
  `cfg(target_os = "linux")`. None of this could be verified here.

## 2. Video path

1. **I1a-I1c: software.** `fd-codec` `VideoDecoder` (OpenH264) to RGBA, already what `ViewerSession::take_frame`
   returns. The app uploads it to a `MTLTexture` (`replace(region:...)`) and draws a textured quad, or wraps it as
   `CVPixelBuffer`/`CIImage`. At 1080p this is ~8 MB per frame; fine on A-series chips for a first version, and
   it keeps one decoder for all platforms. Frame pacing: draw on `CADisplayLink`, upload only when `seq` changed.
2. **I1e: VideoToolbox.** Add a second consumer of the same `HostMsg::Video` stream: the core exposes the raw
   Annex-B access unit (new event/getter `FD_EVENT_ENCODED`), Swift builds a `CMSampleBuffer`
   (SPS/PPS from the keyframe into a `CMVideoFormatDescription`, AVCC length-prefixed NALs) and feeds
   `VTDecompressionSession`, rendering the `CVPixelBuffer` through `CVMetalTextureCache` (zero-copy). The
   keyframe-gating and `RequestKeyframe` rate limit must then move to the Swift side or into a shared
   decoder-agnostic gate (`GatedDecoder` already isolates it).
3. The host crops/scales to the viewer's `SetView` (`fd_set_view`), so pinch zoom shows real host pixels rather
   than an upscaled bitmap. The core never debounces `SetView`; the app must (see `viewer.rs`
   `update_view_request`, `VIEW_SETTLE`): every new output size rebuilds the host encoder.
4. Cursor: shape and position come as separate events; the app draws the cursor overlay itself.

## 3. Input and gestures

All logic is in `gesture.rs` (tested). Direct-touch model; the finger is the pointer.

| Gesture | Result |
|---|---|
| tap | move + left click at the touch point |
| two quick taps within 400 ms / 24 pt | second click snapped to the first point (so the host sees a double click) |
| long press 500 ms without moving, or two-finger tap | right click |
| one-finger drag | left-button drag from where the finger landed; in pan mode it moves the view |
| pinch | local zoom only (up to 8x), centred on the fingers; nothing is sent except the debounced `SetView` |
| two-finger drag | zoomed in: moves the view; whole screen, or pan mode: scroll wheel, 40 pt per notch |
| three-finger drag | moves the zoomed view (local) |

Decision (changed from the first plan): the phone is mainly for clicking buttons, so long press is the right click
and a plain drag holds the button. A second finger arriving during a drag releases it, as do cancelled touches.

Mapping: view point -> screen pixel via `ViewXf`, then to 0..65535 with the same arithmetic as `viewer.rs`
`norm` (`v / (full - 1)`). Taps on the letterbox margin are ignored; drags clamp to the screen edge.

Swift side: a `UIView` with `touchesBegan/Moved/Ended/Cancelled` (not `UIGestureRecognizer`s; the recogniser needs
raw multi-touch with ids), batch all touches of one UIKit event into `fd_gestures_touch`, run a 50 ms timer
calling `fd_gestures_tick`, then drain `fd_gestures_next_action` into `fd_session_apply_action`. On
`FD_ACT_VIEW_CHANGED` redraw and schedule `fd_set_view`.

Keyboard: on-screen keyboard text via `fd_send_text` per code point; special keys and a modifier bar
(Ctrl/Alt/Super/Esc/Tab/arrows, sticky modifiers) via `fd_send_key` with X11 keysyms (Return 0xff0d,
Escape 0xff1b, Tab 0xff09, arrows 0xff51-0xff54, Shift_L 0xffe1, Control_L 0xffe3, Alt_L 0xffe9, Super_L 0xffeb).
Later options: trackpad (relative) mode toggle, hardware keyboard via `UIKeyCommand`/`pressesBegan`.

## 4. Identity (Keychain, never files)

* First launch: `fd_identity_generate()` returns the identity text (the private key). Swift stores it as a
  generic-password Keychain item, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` (no iCloud sync, no backup),
  optionally with `SecAccessControl` `.userPresence` / `.biometryCurrentSet` so reading it triggers Face ID.
  Zero the Swift copy after use; free the Rust string with `fd_string_free` (which zeroes it).
* Every connect passes the text into `fd_session_connect`; the Rust side keeps it only in a `Zeroizing`
  buffer inside `Identity`, and **the crate has no file I/O at all**, so it cannot write the key on iOS.
* Secure Enclave note: the Enclave only holds P-256 keys, not X25519. "Secure Enclave-wrapped" (SPEC text) is
  done by wrapping the X25519 secret with an Enclave P-256 key (ECIES) and storing the blob; this is a later
  hardening step (I1f), the Keychain item with biometric access control is the baseline.
* The public fingerprint is shown in Settings (`fd_identity_fingerprint`) so the owner can authorise the
  phone on a host (`freedomdesk authorize` on the host for unattended access).

## 5. Known hosts and TOFU UI

The core does not persist pins; the app owns them (SQLite/JSON in the app container, or Keychain items).

* Saved machine = name, host, port, pinned fingerprint (optional until first connect).
* If a pin exists: pass it as `expect_fingerprint`. A mismatch fails with `HOST KEY MISMATCH ...` and nothing
  (no Hello) is sent. UI: red full-screen warning, no "continue anyway"; the only path is "remove pin" in
  machine settings (same policy as `known_hosts` on desktop).
* No pin: pass a trust callback. The callback blocks the connect thread, so show a modal with the 24-character
  fingerprint grouped as `ABCD-EFGH-...` and "Compare with the code on the host", then answer. Only when the
  user taps Trust does the viewer send Hello. After success store `fd_session_host_fingerprint`.
* Stricter option: a join code/QR containing the fingerprint pre-fills `expect_fingerprint` so TOFU never
  happens (matches the desktop quick-support flow).

## 6. Background / foreground

iOS suspends sockets shortly after backgrounding, so the plan is explicit, not clever:
* `scenePhase == .background`: send nothing special; start a 30 s `beginBackgroundTask`, then call
  `fd_session_close` (clean Bye) so the host does not hold a zombie consent session. Keep the machine entry and
  last view so the user sees "Disconnected, tap to reconnect".
* `.active`: if the session ended (`FD_EVENT_ENDED`) offer one-tap reconnect (same pin, same identity; the host
  asks consent again unless the key is authorised for unattended access).
* Network changes (Wi-Fi to cellular, Tailscale reconnect) kill the TCP connection: the reader reports
  `Disconnected: ...`; auto-retry with backoff only while foreground.
* Screen lock/idle timer: disable `isIdleTimerDisabled` while connected.
* No push, no background streaming, no Picture-in-Picture in I1.

## 7. Milestones and acceptance tests

| Milestone | Scope | Acceptance |
|---|---|---|
| **I1-pre (done, Linux)** | `fd-viewer-core`: session, gestures, C ABI, header | `cargo test -p fd-viewer-core`, `cargo clippy -p fd-viewer-core --all-targets -- -D warnings`; loopback test connects, decodes frames, ends cleanly; fingerprint mismatch refused; header compiles with `gcc -Wall -Wextra -pedantic` |
| **I1a** | Mac: `scripts/build-ios.sh`, xcframework for device + simulator, empty SwiftUI app calling `fd_identity_generate` | Simulator app shows a fingerprint; `lipo -info`/`xcodebuild -create-xcframework` succeed; openh264 and snow cross-compile |
| **I1b** | Connect screen, TOFU modal, pin store, Keychain identity | In the simulator against the21th over LAN: TOFU prompt shows the same fingerprint as `freedomdesk id` on the host; second connect uses the pin; a tampered pin is refused with nothing sent (check host log) |
| **I1c** | Metal view with software decode, cursor overlay, SetView debounce | Simulator shows the21th's desktop at >= 20 fps on LAN; zoom shows sharper pixels after a short settle |
| **I1d** | Touch: UIKit capture, gestures, keyboard + modifier bar | Simulator with mouse emulation, then device: tap click, two-finger right click, scroll in a browser, long-press drag selects text, type `Ж` and Ctrl+C works |
| **I1e** | Real iPhone (needs signing, see blockers), VideoToolbox decode, lifecycle | On device over Tailscale: connect from cellular, background and return reconnects, battery/latency measured (SPEC exit) |
| **I1f** | Face ID gate, Enclave-wrapped key, join-code/QR | Cold start requires Face ID before connect; key not readable without it |
| **I1g (exit)** | End-to-end | From iPhone on cellular + Tailscale: log in at the21th greeter, unlock, open a terminal (SPEC 17.1) |

## 8. Where viewer.rs could switch to the core

`viewer.rs` was deliberately not touched. Candidates for later de-duplication (each is small and mechanical):
`connect()` (handshake, pin, Hello/Welcome; the desktop keeps its known_hosts file and `ConnectUi`, passing the
file's pin as `expect_fingerprint` or its prompt as the trust callback), `spawn_reader` + `GatedDecoder`
(`session::reader_loop`/`GatedDecoder`), `spawn_writer` (`session::writer_loop`, which also coalesces moves),
the region/`MAX_DIM` checks (`session::region_valid`), and `ViewXf::norm` (`gesture::ViewXf::norm`).
Differences to reconcile first: the desktop keeps `known_hosts` aliases, cancel handles during connect, and its
own `Latest` struct with repaint requests. The core has no cancel handle for a blocked `connect` yet (a
`ShutdownHandle` out-param would be needed; the handshake and connect have timeouts, Hello waits up to 330 s for
a human on the host).

## 9. Blockers and open decisions (Petar)

1. **No Mac / Xcode / iPhone available to the agent.** Everything under sections 1-6 beyond the Rust crate is
   untested design. Building the xcframework, the SwiftUI app and any on-device run need a Mac with Xcode.
2. **Installing on a real iPhone needs an Apple ID.** Options: a free Apple ID gives free provisioning, but apps
   expire after 7 days and must be re-signed from Xcode (max 3 apps, no TestFlight). A paid Apple Developer
   Program account (USD 99/year) gives 1-year device profiles and TestFlight for the family. This is Petar's
   decision; no signing, provisioning profile, certificate, or paid service has been set up.
3. App Store release (later) additionally needs privacy review and the export-compliance answer for encryption.
4. Tailscale: the iOS Tailscale app must be installed and connected on the phone; the viewer just connects to
   the tailnet IP/MagicDNS name, no code needed.
5. Unverified here: iOS cross-compilation of `openh264-sys2`, real-device decode speed, Metal upload cost,
   VideoToolbox integration, background behaviour.
6. SPEC says pinch = "host-side crop, same SetView"; the core provides the transform and visible rect, but the
   debounce and `max_width/max_height` choice (device pixels) live in the app.
