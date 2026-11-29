# Connect from Windows (viewer) via relay

Corporate networks often allow **outbound HTTPS/443 only**. FreedomDesk relay pairs an **outbound host** (home Linux/Mac) with an **outbound viewer** (Windows laptop); the relay never decrypts session traffic.

## Portable viewer

```text
target\x86_64-pc-windows-gnu\release\freedomdesk.exe
```

No installer. Double-click or run from a folder you control.

## Relay + host (home Linux)

On a machine running the relay (or behind nginx WSS):

```bash
fd-relay --listen 127.0.0.1:47880 --pair myhome:HOSTTOKEN:VIEWTOKEN
```

Host registers outbound:

```bash
freedomdesk host --relay wss://desk-relay.example.com/v1/relay \
  --relay-session myhome --relay-token HOSTTOKEN
```

## Viewer (Windows)

```powershell
freedomdesk.exe view relay://myhome@desk-relay.example.com/v1/relay --relay-token VIEWTOKEN
```

Or save in the machine list (GUI) with address `relay://myhome@wss-host` and pass token when connecting.

## Direct (LAN / Tailscale) still works

```powershell
freedomdesk.exe view 100.x.x.x:47801 --expect-fingerprint XXXX-...
```

The GUI shows **Via relay** vs **Direct** while connecting.

## CLI / MCP

- `freedomdesk relay` — run relay (alias for `fd-relay`)
- Host/viewer relay flags: `--relay`, `--relay-session`, `--relay-token`
- `freedomdesk agent` / `freedomdesk mcp` — agent control; saved `relay://SESSION@host` addresses work like the GUI (set `--relay-token` or store token in the address line per your setup). See [docs/agent-interface.md](agent-interface.md).
- Windows `freedomdesk.exe` is built as **Windows GUI** subsystem (no console on double-click). Subcommands attach a console; use hidden `--console` on the GUI entry or `cargo build --features console` for a CONSOLE binary when debugging.

## Signing

Unsigned builds until SignPath Foundation — see [scripts/sign-windows.md](../scripts/sign-windows.md).