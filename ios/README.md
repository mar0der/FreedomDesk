# FreedomDesk for iPhone

A native SwiftUI viewer: open the app, tap a machine, zoom in, press the button you need.
It speaks the normal FreedomDesk protocol to a host on TCP port 47801, over Tailscale or the local network.

## Architecture

```
SwiftUI app            launcher, session screen, Keychain, saved machines
  Core/CoreSession     the only Swift that touches C pointers
    C ABI              crates/fd-viewer-core/include/freedomdesk.h
      fd-viewer-core   Rust: Noise, pinning, protocol, H.264 decode, gestures, zoom geometry
```

Swift never parses the protocol. The desktop crates are unchanged; `fd-viewer-core` is the only shared piece.

| Path | What |
|---|---|
| `project.yml`, `FreedomDesk.xcodeproj` | XcodeGen spec and the project generated from it (committed) |
| `scripts/build-core.sh` | Builds `build/FreedomDeskCore.xcframework` from Rust (not committed) |
| `scripts/make-icon.py` | Regenerates the app icon from the desktop SVG (full-bleed, no alpha) |
| `Core/module.modulemap` | Makes the C header importable as `FreedomDeskCore` |
| `FreedomDesk/App` | App entry, machine list, `RemoteConnection` (one connection's state) |
| `FreedomDesk/Core` | Bridge to Rust, image creation, Keychain identity |
| `FreedomDesk/Model` | Addresses, fingerprints, machines, key mapping (Foundation only) |
| `FreedomDesk/UI` | Views; `RemoteScreenView` is the UIKit view for picture, touches and keyboard |
| `FreedomDeskTests` | Unit tests, including tap accuracy through the real Rust library |

Threads: a connect runs on its own thread because it can wait minutes for consent. A second thread polls
events and forwards them to the main thread. Input is queued from the main thread and written by Rust.
Frame memory belongs to Rust; the `CGImage` that shows it frees it.

## Build

On a Mac with Xcode 16 or newer and [Rust](https://rustup.rs):

```sh
ios/scripts/build-core.sh          # again after every change to the Rust crates
open ios/FreedomDesk.xcodeproj
```

Command line, from the repository root:

```sh
# Simulator: build and test
xcodebuild -project ios/FreedomDesk.xcodeproj -scheme FreedomDesk \
  -destination 'platform=iOS Simulator,name=iPhone 16' test

# iPhone: compile only, without signing
xcodebuild -project ios/FreedomDesk.xcodeproj -scheme FreedomDesk \
  -destination 'generic/platform=iOS' CODE_SIGNING_ALLOWED=NO build
```

`xcrun simctl list devices` shows the simulator names you have. Do not pass `CODE_SIGNING_ALLOWED=NO` for the
simulator: without its ad-hoc signature the Keychain fails and the app has no identity.

On an Intel Mac run `build-core.sh --intel-sim` and delete the `EXCLUDED_ARCHS` line in `project.yml`.
After adding files or editing `project.yml`, run `xcodegen` in `ios/` (`brew install xcodegen`).

## Install on the iPhone 13 Pro Max

1. In Xcode, Settings > Accounts: add your Apple ID.
2. Connect the iPhone by cable and tap Trust on it. In Settings > Privacy & Security, turn on Developer Mode and restart.
3. In Xcode select the FreedomDesk project, target FreedomDesk, Signing & Capabilities, and choose your team.
   If the bundle identifier is taken, change it to something unique.
4. Choose the iPhone as the destination and press Run.
5. The first time, on the iPhone: Settings > General > VPN & Device Management > your Apple ID > Trust.

With a free Apple ID the app stops opening after 7 days; press Run again to renew it. A paid developer
account extends that to a year. The team id Xcode writes into the project is a local change; keep it out of commits,
or put it in `project.yml` if it should stay.

## First connection

1. Connect Tailscale on the iPhone, unless it is on the same network as the computer.
2. In the app, copy "This device's fingerprint". On each computer you want to reach without someone clicking Allow:

   ```sh
   freedomdesk authorize <fingerprint> --label iphone
   freedomdesk authorize --list        # to check
   ```

   Run it as the user (or with the `--config-dir`) that the host runs with. Add `--scope view` for a look-only key.
3. Add the machine and tap it. The app shows the computer's fingerprint; compare it with `freedomdesk id` there.
   After you trust it, it is pinned.
4. Allow local network access when iOS asks.

A pinned key that does not match stops the connection, with no way to continue. If the computer really was
reinstalled: Edit the machine, Forget the pinned key, and compare again.

## Using it

| Touch | Does |
|---|---|
| Tap | Left click; a blue ring shows the exact spot |
| Tap twice | Double click |
| Long press, or tap with two fingers | Right click (orange ring) |
| Drag with one finger | Drag with the left button held |
| Pinch | Zoom, up to 8x; the host then sends that part in full resolution |
| Drag with two fingers | Zoomed in: move the view. Whole screen: scroll |
| Drag with three fingers | Move the view |

Toolbar: hide, next tap is a right click, hand mode (one finger moves the view, two fingers scroll), keyboard,
Esc, Enter, zoom in or whole screen, disconnect. Drag the bar up or down to move it to the other edge. With the
keyboard open there are also Ctrl, Alt, Shift, ⌘/Win (each for the next key only), Tab and the arrows.

Leaving the app disconnects, because iOS freezes background connections. Coming back offers Reconnect.

## Security

* The private key is generated on the phone and stored only in the Keychain
  (`WhenUnlockedThisDeviceOnly`: not synced, not restored to another phone). It may survive deleting the app.
* The app offers the host only the view-only capability. It does not use the clipboard protocol and drops
  clipboard messages without logging their text.
* Nothing but the encrypted handshake is sent before the host's key is trusted.

## Limitations

* Direct connections only: no `relay://` addresses yet.
* Software H.264 decoding; VideoToolbox would save battery.
* No clipboard sync, file transfer, sound, or hardware-keyboard special keys (arrows, Esc, shortcuts).
* One-finger drags need about 0.1 s of contact before the button goes down, so a pinch does not click by accident.
* The Keychain item is not protected by Face ID.
