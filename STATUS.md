# STATUS — FreedomDesk PO (the21th)

_Last updated: 2026-12-23 — branch `macos-host` (the20th)_

## Now (macos-host @ the20th, M7)
- **macOS host implemented, not yet run on a Mac.** ScreenCaptureKit capture, CGEvent input, `freedomdesk permissions`, LaunchAgent (`scripts/macos-host-agent.sh`); same port, protocol, identity, access list, consent and audit as Linux. Usage and limits: `docs/macos-host.md`. Checked on the20th only: Linux tests, plus clippy of the whole binary for `aarch64-apple-darwin` (`cargo-zigbuild clippy`, no linking).
- **Next:** native build and checklist T4 (`docs/TESTING.md`) on the Mac mini. **Petar:** allow Screen Recording + Accessibility at the Mac (cannot be done remotely).
- Lock check on macOS fails closed (Linux finding below unchanged).

## Now (windows-viewer-relay @ the20th, Phase A)
- **UI refresh (23 Dec, branch `ui-refresh-icon`, local):** new app icon (`packaging/macos/make-icon.sh`), light/dark palette, machine cards with platform colors (sidecar `<config>/machine-platforms`). Not checked on a real Mac or Windows desktop yet.
- **Windows viewer cross-build:** `freedomdesk.exe` via `x86_64-pc-windows-gnu` (viewer-only; host gated Linux). **PE subsystem Windows GUI** (double-click: no console; `build.rs` `-mwindows`, `--features console` for CONSOLE). Manifest asInvoker + PerMonitorV2 + version info — **actually embedded since 3 Dec** (before, cross-builds had no resources). Reproducible: `scripts/build-windows-release.sh`.
- **H3 (5 Dec): scoped permissions + kill/revoke** — `authorized_viewers` v2 (`scopes=view,control,login kind=agent until= state=revoked`, v1 unchanged), host enforcement after the handshake (no `control` = no input/clipboard writes, audited; no `login` = refused at greeter/lock; revoke/kill/expiry end live sessions in ~0.1 s), `authorize --scope/--kind/--until/--list`, `revoke`, `kill`. Live `freedomdesk.service` / relay host not switched to it. **Independent review (5 Dec): 9 open findings, not fixed (wrap-up order)** — lock check fails open when the session is unknown (no-`login` keys), input still injected ~0.1–0.4 s after revoke/kill, `kill`/`--hold` miss sessions still in consent, hung `loginctl` delays kill, view-only key receives host clipboard, `--until` >9999 makes the list invalid, kill/revoke on wrong config dir, scope drop doesn't end consent sessions, unlocked concurrent list writes. Next H3 step.
- **Relay back-compat (3 Dec 06:30):** no more ~2 min re-register churn against the old the18th relay (silence timeout only after the relay shows keepalives; TCP keepalive for dead links); host VIEWER_SILENCE 20 s. Verified against a local bbe4338 relay and a version matrix; installed service churn-free over 10 min.
- **Milestone 3 (3 Dec, robustness):** proptest/fuzz on every untrusted-input parser (long runs clean; found+fixed `fit_size` div-by-zero); **rustls** (OS trust store, HTTP/1.1 ALPN) replaced OpenSSL; **Windows exe imported libstdc++-6.dll since the first build** (would not start on stock Windows) — fixed with static libstdc++ + an import allowlist in the release script; exe 12.46 → 8.55 MB; consent dialog now closes when the viewer leaves. Tests 175 (+4 ignored).
- **Milestone 2 (3 Dec, hardening):** fd-relay limits (handshake 10 s, 1 KiB control frame, 64 KiB WS message, 256 conns / 16 per IP, keepalive, max wait 1 h, idle 15 min, max session 12 h, one waiting host + viewer and one active pair per session); WS client bridge fixed (ws:// stall, backpressure, graceful close); typed relay errors with tested user messages (wrong token, unreachable, host offline, TLS, timeout); host re-registers with backoff and ends silent sessions after 45 s; Windows user-only DACL on identity/relay-tokens; byte-identical reproducible exe, fat LTO 12.46 MB. Independent review: 10 findings, all fixed. Tests 150 (+2 ignored).
- **Milestone 1 (1 Dec):** saved relay token per machine (masked editor field, `<config>/relay-tokens` 0600, `freedomdesk relay-token`), so a saved relay machine connects on double-click; `keyboard-polish` cherry-picked (AltGr/Option text, Ctrl+Alt+Del + Super buttons); high-DPI mapping unit tests; cross-machine relay e2e host the21th → relay/viewer the20th passed.
- **GUI polish:** saved `relay://…` machines, friendly connect errors, **auto-reconnect with backoff** after unintended session drops (not after Disconnect).
- **Agent + MCP:** `freedomdesk agent` / `freedomdesk mcp` merged from `agent-interface` (clipboard caps + relay addresses). See `docs/agent-interface.md`.
- **fd-relay:** `fd-relay` / `freedomdesk relay` — pairing tokens, TCP + WebSocket, opaque splice, hardened limits (SPEC §7.1). E2E `scripts/relay-e2e.sh` passed on the20th (ports 47882, DISPLAY).
- **CLI:** `--relay` / `--relay-session` / `--relay-token` on host + view; saved address `relay://SESSION@host`.
- **Deploy prep:** `docs/deploy/desk-relay-the18th.md` (nginx + systemd, **not deployed**).
- **SignPath:** `scripts/sign-windows.md`, `.github/workflows/windows-viewer.yml` (`workflow_dispatch` only, **not pushed**).
- **Test matrix:** the20th ↔ the21th relay e2e approved; MacBook Air / Mac mini later. Windows host + Mac host remain **M7**.

## Now (main line, prior)
- **GUI launcher shipped** (Petar 2026-11-07 "no terminal"): `freedomdesk` with no args / **FreedomDesk.app** (macOS aarch64, CI artifact, ad-hoc signed) opens a machine list (add/edit/remove, quick connect), first-connect fingerprint check, session in the same window, Disconnect → back. Reviewed by a sub-agent; 9 findings fixed.
- **H1 on the21th: done + verified** (GDM restarted by Guardian 11:05, no reboot). Xorg greeter, desktop 1920×1080@60 via the TV's own 1080p EDID pin + NVIDIA `LimitFrameRateWhenHeadless=false` (Guardian's extension; backup ~/Developer/_po/backup-virtualdisplay-20261107-110154). Verified 11:50: 30 changes/s with TV off; service follows console (desktop → greeter → desktop); greeter + lock screen captured and take remote input. Login/unlock with a password from the viewer: Petar to try (no password here). Petar's Mac session 11:32: 1155 input events, 0 failed.
- **H1 on the20th: applied 11:53, GDM restart pending (Guardian)**: WaylandEnable=false, `--headless-unthrottle` (limiter off only, no EDID/mode change: TV keeps its picture), service live on 100.115.64.43:47801, host FP `JSKM-BJCM-CFU6-SOGX-HS7J-PH6U`, authorised: Mac + the21th. Backup /var/backups/freedomdesk-h1/20261107-115305; scripts in the20th:~/freedomdesk-h1.
- Petar's 09:44 1 fps test: cause = NVIDIA headless 1 fps limiter (TV in standby) → fixed on the21th by H1 (above). 73b525a/6cdf075: dark-display warning, per-session stats, adaptive quality, SetView debounce.
- **v0.1.0-alpha.2 published** (pre-release, Petar OK 11:36): tag → 6cdf075, .app zip + CLI tarballs + sha256. Notes via `.github/release-notes/<tag>.md` (workflow `release-notes.yml`).
- Mac swap to the v2/GUI build: Guardian.

## Feature branches (not on main; main = bd2e64f)
| Branch | State |
|---|---|
| `agent-interface` | **pushed** (ad04be3, Petar OK): `freedomdesk agent` CLI + `freedomdesk mcp` stdio server (H4 first cut), read-only default, agent.toml opt-in, kill switch, security-reviewed. Policy mode OFF by default: a shell-capable agent can bypass the allow-list (documented). Untested against real host/X/clients. Based on `clipboard`. |
| `clipboard` | local: opt-in text clipboard sync, capability-negotiated |
| `keyboard-polish` | local: Mac Option / AltGr text, Ctrl+Alt+Del + Super buttons; **also cherry-picked into `windows-viewer-relay`** (1 Dec); needs a real Windows keyboard check |
| `ios-viewer` | local: `fd-viewer-core` (C ABI, gestures) + plan; no iOS build possible here |
No merge to main, tag or release without Petar's OK. Decisions: outbox/DECISIONS.md (D1–D20).

## Milestones
| M | Goal | State |
|---|------|-------|
| M0–M3 | P0 capture→encode→viewer, crypto, consent, DoS limits | ✅ |
| GUI | Launcher + saved machines + macOS .app | ✅ CI; Petar test 20 Nov |
| **H1** | Xorg greeter, no-monitor EDID, root service | ✅ the21th · 🔶 the20th (GDM restart pending) |
| H2, H5, H6 | Session follow w/o reconnect, Wayland, macOS headless | ⏳ SPEC §16 |
| **H3** | Scoped permissions + kill/revoke | ✅ branch `windows-viewer-relay` (5 Dec): scopes view/control/login, kind=agent, until=, revoke, kill; enforced on the host; Xvfb-tested. Live services not switched (Petar) |
| H4 | Agent MCP + CLI | 🔶 branch `agent-interface` (pushed) |
| M4 | Join code + autostart (service now covers autostart) | ⏳ |
| I1 / A1–A2 | iPhone viewer, controlling agents (plan only) | 📝 SPEC §17 |
| **M6** | Relay (fd-relay, WSS path) | 🔶 branch `windows-viewer-relay` |
| **M7** | macOS host (Windows host not started) | 🔶 branch `macos-host`, native test pending |
| M5, M8–M10 | Clipboard/files, HW encode, packaging/crash reporter | ⏳ |

## Decisions (taken)
- One binary; TCP + Noise_XX; postcard; protocol v2.
- Root does no network parsing: service supervisor only; host runs as gdm / the user.
- Keep auto-login; no TOTP for login/lock; Macs: one provisioning visit each; alpha.1 + alpha.2 pre-releases kept; no new tags without OK.
- the20th: no EDID snippet while its TV is off (can't read the TV's own EDID; must not override the TV picture). Reboot/GDM restart only via Guardian.
- OpenH264 from source. ⚠ patent cover only for Cisco's binary — decide before packaging.

## Blocked / needs Petar or Guardian
1. ~~the20th GDM restart~~ done 14:55 on 7 Nov; verified (outbox 20261107-1520): service, X11, limiter option OK; ~0.2 fps while its TV is off (no lit output, expected); TV-on picture check needs a human.
2. Petar: physical TV check on the21th (1080p shows), and a password login/unlock from the viewer.

## Known gaps
- the20th streams ~0.2-1 fps while its TV is off (no lit output; no EDID pin by design).
- Session change (greeter ↔ desktop) ends the session; the GUI viewer now **auto-reconnects with backoff** (Phase A). Following the session without a reconnect is H2 (not started: needs greeter/desktop switching on a test machine).
- Windows AltGr / macOS Option typing and the Ctrl+Alt+Del / Super buttons are on this branch (`keyboard-polish`, M1); still need a real-keyboard check on Windows (Doka laptop test).
- Consent dialog now closes when the viewer leaves (M3, d4d7a7e).
- .app is not notarised: first launch needs `xattr -dr com.apple.quarantine` or "Open Anyway".
- The the18th relay is pre-hardening (no keepalive); current clients cope (relay-compat, 324bbc9). Upgrade steps: `docs/deploy/desk-relay-the18th.md` (Petar/Guardian).

## Notes
- Do not disturb `freedomoffice-claude` or `the21th-claude`.
