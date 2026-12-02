# Windows viewer signing (SignPath Foundation) — not enabled yet

Petar approved **SignPath Foundation** (free OSS signing) later. **Do not** use Azure Trusted Signing, jsign-against-Azure, or paid cloud signing.

## Build the unsigned artifact (reproducible)

```bash
scripts/build-windows-release.sh --clean
# → dist/windows/freedomdesk.exe + freedomdesk.exe.sha256
```

Needs `mingw-w64`, `perl` (vendored OpenSSL) and `rustup target add x86_64-pc-windows-gnu`.

**Reproducible:** the same commit built with the same toolchain gives a byte-identical exe,
so anyone can rebuild and compare the SHA-256 with a signed release (strip the signature
first, e.g. `osslsigncode remove-signature`). What makes it so:

| Source of difference | Fix |
|---|---|
| PE header link timestamp | `-Wl,--no-insert-timestamp` (always, in `crates/freedomdesk/build.rs`) |
| Rust panic paths with the build dir, `$HOME/.cargo`, the checkout path (also leaks the user name) | `--remap-path-prefix` in the script |
| Vendored OpenSSL compiles OPENSSLDIR/ENGINESDIR/MODULESDIR as C strings from its build dir; not remappable | the script builds in a fixed directory (`/tmp/freedomdesk-win-release`, override `FD_WIN_TARGET_DIR`) |
| Extra C flags | none on purpose: OpenSSL stores its compiler command line in the binary, so path-mapping CFLAGS would leak paths themselves |

**Size** (3 Dec 2026, rustc 1.99.1, mingw-w64 GCC 13): the workspace release profile already
has `codegen-units = 1`, `strip`, `panic = "abort"`; the script adds fat LTO
(`CARGO_PROFILE_RELEASE_LTO=fat`): 13,021,184 → **12,457,472 bytes** (−4.3 %), no behaviour
change, still reproducible (sha256 `0ec81b64…7da8` at that commit). The next real lever is
dropping vendored OpenSSL (used only for the `wss://` client) in favour of rustls — not done.

Pin the toolchain when comparing across machines: record `rustc --version` and the
mingw-w64 version (the script prints both). Plain `cargo build` without the script still
works but embeds local paths.

Note on OPENSSLDIR: for Windows targets openssl-src sets it to the invalid
`SYS$MANAGER:[OPENSSL]`, so the compiled-in path (with a `:` in a directory name)
cannot be opened and no `openssl.cnf` can be planted there.

`crates/freedomdesk/build.rs` embeds the **asInvoker + PerMonitorV2** manifest and
version info, keyed on the *target* OS so the Linux → Windows cross-build gets them
(before 3 Dec 2026 it checked the build machine's OS and cross-built exes had no
resources at all). Check: `x86_64-w64-mingw32-objdump -p freedomdesk.exe | grep -A3 "Resource Directory"`
or `strings -el freedomdesk.exe | grep FileVersion`.

## When SignPath is approved (~after 1 Dec GitHub credits reset)

1. Apply at [SignPath Foundation](https://signpath.org/) for OSS project FreedomDesk.
2. Use the GitHub Actions workflow `.github/workflows/windows-viewer.yml` (`workflow_dispatch` only; it runs `scripts/build-windows-release.sh` and uploads the exe + `.sha256`).
3. Download unsigned artifact from the workflow run; SignPath signs in their pipeline (or upload per their docs).
4. Publish signed `freedomdesk.exe` on GitHub Releases — **only after Petar OK**; no auto-push on every commit.

No secrets in git. No Azure resources.