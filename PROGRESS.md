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