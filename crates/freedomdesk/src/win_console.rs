//! Default Windows build is GUI subsystem (no console). Subcommands attach stdio when needed.

#[cfg(windows)]
pub fn attach_if_needed(wants_console: bool) {
    if !wants_console {
        return;
    }
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
pub fn attach_if_needed(_wants_console: bool) {}