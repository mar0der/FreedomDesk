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
