//! COM initialization helpers.

use anyhow::Context;
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE};

/// Initializes COM on the calling thread in the multithreaded apartment (MTA).
///
/// Treats `S_FALSE` (already initialized as MTA) and `RPC_E_CHANGED_MODE`
/// (already initialized on this thread) as `Ok(())`.
pub fn init_mta() -> anyhow::Result<()> {
    let hr = wasapi::initialize_mta();
    if hr.is_ok() || hr == S_FALSE || hr == RPC_E_CHANGED_MODE {
        Ok(())
    } else {
        hr.ok()
            .context("failed to initialize COM in multithreaded apartment")
    }
}
