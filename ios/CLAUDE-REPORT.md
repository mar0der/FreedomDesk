# iOS viewer: report (2026-12-23)

The app is written and its Xcode project is generated. **It has not been compiled with Xcode or run on an iPhone or
simulator**: this Linux box has no Apple SDK. Expect the first Xcode build to need a few small fixes in the UI files.

## What was done

- `crates/fd-viewer-core` merged from `the21th/ios-viewer` and ported to the current protocol. It offers only the
  `VIEW_ONLY` capability, accepts hosts without capability bits, and ignores clipboard and unknown messages.
  New: cancelling a pending connect, closing without blocking, trying every resolved address, and a short pause
  before and during a click (30 ms and 40 ms) for programs that miss instant clicks.
- Gestures changed for clicking: long press is a right click, a one-finger drag holds the left button, two fingers
  move the zoomed view. Pan mode and one-shot right click are new.
- `ios/`: SwiftUI app, build script, icon, XcodeGen spec with generated project, unit tests, README.
- No desktop crate was modified.

Commits on `ios-viewer-app` (local, not pushed): see `git log f913bb6..ios-viewer-app --first-parent`.

## Verified on Linux

| Check | Result |
|---|---|
| `cargo test -p fd-viewer-core` | 37 passed |
| `cargo clippy -p fd-viewer-core --all-targets -- -D warnings` | clean |
| `cargo test --workspace` | all passed (including the Xvfb host tests) |
| `cargo clippy --workspace --all-targets` | finishes without errors |
| C header against `ffi.rs` | same function names; compiles with `gcc -Wall -Wextra -pedantic -Werror` |
| Rust type check for `aarch64-apple-ios` and `-ios-sim` | passes, with a stand-in for the C compiler |
| Real cross-compile for iOS | **fails here as expected**: `cc-rs: failed to find tool "xcrun"` while building OpenH264 |
| Swift: `Model/`, `CoreSession`, `TouchGestures` and all tests | compiled with Swift 6.1 on Linux against the real Rust library; 11 tests passed |
| The same Swift code against a real `freedomdesk host` on a private Xvfb display | passed, see below |
| All other Swift files (UIKit, SwiftUI, Security, CoreGraphics) | syntax check only, then read through for types and availability |
| `project.pbxproj`, scheme, `Info.plist` | parse; every reference resolves; all 20 Swift files are in a target |
| App icon | 1024x1024, no alpha channel |

The run against the real host (1280x720): a wrong pin was refused; first-use trust reported the right fingerprint;
frames arrived for the whole screen and for a zoomed part; a tap aimed at pixel (333, 222) through 5x zoom arrived
at (333, 222); one-shot right click, `a`, Enter and Ctrl+C arrived as such. A tap aimed at the exact left edge of
pixel 340 arrived at 339, because the host rounds down.

## Review: found and fixed

- A pinch could have pressed the mouse button with its first finger. A drag now waits 120 ms for a second finger.
- A touch of 300 to 500 ms did nothing. It is now a normal tap.
- After a close the event poll returned "timeout" at once, which would have made the app spin. It now reports the end.
- Closing on a stalled link could block for seconds. The socket is cut after 0.7 s, and never on the main thread.
- Host clipboard text could have reached the debug log. Only its size is logged.
- The private key left an unwiped copy in Rust memory when handed to Swift.

Swift strings cannot be wiped, so the key stays in the app's memory for a while after each connect.

## Left for the Mac

1. `ios/scripts/build-core.sh`. Main risk: OpenH264's C and arm64 assembly with the iOS SDK.
2. Build and test with the `xcodebuild` commands in `README.md`; fix what the compiler finds.
3. In the simulator, connect to a host. Check picture colors, tap position, rotation, and the keyboard with its key bar.
4. On the iPhone 13 Pro Max: signing, local network prompt, Tailscale on cellular, background and reconnect,
   haptics, and whether software decoding is smooth enough.
