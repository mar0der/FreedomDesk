# PROGRESS — windows-viewer-relay (the20th session) — COMPLETE

_Finished 2026-11-29 ~20:45 UTC+4. Branch `windows-viewer-relay` @ local commits. **Not pushed to GitHub.**_

## Done
| Item | Result |
|------|--------|
| Acknowledge brief | This file + implementation |
| Windows cross-compile | `cargo build --release --target x86_64-pc-windows-gnu -p freedomdesk` → `target/x86_64-pc-windows-gnu/release/freedomdesk.exe` (~6.5 MiB) |
| Host gating | Windows build viewer-only (`host` Linux-only message) |
| Manifest / DPI | `crates/freedomdesk/build.rs` (asInvoker, PerMonitorV2) |
| fd-relay | Crates `fd-relay-proto`, `fd-relay`; bin `fd-relay`; `freedomdesk relay` |
| Integration | Host/viewer outbound dial; address `relay://SESSION@host` |
| Tests | `cargo test` workspace OK; `fd-relay` tcp_splice_smoke |
| E2E | `scripts/relay-e2e.sh` — **OK** (relay :47882, 3 frames) |
| Polish | GUI “Via relay” / “Direct”; error paths for relay auth |
| Docs | STATUS, SPEC M6 note, README, `docs/windows-relay-connect.md`, `docs/deploy/desk-relay-the18th.md` |
| SignPath prep | `scripts/sign-windows.md`, `.github/workflows/windows-viewer.yml` (dispatch only) |

## Commands (reference)
```bash
cargo test
cargo build --release --target x86_64-pc-windows-gnu -p freedomdesk
./scripts/relay-e2e.sh
```

## Relay crate state
- Control plane: postcard + `FDRL/1` prefix; pairing file `session host_token viewer_token`
- Data plane: opaque byte splice (TCP or WSS binary frames)
- E2E crypto: unchanged Noise_XX on loopback bridge after relay pairs

## Blockers
- None for this brief. **Mac host (M7)**, **STUN**, **SignPath signing**, **the18th deploy** — explicitly deferred.

## Next (Guardian / the21th)
1. Optional: push branch to remote `the21th` only.
2. Deploy fd-relay to the18th per `docs/deploy/desk-relay-the18th.md` after cross-machine test.
3. Petar: test `freedomdesk.exe` on Doka Windows laptop (corporate network + relay).
4. Enable SignPath + workflow dispatch after ~1 Dec credits reset.