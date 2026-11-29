# Windows viewer signing (SignPath Foundation) — not enabled yet

Petar approved **SignPath Foundation** (free OSS signing) later. **Do not** use Azure Trusted Signing, jsign-against-Azure, or paid cloud signing.

## Build unsigned artifact (local or CI)

```bash
cargo build --release --target x86_64-pc-windows-gnu -p freedomdesk
# → target/x86_64-pc-windows-gnu/release/freedomdesk.exe
```

Cross-compile on Linux needs `mingw-w64` and `rustup target add x86_64-pc-windows-gnu`.

`crates/freedomdesk/build.rs` embeds **asInvoker** manifest and version info (signing-ready).

## When SignPath is approved (~after 1 Dec GitHub credits reset)

1. Apply at [SignPath Foundation](https://signpath.org/) for OSS project FreedomDesk.
2. Use the GitHub Actions workflow `.github/workflows/windows-viewer.yml` (`workflow_dispatch` only).
3. Download unsigned artifact from the workflow run; SignPath signs in their pipeline (or upload per their docs).
4. Publish signed `freedomdesk.exe` on GitHub Releases — **only after Petar OK**; no auto-push on every commit.

No secrets in git. No Azure resources.