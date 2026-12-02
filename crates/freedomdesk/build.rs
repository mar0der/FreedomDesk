//! Windows: embed application manifest (asInvoker, PerMonitorV2) and version
//! info, for signing-ready builds.
//!
//! Build scripts run on the *build* machine, so this keys on the target
//! (`CARGO_CFG_TARGET_OS`), not `cfg!(windows)`: a Linux → Windows (mingw)
//! cross-build must embed the resources too (via x86_64-w64-mingw32-windres).

use std::io::Write;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let console = std::env::var("CARGO_FEATURE_CONSOLE").is_ok();
    if windows && !console {
        // mingw-gnu cross-builds ignore `#![windows_subsystem]`; link as GUI.
        println!("cargo:rustc-link-arg-bins=-mwindows");
    }
    if windows && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        // Reproducible PE: no link-time timestamp in the header.
        println!("cargo:rustc-link-arg-bins=-Wl,--no-insert-timestamp");
    }
    if windows && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        static_libstdcxx();
    }
    if windows {
        embed_resources();
    }
    println!("cargo:rustc-env=FD_VERSION={}", env!("CARGO_PKG_VERSION"));
}

/// openh264 is C++ and its build links `-lstdc++`, which mingw resolves to
/// the DLL import library: the exe then needs libstdc++-6.dll, which stock
/// Windows does not have. Put a private copy of the *static* libstdc++.a first
/// on the linker search path so the portable exe has no such dependency.
fn static_libstdcxx() {
    let target = std::env::var("TARGET").unwrap_or_default();
    let arch = target.split('-').next().unwrap_or("x86_64");
    let cxx = std::env::var(format!("CXX_{}", target.replace('-', "_")))
        .or_else(|_| std::env::var("CXX"))
        .unwrap_or_else(|_| format!("{arch}-w64-mingw32-g++"));
    let out = std::process::Command::new(&cxx).arg("-print-file-name=libstdc++.a").output();
    let Ok(out) = out else {
        println!("cargo:warning=could not run {cxx}; the exe may need libstdc++-6.dll");
        return;
    };
    let lib = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !Path::new(&lib).is_absolute() || !Path::new(&lib).exists() {
        println!("cargo:warning=static libstdc++.a not found via {cxx}; the exe may need libstdc++-6.dll");
        return;
    }
    let dir = Path::new(&std::env::var("OUT_DIR").unwrap()).join("static-cxx");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(&lib, dir.join("libstdc++.a")).unwrap();
    println!("cargo:rustc-link-search=native={}", dir.display());
}

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="0.0.0.0" processorArchitecture="*" name="FreedomDesk.Viewer" type="win32"/>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{e351145b-2c41-11d1-9233-00c04fc2c502}"/>
      <supportedOS Id="{f351145b-2c41-11d1-9233-00c04fc2c502}"/>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#;

fn embed_resources() {
    let out = std::env::var("OUT_DIR").unwrap();
    let out = Path::new(&out);
    let manifest = out.join("freedomdesk.exe.manifest");
    std::fs::write(&manifest, MANIFEST).unwrap();

    let ver = env!("CARGO_PKG_VERSION");
    let nums: Vec<u16> = ver.split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect();
    let (a, b, c) = (nums.first().copied().unwrap_or(0), nums.get(1).copied().unwrap_or(0), nums.get(2).copied().unwrap_or(0));

    // windres wants forward slashes (or escaped backslashes) in paths.
    let manifest_path = manifest.to_string_lossy().replace('\\', "/");
    let rc = out.join("freedomdesk.rc");
    let mut f = std::fs::File::create(&rc).unwrap();
    write!(
        f,
        r#"1 24 "{manifest_path}"
1 VERSIONINFO
FILEVERSION {a},{b},{c},0
PRODUCTVERSION {a},{b},{c},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "FreedomDesk"
      VALUE "FileDescription", "FreedomDesk Viewer"
      VALUE "FileVersion", "{ver}"
      VALUE "InternalName", "freedomdesk"
      VALUE "LegalCopyright", "AGPL-3.0-only"
      VALUE "OriginalFilename", "freedomdesk.exe"
      VALUE "ProductName", "FreedomDesk"
      VALUE "ProductVersion", "{ver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
    .unwrap();
    drop(f);
    // Cross-builds use x86_64-w64-mingw32-windres (mingw-w64 package).
    embed_resource::compile(&rc, embed_resource::NONE);
}
