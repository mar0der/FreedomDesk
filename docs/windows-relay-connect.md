# Connect from Windows (viewer) via relay

Corporate networks often allow **outbound HTTPS/443 only**. FreedomDesk relay pairs an **outbound host** (home Linux/Mac) with an **outbound viewer** (Windows laptop); the relay never decrypts session traffic.

## Portable viewer

Download the unsigned GUI build from `https://www.petarpetkov.com/freedomdesk/` (or build `target/x86_64-pc-windows-gnu/release/freedomdesk.exe`). No installer. Double-click or run from a folder you control. Verify the SHA-256 on that page with:

```powershell
Get-FileHash .\freedomdesk.exe -Algorithm SHA256
```

Windows SmartScreen may warn; the build is unsigned until SignPath Foundation signing is enabled.

**Company networks with HTTPS inspection:** `wss://` relay connections use rustls with the
**Windows certificate store** (rustls-platform-verifier), the same trust a browser uses. If IT
installed an inspection CA in Windows, the relay connection works through it; if the proxy's CA
is *not* trusted by Windows, the viewer says "the relay's certificate is not trusted … or
intercepted". Session content stays end-to-end encrypted (Noise) either way — an inspecting
proxy sees only ciphertext and cannot impersonate the pinned host key.

Cross-compile (mingw-w64; pure-Rust TLS, no OpenSSL). Reproducible release build: `scripts/build-windows-release.sh`.

```bash
cargo build --release --target x86_64-pc-windows-gnu -p freedomdesk
```

## Relay + host (home Linux)

On a machine running the relay (or behind nginx WSS):

```bash
fd-relay --listen 127.0.0.1:47880 --pair myhome:HOSTTOKEN:VIEWTOKEN
```

Host registers outbound (prefer a 0600 token file so the secret is not on the process command line):

```bash
freedomdesk host --relay wss://desk-relay.example.com/v1/relay \
  --relay-session myhome --relay-token-file /etc/freedomdesk/host.token
```

`--relay-token` is still accepted.

## Viewer (Windows)

The address **must include the `wss://` scheme** after `@`, otherwise it is treated as a raw TCP relay:

```powershell
freedomdesk.exe --config-dir $env:APPDATA\FreedomDesk\doka-viewer view `
  "relay://myhome@wss://desk-relay.example.com/v1/relay" `
  --relay-token-file $env:APPDATA\FreedomDesk\doka-viewer\relay.token `
  --expect-fingerprint XXXX-...
```

Copy the viewer identity (`identity.key`) and token file privately; never publish pairing tokens. A pre-authorized viewer fingerprint skips the host consent prompt.

### Easiest: save it in the GUI (double-click, no flags)

1. Double-click `freedomdesk.exe` → **➕ Add machine**.
2. Address: `relay://SESSION@wss://desk-relay.example.com/v1/relay` (the `wss://` is required).
3. Paste the **viewer** token into **Relay token** (masked). Leave Fingerprint empty to check it on first connect, or paste it.
4. Save → **Connect**. Next time just click Connect.

The token is stored in `%APPDATA%\FreedomDesk\freedomdesk\config\relay-tokens` (same place as `identity.key`). On Windows both files, and the config folder, get an explicit **user-only ACL** (protected DACL: one ACE, you, full control; nothing inherited from `%APPDATA%`), checkable with `icacls`; on Linux/macOS they are `0600` / `0700`, never in the `machines` list. Edit the machine to replace the token (leave the field empty to keep it) or tick **Forget the saved token**. Removing the machine forgets it too.

Without a GUI (scripts, agents), save it once from a file or stdin — never as a command-line argument:

```powershell
Get-Content .\relay.token | .\freedomdesk.exe relay-token "relay://myhome@wss://desk-relay.example.com/v1/relay" --stdin
```

`view`, `agent` and `mcp` then use the saved token for that address; `--relay-token(-file)` still overrides it.

## Direct (LAN / Tailscale) still works

```powershell
freedomdesk.exe view 100.x.x.x:47801 --expect-fingerprint XXXX-...
```

The GUI shows **Via relay** vs **Direct** while connecting.

## CLI / MCP

- `freedomdesk relay` — run relay (alias for `fd-relay`)
- Host/viewer relay flags: `--relay`, `--relay-session`, `--relay-token`, `--relay-token-file`
- `freedomdesk relay-token ADDRESS --stdin | --token-file PATH | --forget` — saved per-machine viewer token
- `freedomdesk agent` / `freedomdesk mcp` — agent control; saved `relay://SESSION@wss://host/path` addresses work like the GUI (saved token used automatically). See [docs/agent-interface.md](agent-interface.md).
- Windows `freedomdesk.exe` is built as **Windows GUI** subsystem (no console on double-click). Subcommands attach a console; use hidden `--console` on the GUI entry or `cargo build --features console` for a CONSOLE binary when debugging.

## Signing

Unsigned builds until SignPath Foundation — see [scripts/sign-windows.md](../scripts/sign-windows.md).
