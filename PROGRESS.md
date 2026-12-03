# PROGRESS — windows-viewer-relay Phase A (the20th)

_Last updated: 2026-11-29 ~21:00 UTC+4. Branch `windows-viewer-relay`. **Local commits only — not pushed.**_

## Phase A milestones (Petar 29 Nov)

| # | Item | Status | Notes |
|---|------|--------|-------|
| 1 | Windows exe GUI subsystem | **Done** | `Subsystem 0x2 (Windows GUI)` — verify: `file` + `objdump -p … \| rg Subsystem` |
| 2 | Auto-reconnect + backoff | **Done** | GUI only; user Disconnect/Back does not reconnect |
| 3 | CLI + MCP relay/agent | **Done** | Cherry-picked `agent-interface` + relay in `ConnectOpts` / host relay loop kept |
| 4 | Connect polish | **Done** | `format_connect_error`, relay hints in editor, PerMonitorV2 manifest (unchanged) |
| 5 | Docs | **Done** | STATUS, README, `docs/windows-relay-connect.md`, this file |

## Verify (rerun before handoff)

```bash
cd /home/petar/Developer/FreedomDesk-win
cargo test
cargo build --release --target x86_64-pc-windows-gnu -p freedomdesk
file target/x86_64-pc-windows-gnu/release/freedomdesk.exe
objdump -p target/x86_64-pc-windows-gnu/release/freedomdesk.exe | rg Subsystem
./scripts/relay-e2e.sh
```

**Exe path:** `target/x86_64-pc-windows-gnu/release/freedomdesk.exe` (~6.5+ MiB)

**GUI subsystem check (2026-11-29):**

```
file: PE32+ executable (GUI) x86-64
objdump: Subsystem  00000002  (Windows GUI)
```

CLI build with console: `cargo build --features console --target x86_64-pc-windows-gnu -p freedomdesk`

## Tests

- `cargo test` — workspace OK (incl. agent/mcp, fd-proto caps, fd-relay)
- `scripts/relay-e2e.sh` — OK on the20th (:47882)

## MCP / agent

- `freedomdesk mcp` — stdio MCP (see `docs/agent-interface.md`)
- `freedomdesk agent machines|screenshot|…` — JSON CLI
- Relay: host field `relay://SESSION@url` (+ token via env/CLI as today)

## Blockers

- None for Phase A.
- Deferred: SignPath signing, the18th deploy (Guardian), Mac host M7, H2 session follow.

## Next

1. Petar: test `freedomdesk.exe` on Doka Windows laptop.
2. Guardian: the18th deploy after cross-machine relay test.
3. Optional: push `windows-viewer-relay` to `the21th` only (not GitHub until approved).
---

# Milestone 1 — desk-win-builder (the20th, 1 Dec 2026)

Scope: `~/Developer/_po/desk/builders/win.md` → "Milestone 1 scope — PO, 1 Dec 2026". Local commits only, not pushed.

| # | Item | Result |
|---|------|--------|
| 0 | Hygiene | `.e2e-secrets/`, `*.bak-*`, `agent-run.log.*` ignored; `client.rs.bak-http11` deleted (= pre-564d0d3 file); `docs/briefs/` removed (copy of PO inbox); `scripts/cross-e2e-21-20.sh` committed |
| 1 | Baseline | `cargo test` OK; Windows `--features vendored-openssl` build OK (PE GUI subsystem); `scripts/relay-e2e.sh` OK (needs `. /usr/local/bin/the20th-env` for X auth) |
| 2 | Cross-machine e2e | **Passed twice**: host the21th (127.0.0.1:47891, outbound) → fd-relay the20th `100.115.64.43:47890` → viewer the20th, frames decoded. the21th `FreedomDesk-win-wt` fast-forwarded to 0a437d7 (no edits) and rebuilt there. Script fixes: tokens via 0600 files (not argv), remote config in `/tmp`, cleanup by pid (old `pkill -f` killed its own ssh shell and left the temp dir). Everything shut down; system `freedomdesk.service` untouched on both |
| 3 | Saved relay token UX | Done. Masked **Relay token** field in the machine editor (keep / replace / forget); stored in `<config>/relay-tokens` (0600; per-user `%APPDATA%` on Windows), never in `machines`; follows address edits, removed with the machine. `viewer::connect` falls back to it → GUI, `view`, `agent`, `mcp` all work without flags. New `freedomdesk relay-token ADDR --stdin/--token-file/--forget`. Tests: store save/load/rename/forget/0600/validation, editor lifecycle, token not in machines file. `relay-e2e.sh` now connects via the saved token. Error strings never contain the token |
| 4 | Windows input | `keyboard-polish` (1608fc7, dc96c14) cherry-picked **cleanly** → 71e29f5, 7cc27f9. High-DPI: pointer math moved to `ViewXf::norm`/`fit_scale` (no behaviour change) + tests for 100/125/150/200 % DPI, letterbox, resize, zoom |
| 5 | wine smoke | Skipped: wine not installed (not installing it) |
| 6 | Docs | `docs/windows-relay-connect.md` (GUI token steps, `relay-token`), STATUS.md, this file |

Tests: workspace 118 passed, 0 failed, 2 ignored.
Exe: `target/x86_64-pc-windows-gnu/release/freedomdesk.exe` 13,069,312 B, sha256 `568c7b7299078852f73d926dabc631ef18eaea46c473c5d9d39034091b36a687` (at 0557f3a, unsigned).

Commits: ffd7f8d, 0a437d7, f9b0d9f, 7d389bb, 71e29f5, 7cc27f9, 0557f3a (+ this docs commit).

## Petar to test on the Doka laptop
1. Copy `freedomdesk.exe` to a user folder, double-click (SmartScreen: More info → Run anyway; unsigned).
2. Add machine: address `relay://SESSION@wss://<relay host>/<path>`, paste the **viewer** token in Relay token, Save, Connect. Check the fingerprint against `freedomdesk id` on the host.
3. Close and reopen the exe → Connect again without re-entering anything.
4. Typing: AltGr characters (e.g. `@`, `€` on a BG/DE layout), toolbar Ctrl+Alt+Del and Super buttons.
5. 125/150 % display scaling: clicks land where the cursor is, after resize and zoom.

## Notes for the PO / Guardian
- A long-running relay host on the20th (`--relay wss://www.petarpetkov.com/freedomdesk/relay --relay-session the20th`, started 29 Nov 23:48, config `~/.config/freedomdesk-relay`) runs from **this tree's `target/release/freedomdesk`**. Do not `cargo clean` this `target/`; better to install that binary to `~/.local/opt/freedomdesk/bin` and point the process there. Left running, untouched.
- Windows token file relies on the default per-user `%APPDATA%` ACL (same as `identity.key`); no explicit ACL is set.
- Windows AltGr through egui-winit still needs a real-keyboard check (step 4 above).

## Installed binaries on the20th (1 Dec 2026, 22:53)
Built from commit **5acb1a8** (`cargo build --release`), copied with `install -m 0755` (real files, not symlinks into `target/`):
- `~/.local/opt/fd-relay/bin/fd-relay` — per Petar's 1 Dec ruling. Binary only: no unit, nothing started.
- `~/.local/opt/freedomdesk/bin/freedomdesk` — now used by `freedomdesk-relay-host.service` (PO OK, 2 Dec 23:52): `run-host.sh` backed up to `run-host.sh.bak-20261202`, `BIN=` switched, service restarted. Verified: MainPID exe = installed path, same host fingerprint `EQSY-…-J5PO`, "Registering with relay … (session the20th)" logged, outbound connection to :443 ESTABLISHED. No rollback needed. From now on, update it only on purpose (`install -m 0755` + restart), never by rebuilding `target/`.
- `scripts/relay-e2e.sh` passed with both installed binaries; afterwards nothing was left running or listening.
- Nothing installed on the21th or the Mac; nothing changed on the18th or www.petarpetkov.com/freedomdesk.

## DONE_WINDOWS_VIEWER_RELAY

---

# Milestone 2 — Windows viewer + relay hardening (the20th, overnight 2–3 Dec 2026)

Scope: `~/Developer/_po/desk/builders/win.md` → "Milestone 2". Local commits only, no push, nothing on the18th.

| # | Item | Result |
|---|------|--------|
| 1 | Windows secret-file ACL | `fd_crypto::restrict_to_owner`: protected DACL, one ACE (current user, full control), via windows-sys; Unix 0600/0700. Applied to identity.key, relay-tokens, machines, authorized viewers; pre-existing files tightened on load; config folder locked only when we create it. Cross-compiles; Unix unit test; doc note in `docs/windows-relay-connect.md` |
| 2 | fd-relay hardening | Handshake timeout 10 s; control frame ≤ 1 KiB; WS message ≤ 64 KiB; 256 conns / 16 per IP (loopback = nginx exempt, nginx `limit_conn` added to deploy doc); per session one waiting host + one waiting viewer (newest wins) and one active pair (new pair closes old); keepalive 25 s; max wait 1 h; idle 15 min; max session 12 h; 5 s send timeout to waiting peers; half-close with grace; SHA-256 + constant-time token compare; session ids printable ASCII; no tokens/raw input in logs; redacting Debug. Flags on `fd-relay` and `freedomdesk relay`. **Also fixed:** plain `ws://` client bridge stalled (mutex held across a blocking read); WouldBlock on a large write killed WSS sessions; RST at close lost the last bytes. Host re-registers with backoff; host ends sessions after 45 s of viewer silence. 22 relay tests (malformed/oversize, slowloris, wrong token/role/session, duplicate host, pair replacement, keepalive/expiry, idle, lifetime, caps, WS/mixed/full-duplex 2 MB) |
| 3 | Viewer error matrix | Typed `RelayError` + `DialOptions` (connect 10 s, io 15 s, viewer waits 45 s for host). `relay_error_matrix` tests against a real local relay assert the exact message for wrong token (tcp+ws), unreachable (refused, DNS), wrong path (HTTP 404), host offline (tcp+ws), timeouts (no answer, WS upgrade, TLS), self-signed WSS, missing saved token; each checks the token is absent from message, Display and Debug |
| 4 | Reproducible exe | Found: cross-builds never embedded manifest/version (build.rs checked the build OS) — fixed. `--no-insert-timestamp`; `scripts/build-windows-release.sh` (fixed target dir because vendored OpenSSL bakes build paths into C strings, `--remap-path-prefix`, `--locked`). Two clean builds byte-identical (thin LTO `2121b8f7…`, fat LTO `0ec81b64…`). No local paths/user name in the exe. Documented in `scripts/sign-windows.md`; workflow uses the script. Not applied to SignPath |
| 5 | Size | Profile already cu=1/strip/panic=abort; fat LTO in the release script: 13,021,184 → 12,457,472 B (−4.3 %). Next lever: rustls instead of vendored OpenSSL (not done) |
| 6 | Review | Abacus (`QWEN3_8_FLASH_NEXT` — the valid id for Qwen3.8-Flash-Next; the `Qwen/…` form falls back to ROUTE_LLM per SEATS.md) ran twice, both timed out without findings (it read the diff then explored until the limit); stopped there. Independent Claude sub-agent review instead: 10 findings (3 low–medium), **all fixed** in bf90e83 |
| 7 | Docs | SPEC §7.1 (what ships) + M6 row, STATUS, this file, deploy doc (limits, nginx `limit_conn`, relay upgrade note), sign-windows.md |

Tests: workspace **150 passed**, 0 failed, 2 ignored. Clippy clean (Linux + Windows target). `scripts/relay-e2e.sh` OK; cross-machine e2e (host the21th → relay/viewer the20th) OK on bf90e83; new client also verified against the old bbe4338 relay (tcp + ws) — i.e. the relay currently behind www.petarpetkov.com keeps working.

Commits: 688e1d5, 07ace8e, 0a7e864, cfb33d8, 69c5075, 4253dab, bf90e83 (+ docs).

Notes for PO / Guardian:
- `freedomdesk-relay-host.service` still runs the installed 5acb1a8 binary (deliberately not refreshed). Refreshing it to this branch gets the 45 s viewer-silence fix and relay re-registration: `install -m 0755` + restart, verify fingerprint `EQSY-…` re-registers.
- The deployed the18th relay is pre-hardening. Upgrade steps are in `docs/deploy/desk-relay-the18th.md` (Guardian; not done here).

**Exe for Petar (reproducible, unsigned):** `dist/windows/freedomdesk.exe` on the20th (gitignored), 12,461,568 B, sha256 `7971f7bd2232d0127acea6e1069955843e500a8e302077a8ac4a072ec647395e`, code at bf90e83, rustc 1.99.1, mingw-w64 GCC 13. Rebuild: `scripts/build-windows-release.sh --clean`.
Doka-laptop checks are unchanged from Milestone 1 (saved token connect, AltGr, 125/150 % clicks), plus: `Get-Item freedomdesk.exe | % VersionInfo` shows FreedomDesk 0.1.0, and `icacls "$env:APPDATA\FreedomDesk\freedomdesk\config\relay-tokens"` lists only the user.

## DONE_WINDOWS_HARDENING

---

# Milestone 3 — robustness (the20th, 3 Dec 2026)

Scope: `~/Developer/_po/desk/builders/win.md` → "PO, 3 Dec 2026 ~03:10". Local commits only, no push, nothing on the18th, no UI on the20th's display.

**A. Relay-host binary refreshed (03:07):** `~/.local/opt/freedomdesk/bin/freedomdesk` = 9a16a42 build (rollback copy `freedomdesk.5acb1a8` beside it); `~/.local/opt/fd-relay/bin/fd-relay` refreshed too (`fd-relay.5acb1a8` kept; binary only, nothing started). Service restarted: installed path, same fingerprint `EQSY-…-J5PO`, "Registering with relay", :443 ESTABLISHED. The the18th relay predates keepalives, so the host now logs "relay went silent; re-registering" every ~2 min and re-registers immediately (verified 03:09:39) — expected until that relay is upgraded. No rollback needed.

| # | Item | Result |
|---|------|--------|
| 1 | Property/fuzz tests | proptest (stable). cargo-fuzz needs nightly (only stable installed) → not used. Covered: fd-proto decode (arbitrary + mutated valid + roundtrips + huge length prefixes), fd-relay-proto control frames, fd-crypto Noise handshake garbage + garbage/bit-flipped frames on a live session, live relay fuzz (raw/odd frames/WS) with a tokio panic hook, host `crop_rect` from any SetView, fd-input keysym/coords/scroll, fd-codec `fit_size`, viewer-name sanitising, addresses/fingerprints, config files. Long runs (each < 10 min): 300k proto, 300k relay-proto, 3k Noise, 4k live relay, 50k parsers — clean. **Found:** `fit_size` divide-by-zero for a 0 px source (host-side value, not viewer-controlled) → fixed + regression test. 7a44d73 |
| 2 | rustls | Done (contained). rustls 0.23 + ring + rustls-platform-verifier (Windows cert store → corporate inspection CAs work; documented in `docs/windows-relay-connect.md`), HTTP/1.1 ALPN kept. OpenSSL/native-tls/`vendored-openssl` gone on all targets. Error matrix unchanged and green; live handshake-only check: TLS 1.3 + ALPN http/1.1 to the HTTP/2 nginx; expired cert → "not trusted". No relay-side TLS exists (nginx terminates), nothing to change there. **Found while checking the exe:** it imported `libstdc++-6.dll` (openh264 C++) since the first Windows build — would not start on stock Windows. Fixed: static libstdc++ via build.rs; release script now fails on any non-system DLL import. Exe 12,457,472 → **8,551,936 B**; clean build 8 → 3 min; reproducible (two clean builds `a831248e…fea1`). 499386b |
| 3 | Consent dialog | Closed when the viewer leaves: `consent::ask` takes a still-wanted callback, host polls non-consuming `SecureReader::peer_closed()`, kills the dialog, audits `viewer_left`. Unit tests use plain processes instead of the dialog (no UI). d4d7a7e |
| 4 | Verification | Workspace **175 passed**, 0 failed, 4 ignored (network/long-run); clippy clean Linux + Windows; `relay-e2e.sh` OK; cross-machine e2e (host the21th → relay/viewer the20th) OK on 499386b |

**Exe for Petar:** `dist/windows/freedomdesk.exe` (the20th, gitignored), 8,551,936 B, sha256 `a831248e436af0350003605e895206e00c89319bcb7db04bc450bd7d30b8fea1`, code at 499386b, unsigned. This is the first build that should start on a stock Windows laptop (earlier ones needed libstdc++-6.dll). Petar's checks: double-click starts with no "DLL missing" error; then the Milestone 1/2 checks.

## DONE_M3_ROBUSTNESS

---

# Relay back-compat (the20th, 3 Dec 2026 06:30–07:00)

Scope: `win.md` → "PO, 3 Dec 2026 ~06:30". Fix on our side only; nothing on the18th; no push.

- **Cause:** since the 03:07 refresh a waiting host treated 120 s of relay silence as a dead link; the the18th relay (bbe4338) sends nothing while a peer waits → re-register every ~2 min, with a short gap a viewer could hit.
- **Fix (324bbc9):** the silence timeout applies only once the relay has proved it sends keepalives (a second WaitPeer); against older relays a waiting host just waits, and TCP keepalive (60 s idle / 15 s interval, socket2) on every relay socket detects dead paths with any relay version. No protocol change. Host `VIEWER_SILENCE` 45 → 20 s, because old relays don't pass an unclean viewer drop to the host and 45 s raced the viewer's 45 s relay wait (test asserts silence ≤ half the viewer wait).
- **Tests:** fake legacy relay (silence ≠ death; close ends the wait), fake keepalive relay that goes silent (detected), host-loop churn checks with viewers dialing at arbitrary moments against the current relay (normal suite) and against a **real bbe4338 relay** built in a scratch worktree (`FD_OLD_RELAY_BIN`, ignored test): 60 s ws + 30 s tcp with a 1 s threshold (≈ 90 threshold windows), zero idle re-registrations, every viewer connected.
- **Version matrix (real binaries, `relay-e2e.sh` with RELAY_BIN/HOST_BIN/VIEW_BIN):** OK for relay O/host O/viewer O tcp; relay N/host O/viewer N tcp; relay N/host O/viewer O tcp; relay O/host N/viewer O tcp; relay O/host N/viewer N ws; relay N/host N/viewer N tcp+ws. Fails only for **old hosts on plain ws://, even against the old relay** — the pre-existing bbe4338 ws:// bridge bug fixed in M2; production uses wss://, which bbe4338 handled separately. (A first matrix run was disturbed by the20th's X session briefly changing, 06:43–06:49; rerun after.)
- **Installed service:** `~/.local/opt/freedomdesk/bin/freedomdesk` = 324bbc9 (rollback copies `freedomdesk.9a16a42`, `freedomdesk.5acb1a8`; same for fd-relay, binary only). Restarted 06:44:30: same fingerprint `EQSY-…-J5PO`, registered, :443 ESTABLISHED; **0 re-registrations in the following 10 min 22 s** (was one every ~2 min).
- **Windows exe:** `dist/windows/freedomdesk.exe` rebuilt with the script: 8,552,448 B, sha256 `ad8740a8a9f987840db942ba763643dc3a08ffcedb3edbd0678bb8d814b3e8fc`, two clean builds identical, system-DLL check passed.
- Workspace tests 178 + ignored (old-relay, network, long-run); clippy clean.

## DONE_RELAY_COMPAT
