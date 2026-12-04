//! Real-time thread priority helpers (MMCSS).

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};
use windows_core::w;

/// RAII guard that reverts MMCSS thread characteristics when dropped on the owning thread.
pub struct MmcssGuard {
    handle: HANDLE,
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        // SAFETY: `self.handle` was returned by `AvSetMmThreadCharacteristicsW` on this thread.
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(self.handle);
        }
    }
}

/// Registers the current thread with the `"Pro Audio"` MMCSS task on a best-effort basis.
pub fn boost_current_thread() -> Option<MmcssGuard> {
    let mut task_index = 0u32;
    // SAFETY: Passing a static null-terminated wide string and a valid mutable `task_index`.
    let handle = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) }.ok()?;
    if handle.is_invalid() {
        None
    } else {
        Some(MmcssGuard { handle })
    }
}
