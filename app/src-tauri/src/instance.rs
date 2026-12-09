//! Commands the Windows installer runs (`--quit`, `--uninstall-cleanup`), and finding the
//! Audio Router instance that is already running.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId};
use windows::core::PCWSTR;

/// Must match `identifier` in tauri.conf.json: tauri-plugin-single-instance names its
/// message window after it (class `{identifier}-sic`, title `{identifier}-siw`).
pub const APP_IDENTIFIER: &str = "io.github.marcoilbraz.audiorouter";

/// Closes the running instance the way Quit in the tray does (Listen Together off, previous
/// Windows output back) and waits for it to exit. The installer runs it before replacing files.
pub const QUIT_ARG: &str = "--quit";
/// `--quit`, then turns VB-CABLE back on and restores the previous output if a crash left it
/// on CABLE Input. The uninstaller runs it before removing files.
pub const UNINSTALL_CLEANUP_ARG: &str = "--uninstall-cleanup";
/// Internal: a second instance started with this hands it to the running instance (through
/// tauri-plugin-single-instance), which then quits. See [`quit_running_instance`].
pub const FORWARD_QUIT_ARG: &str = "--forward-quit";

const QUIT_TIMEOUT: Duration = Duration::from_secs(20);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Process ID of the running Audio Router instance, found through the message window of
/// tauri-plugin-single-instance. Any copy counts, installed or portable.
pub fn running_instance_pid() -> Option<u32> {
    let class = wide(&format!("{APP_IDENTIFIER}-sic"));
    let title = wide(&format!("{APP_IDENTIFIER}-siw"));
    let hwnd = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR(title.as_ptr())) }.ok()?;
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0 && pid != std::process::id()).then_some(pid)
}

/// Asks the running instance to quit and waits until its process has exited. Returns `true`
/// when no instance is left running.
pub fn quit_running_instance(exe: &Path) -> bool {
    let Some(pid) = running_instance_pid() else {
        return true;
    };
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.ok();

    // The second instance passes its arguments to the running one and exits; the plugin
    // waits until the running instance has handled them (`--forward-quit` → shutdown).
    let _ = Command::new(exe).arg(FORWARD_QUIT_ARG).status();

    match process {
        Some(handle) => {
            let ms = QUIT_TIMEOUT.as_millis() as u32;
            let exited = unsafe { WaitForSingleObject(handle, ms) } == WAIT_OBJECT_0;
            unsafe {
                let _ = CloseHandle(handle);
            }
            exited
        }
        None => running_instance_pid().is_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_matches_tauri_config() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(conf["identifier"].as_str(), Some(APP_IDENTIFIER));
    }

    #[test]
    fn wide_strings_are_nul_terminated() {
        assert_eq!(wide("ab"), vec![u16::from(b'a'), u16::from(b'b'), 0]);
    }
}
