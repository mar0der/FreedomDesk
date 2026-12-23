# Sharing a Mac (macOS host)

`freedomdesk host` on a Mac works like the Linux host: port 47801, same protocol, same device
identity as the viewer app (`~/Library/Application Support/org.FreedomDesk.freedomdesk`, so the
fingerprint does not change), same consent dialog, `authorized_viewers`, scopes, `revoke` / `kill`,
clipboard, relay and audit log. Existing viewers connect unchanged. Needs macOS 12.3 or newer.

> Status 2026-12-23: written and type-checked on Linux, **not yet run on a real Mac**.
> Checklist: [TESTING.md](TESTING.md), T4.

## 1. Set up

Do this **at the Mac**: macOS does not let remote tools click its permission prompts.

1. Install `FreedomDesk.app` in `/Applications` or `~/Applications`.
2. Start the background host (runs at every login, restarts if it stops, no sudo):
   ```
   /Applications/FreedomDesk.app/Contents/Resources/macos-host-agent.sh install
   ```
   Host options go after `--`, for example `install -- --clipboard --ctrl-as-command`.
   From a source checkout: `scripts/macos-host-agent.sh install --exe PATH`.
3. Allow both prompts in System Settings > Privacy & Security:

   | Permission | Without it |
   |---|---|
   | **Screen & System Audio Recording** | Viewers are refused and told why. Once allowed, the host restarts itself within seconds. |
   | **Accessibility** | Sessions are view-only. Works from the next session once allowed. |

4. Let a viewer in without a prompt (optional), with the fingerprint `freedomdesk id` prints there:
   ```
   /Applications/FreedomDesk.app/Contents/MacOS/freedomdesk authorize <VIEWER-FP> --label petar-linux
   ```

By default the host listens on the Mac's Tailscale address only. Without Tailscale pass
`-- --bind <LAN-IP>`. If Tailscale is not up yet at login, the host retries every 10 s.

Other commands: `macos-host-agent.sh status | restart | uninstall`. Log: `~/Library/Logs/FreedomDesk/host.log`.

## 2. Permissions in detail

`freedomdesk permissions` shows both states (exit code 0 = all granted); `--request` shows the macOS
prompts, `--open` opens the right System Settings panes.

- macOS ties a permission to the program that is **responsible**. Run from Terminal, that is Terminal
  (and Terminal would need the permission); run by the LaunchAgent, it is FreedomDesk. So the state
  that counts for the background host is the one it logs at start.
- **Rebuilding the app loses the permissions.** The app is ad-hoc signed, and that signature changes
  with every build. If FreedomDesk is switched on in System Settings but the host still reports a
  permission as missing, remove the entry with "−" and allow it again. To avoid this, create a
  self-signed code-signing certificate once (Keychain Access > Certificate Assistant) and build with
  `CODESIGN_IDENTITY="its name" scripts/macos-app.sh …`.
- Since macOS 15, macOS asks again about once a month whether FreedomDesk may keep recording the
  screen. Someone must answer at the Mac; only MDM can turn that off.
- If Accessibility stays off, macOS shows its prompt again at every login.
- If the macOS firewall is on, it may also ask to allow incoming connections.

## 3. Keyboard

Keys arrive as sent: Ctrl is Control, Alt is Option, Super is Command. But viewers send a Mac
keyboard's Cmd **as Ctrl** (made for Linux hosts), so Cmd+C from a MacBook reaches a Mac host as
Control+C. With `--ctrl-as-command` the viewer's Ctrl presses Command: Ctrl+C / Cmd+C copy, from any
viewer. The price: no Control key (Ctrl+C in Terminal) except the right Ctrl, which viewers do not send.
Keys authorised with `kind=agent` are never remapped.

Text is typed as characters, so any language works whatever the Mac's layout. Shortcuts use US key
positions.

## 4. Picture

Only the main display is shared. It is scaled to fit `--max-width` / `--max-height` (default
1920x1080) on the GPU before encoding, which keeps an M1 with 8 GB comfortable. For sharp text when
zooming in on a Retina display, raise them, for example `--max-width 3840 --max-height 2400`.

The host wakes the display when a session starts and keeps it from idling off during the session.
A Mac without a monitor may need a dummy display plug.

## 5. Limits

- The host runs inside your login session: not at the login window after a reboot, nor before
  FileVault is unlocked (milestone H6). The lock screen is untested.
- Keys without the `login` scope are disconnected when the Mac locks or another user is in front.
- macOS ignores remote clicks on its own permission dialogs.
- "Stop sharing" in the macOS menu bar ends the session and refuses all viewers for 5 minutes
  (restarting the host lifts that). To keep everyone out: `freedomdesk kill --hold`.
