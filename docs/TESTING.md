# FreedomDesk test checklist (P0)

Build (Ubuntu 24.04): `sudo apt install build-essential nasm libx11-dev libxcb1-dev libxkbcommon-dev`
plus a Rust toolchain (rustup), then `cargo build --release -p freedomdesk`.
(`nasm` is optional but halves H.264 encode time; without it OpenH264 silently builds plain C.)
macOS: `brew install nasm` (optional), then the same cargo command.
Binary: `target/release/freedomdesk`.

## T1 — loopback smoke (the21th alone)
`scripts/smoke-local.sh` (env: `FRAMES`, `RUNS`, `PROFILE`). View-only, no input injected.

## T2 — the21th host ↔ the20th viewer over Tailscale
On **the21th** (in the GNOME session, or from ssh/tmux with `DISPLAY=:0 XAUTHORITY=/run/user/1000/gdm/Xauthority`):
```
freedomdesk id                      # note the host fingerprint
freedomdesk host                    # binds the Tailscale IP, port 47801
```
On **the20th**:
```
freedomdesk view the21th --expect-fingerprint <HOST-FP>
# or without the flag: it shows the fingerprint and asks y/N before trusting
```
A consent dialog appears on the21th → **Allow**. Then check:
- [ ] picture appears < 2 s after Allow; title bar shows fps + rtt
- [ ] mouse move / left / right / middle click / scroll / drag a window
- [ ] terminal: type `ls -la | grep x`, Ctrl+C, arrows, Tab completion, Backspace
- [ ] browser: type a URL, Ctrl+L, Ctrl+T, Ctrl+W
- [ ] Bulgarian text: `здравей` typed via the viewer's layout appears correctly
- [ ] close viewer window → host logs "session … ended", accepts a new connection
- [ ] reconnect ×20 (headless): `for i in $(seq 20); do freedomdesk view the21th --headless --seconds 2; done`
      (needs the viewer in the host's `--unattended-viewer` list, otherwise each run prompts)
- [ ] mouse cursor visible and tracking in the viewer
- [ ] idle desktop: host CPU near zero (no changed frames are sent)
- [ ] Deny in the dialog → viewer prints "host denied"
- [ ] wrong `--expect-fingerprint` → refused before any video
- [ ] `~/.config/freedomdesk/audit.log` on the host has one line per session

Unattended (skip the dialog for a known viewer): on the viewer run `freedomdesk id`, then
`freedomdesk host --unattended-viewer <VIEWER-FP>` on the host.

## T3 — Petar's MacBook Air (Apple Silicon) viewer → the21th

The viewer needs no macOS permissions (it doesn't capture or inject anything locally).
Hosting a Mac does: see T4 and [macos-host.md](macos-host.md).

**The app (recommended, no terminal):** `FreedomDesk-macos-aarch64.app.zip` from the CI
artifact `freedomdesk-macos-aarch64` (or a release, once Petar OKs one). Unzip, move
`FreedomDesk.app` to `~/Applications` (or /Applications). It is ad-hoc signed, not notarised, so
macOS blocks the first launch of a downloaded copy. Either run
`xattr -dr com.apple.quarantine ~/Applications/FreedomDesk.app` once, or try to open it and then
use System Settings → Privacy & Security → "Open Anyway". Then double-click it:
- the window lists saved machines; **Add machine** → name, address (`100.116.143.66`), and
  optionally the fingerprint (`L4O7-LFLS-PTVE-HW7U-RR6P-VZWO`), → **Connect**;
- without a saved fingerprint, the first connect shows the host's fingerprint to compare; after
  "They match" it is pinned and saved with the machine;
- **Disconnect** is in the top-edge toolbar; when a session ends, "Back to machines" returns to the list;
- the app shares the CLI's identity and pins (`~/Library/Application Support/org.FreedomDesk.freedomdesk`),
  so a Mac already authorised on the host stays authorised.

**Or the command-line binary** — either:
- **Build on the Mac** (Rust ≥ 1.89; nasm not needed):
  ```
  git clone https://github.com/mar0der/FreedomDesk && cd FreedomDesk
  cargo build --release -p freedomdesk --locked
  cp target/release/freedomdesk ~/bin/   # or run it in place
  ```
- **Or download the release** (pre-release `v0.1.0-alpha.1`; newer tags: see the Releases page). Use curl, not the browser, so
  Gatekeeper doesn't quarantine the unsigned binary:
  ```
  curl -LO https://github.com/mar0der/FreedomDesk/releases/download/v0.1.0-alpha.1/freedomdesk-macos-aarch64.tar.gz
  curl -LO https://github.com/mar0der/FreedomDesk/releases/download/v0.1.0-alpha.1/freedomdesk-macos-aarch64.tar.gz.sha256
  shasum -a 256 -c freedomdesk-macos-aarch64.tar.gz.sha256 && tar xzf freedomdesk-macos-aarch64.tar.gz
  ```

**Authorise the Mac on the host** (once — so nobody has to click Allow on the21th):
```
./freedomdesk id                                   # on the Mac: note "Device fingerprint"
ssh the21th sudo /usr/local/bin/freedomdesk --config-dir /etc/freedomdesk authorize <MAC-FP> --label petar-macbook
#  (the21th runs the system service since H1; the file must stay world-readable: 0644)
```
(Without this, the21th shows an Allow/Deny dialog and auto-denies after 30 s.)

**Connect:**
```
./freedomdesk view 100.116.143.66 --expect-fingerprint L4O7-LFLS-PTVE-HW7U-RR6P-VZWO
```
Checklist: same as T2, plus Mac specifics —
- [ ] Cmd+C / Cmd+V / Cmd+T act as Ctrl+C / Ctrl+V / Ctrl+T on the Linux host
- [ ] trackpad scrolling (both axes) and two-finger right click
- [ ] Retina scaling: pointer lands exactly where clicked
- [ ] known gap: Option+key special characters are not forwarded yet
- [ ] cursor follows the trackpad instantly (drawn locally, remote shape: arrow / I-beam / hand)
- [ ] zoom: pinch, Ctrl+Option+scroll, Ctrl+Option+1 (1:1), Ctrl+Option+0 (fit), toolbar at the top edge
- [ ] zoomed in, 4K text is sharp (host crops natively); edge-pan by moving to the window edge
- [ ] clicks land exactly under the cursor at fit, 1:1 and 400%
- [ ] app: double-click launches; add / edit / remove a machine; quick connect; Disconnect → list
- [ ] app: lock the21th (Super+L) from the viewer, unlock by typing the password

## T4 — a Mac as host

Setup and permissions: [macos-host.md](macos-host.md). Not run on a real Mac yet; everything
below is open. First alone on the Mac, then from the20th and from another Mac:

- [ ] `cargo test -p fd-capture -p fd-input -p fd-crypto -p freedomdesk`
- [ ] `cargo run -p fd-capture --example snap` writes a correct picture (colors, not upside down)
- [ ] `freedomdesk permissions` is right before and after granting; `--request` shows both prompts
- [ ] host without Screen Recording: the viewer is told why; after granting, the host restarts itself
- [ ] host without Accessibility: the session is view-only and the log says so
- [ ] `freedomdesk id` is the same as before hosting; an existing viewer connects unchanged
- [ ] consent dialog appears in front; Allow, Deny and timeout work; it closes when the viewer leaves
- [ ] pointer lands exactly where clicked (Retina and scaled modes); double-click, drag, right-click, scroll direction
- [ ] typing: `ls -la | grep x`, `здравей`, `é€😀`; Shift+arrows, Option+arrows, F-keys, Backspace / Delete
- [ ] Ctrl+C in Terminal; with `--ctrl-as-command`, Cmd+C / Cmd+V from a Mac viewer
- [ ] cursor shape changes (I-beam, hand), or a plain arrow if macOS no longer reports it
- [ ] resolution change and unplugging / plugging a monitor during a session: picture and pointer recover
- [ ] display asleep before connecting: it wakes; idle desktop: host CPU near zero
- [ ] **quitting the consent dialog (Cmd+Q, Dock > Quit) denies**
- [ ] log has no "display data may be stale" line after resolution / monitor changes
- [ ] menu bar "stop sharing" ends the session and keeps viewers out for 5 min; clipboard both ways with `--clipboard`
- [ ] lock the Mac during a session: does the picture continue, and does typing the password unlock it?
- [ ] a key without the `login` scope is disconnected when the Mac locks
- [ ] `macos-host-agent.sh install`, log out and in, `status`, `uninstall`
