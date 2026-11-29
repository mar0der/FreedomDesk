//! Windows: embed application manifest (asInvoker) and version info for signing-ready builds.

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    let console = std::env::var("CARGO_FEATURE_CONSOLE").is_ok();
    if target.contains("windows") && !console {
        // mingw-gnu cross-builds ignore `#![windows_subsystem]`; link as GUI.
        println!("cargo:rustc-link-arg=-mwindows");
    }
    #[cfg(target_os = "windows")]
    embed_manifest();
    println!("cargo:rustc-env=FD_VERSION={}", env!("CARGO_PKG_VERSION"));
}

#[cfg(target_os = "windows")]
fn embed_manifest() {
    use std::io::Write;
    let out = std::env::var("OUT_DIR").unwrap();
    let manifest = format!(
        r#"{out}\freedomdesk.exe.manifest"#,
        out = out
    );
    std::fs::write(
        &manifest,
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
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
"#,
    )
    .unwrap();
    let rc = format!(
        r#"{out}\freedomdesk.rc"#,
        out = out
    );
    let mut f = std::fs::File::create(&rc).unwrap();
    writeln!(f, r#"1 24 "{}""#, manifest.replace('\\', "\\\\")).unwrap();
    writeln!(
        f,
        r#"1 VERSIONINFO
FILEVERSION 0,1,0,0
PRODUCTVERSION 0,1,0,0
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
      VALUE "FileVersion", "0.1.0"
      VALUE "InternalName", "freedomdesk"
      VALUE "OriginalFilename", "freedomdesk.exe"
      VALUE "ProductName", "FreedomDesk"
      VALUE "ProductVersion", "0.1.0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END"#
    )
    .unwrap();
    embed_resource::compile(&rc, embed_resource::NONE);
    println!("cargo:rerun-if-changed=build.rs");
}