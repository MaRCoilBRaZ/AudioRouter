//! High-level Audio Router orchestration service sitting between `ar-engine` and UI/CLI callers.

mod battery;
mod config;
mod logger;
mod logic;
pub mod profiles;
mod service;
mod types;
mod win;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::Context;
use ar_engine::engine::EngineSnapshot;

use crate::service::{ServiceCmd, ServiceEvent, spawn_service};

pub use ar_engine::engine::SoundSettings;
pub use config::{DeviceSound, RouterConfig, SavedDevice, SoundProfile};
pub use types::{
    AvailableDevice, CableStatus, DeviceKind, DeviceSoundView, DeviceStatus, DeviceView,
    MasterView, Notice, NoticeAction, NoticeKind, Phase, ProfileView, RouterOptions, RouterState,
};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

struct RouterInner {
    tx: mpsc::Sender<ServiceEvent>,
    shared_state: Arc<Mutex<RouterState>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    shut_down: AtomicBool,
}

impl RouterInner {
    fn send_blocking<T>(
        &self,
        build: impl FnOnce(mpsc::SyncSender<anyhow::Result<T>>) -> ServiceCmd,
    ) -> anyhow::Result<T> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(ServiceEvent::Cmd(build(reply_tx)))
            .map_err(|_| anyhow::anyhow!("router service is not running"))?;
        reply_rx
            .recv_timeout(COMMAND_TIMEOUT)
            .map_err(|_| anyhow::anyhow!("router command timed out after 15 s"))?
    }

    fn shutdown_internal(&self) -> anyhow::Result<()> {
        if self.shut_down.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let mut res = Ok(());
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(ServiceEvent::Cmd(ServiceCmd::Shutdown(reply_tx)))
            .is_ok()
        {
            res = match reply_rx.recv_timeout(COMMAND_TIMEOUT) {
                Ok(r) => r,
                Err(_) => Err(anyhow::anyhow!("router shutdown timed out after 15 s")),
            };
        }
        if let Ok(mut guard) = self.thread.lock()
            && let Some(handle) = guard.take()
            && handle.thread().id() != std::thread::current().id()
        {
            let _ = handle.join();
        }
        res
    }
}

impl Drop for RouterInner {
    fn drop(&mut self) {
        let _ = self.shutdown_internal();
    }
}

/// Thread-safe handle to the running Audio Router service.
///
/// The `on_change` callback passed to [`Router::start`] runs on the internal service thread
/// whenever [`RouterState`] changes (`PartialEq`). It **must not** call blocking [`Router`]
/// methods synchronously, as doing so would deadlock waiting on the service thread.
#[derive(Clone)]
pub struct Router {
    inner: Arc<RouterInner>,
}

const _: () = {
    fn assert_send_sync<T: Send + Sync>() {}
    fn check() {
        assert_send_sync::<Router>();
    }
    let _ = check;
};

impl Router {
    /// Starts the router service thread, loads configuration, recovers from any prior crash,
    /// and begins in [`Phase::Off`].
    ///
    /// Note: `on_change` executes on the service thread and must not invoke blocking `Router`
    /// methods.
    pub fn start(
        opts: RouterOptions,
        on_change: Box<dyn Fn(&RouterState) + Send + Sync>,
    ) -> anyhow::Result<Router> {
        let (tx, shared_state, handle) = spawn_service(opts, on_change)?;
        Ok(Self {
            inner: Arc::new(RouterInner {
                tx,
                shared_state,
                thread: Mutex::new(Some(handle)),
                shut_down: AtomicBool::new(false),
            }),
        })
    }

    /// Returns the latest router state snapshot.
    pub fn state(&self) -> RouterState {
        self.inner
            .shared_state
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|poison| poison.into_inner().clone())
    }

    /// Enables or disables Listen Together routing (blocks until transition completes).
    pub fn set_enabled(&self, on: bool) -> anyhow::Result<()> {
        self.inner
            .send_blocking(|tx| ServiceCmd::SetEnabled(on, tx))
            .with_context(|| if on { "set_enabled(true)" } else { "set_enabled(false)" })
    }

    /// Adds an active available render endpoint to saved devices (blocks until applied).
    pub fn add_device(&self, device_id: &str) -> anyhow::Result<()> {
        let id = device_id.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::AddDevice(id, tx))
    }

    /// Removes a saved device from configuration and stops its engine output if active (blocks).
    pub fn remove_device(&self, device_id: &str) -> anyhow::Result<()> {
        let id = device_id.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::RemoveDevice(id, tx))
    }

    /// Toggles whether a saved device participates in routing when Listen Together is on (blocks).
    pub fn set_device_included(&self, device_id: &str, included: bool) -> anyhow::Result<()> {
        let id = device_id.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::SetDeviceIncluded(id, included, tx))
    }

    /// Queues a per-device volume update (`0..=100`, clamped) and returns immediately.
    pub fn set_device_volume(&self, device_id: &str, pct: f32) {
        let _ = self.inner.tx.send(ServiceEvent::Cmd(
            ServiceCmd::SetDeviceVolume(device_id.to_string(), pct),
        ));
    }

    /// Queues a per-device mute update and returns immediately.
    pub fn set_device_muted(&self, device_id: &str, muted: bool) {
        let _ = self.inner.tx.send(ServiceEvent::Cmd(
            ServiceCmd::SetDeviceMuted(device_id.to_string(), muted),
        ));
    }

    /// Queues a per-device latency offset update (`0..=1000` ms, clamped) and returns immediately.
    pub fn set_device_offset(&self, device_id: &str, offset_ms: f64) {
        let _ = self.inner.tx.send(ServiceEvent::Cmd(
            ServiceCmd::SetDeviceOffset(device_id.to_string(), offset_ms),
        ));
    }

    /// Queues a per-device sound settings update (EQ, preamp, balance) and returns immediately.
    pub fn set_device_sound(&self, device_id: &str, settings: SoundSettings) {
        let _ = self.inner.tx.send(ServiceEvent::Cmd(
            ServiceCmd::SetDeviceSound(device_id.to_string(), settings),
        ));
    }

    /// Links `device_id` to `profile_id`, discarding any custom override (blocks).
    pub fn apply_sound_profile(&self, device_id: &str, profile_id: &str) -> anyhow::Result<()> {
        let dev = device_id.to_string();
        let prof = profile_id.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::ApplySoundProfile(dev, prof, tx))
    }

    /// Reverts custom sound changes on `device_id` back to its linked profile (blocks).
    pub fn revert_device_sound(&self, device_id: &str) -> anyhow::Result<()> {
        let dev = device_id.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::RevertDeviceSound(dev, tx))
    }

    /// Resets `device_id`'s sound settings to the built-in Flat preset (blocks).
    pub fn reset_device_sound(&self, device_id: &str) -> anyhow::Result<()> {
        let dev = device_id.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::ResetDeviceSound(dev, tx))
    }

    /// Overwrites the linked user profile with `device_id`'s custom sound settings (blocks).
    pub fn save_device_sound_to_profile(&self, device_id: &str) -> anyhow::Result<()> {
        let dev = device_id.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::SaveDeviceSoundToProfile(dev, tx))
    }

    /// Saves `device_id`'s effective sound settings as a new profile and returns its ID (blocks).
    pub fn save_device_sound_as_profile(
        &self,
        device_id: &str,
        name: &str,
    ) -> anyhow::Result<String> {
        let dev = device_id.to_string();
        let name = name.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::SaveDeviceSoundAsProfile(dev, name, tx))
    }

    /// Renames a user sound profile (blocks).
    pub fn rename_sound_profile(&self, profile_id: &str, name: &str) -> anyhow::Result<()> {
        let prof = profile_id.to_string();
        let name = name.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::RenameSoundProfile(prof, name, tx))
    }

    /// Duplicates a preset or user profile and returns the new profile ID (blocks).
    pub fn duplicate_sound_profile(&self, profile_id: &str) -> anyhow::Result<String> {
        let prof = profile_id.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::DuplicateSoundProfile(prof, tx))
    }

    /// Deletes a user sound profile, converting linked devices to custom settings (blocks).
    pub fn delete_sound_profile(&self, profile_id: &str) -> anyhow::Result<()> {
        let prof = profile_id.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::DeleteSoundProfile(prof, tx))
    }

    /// Queues a master volume update on Windows CABLE Input (`0..=100`, clamped) and returns immediately.
    pub fn set_master_volume(&self, pct: f32) {
        let _ = self
            .inner
            .tx
            .send(ServiceEvent::Cmd(ServiceCmd::SetMasterVolume(pct)));
    }

    /// Queues a master mute update on Windows CABLE Input and returns immediately.
    pub fn set_master_muted(&self, muted: bool) {
        let _ = self
            .inner
            .tx
            .send(ServiceEvent::Cmd(ServiceCmd::SetMasterMuted(muted)));
    }

    /// Queues the "keep my communications microphone" setting and returns immediately.
    pub fn set_guard_comms_mic(&self, on: bool) {
        let _ = self
            .inner
            .tx
            .send(ServiceEvent::Cmd(ServiceCmd::SetGuardCommsMic(on)));
    }

    /// Queues the "hide VB-CABLE while off" setting and returns immediately. Turning it on while
    /// off disables the VB-CABLE endpoints at once; turning it off enables them again.
    pub fn set_hide_cable_when_off(&self, on: bool) {
        let _ = self
            .inner
            .tx
            .send(ServiceEvent::Cmd(ServiceCmd::SetHideCableWhenOff(on)));
    }

    /// Plays a 2-second `-24 dBFS` beep on `device_id` (via engine when Playing, else standalone).
    pub fn test_device(&self, device_id: &str) -> anyhow::Result<()> {
        let id = device_id.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::TestDevice(id, tx))
    }

    /// Enables or disables the global `-20 dBFS` click metronome across all outputs (only when On).
    pub fn set_metronome(&self, on: bool) -> anyhow::Result<()> {
        self.inner
            .send_blocking(|tx| ServiceCmd::SetMetronome(on, tx))
    }

    /// Dismisses a notice by ID.
    pub fn dismiss_notice(&self, notice_id: u64) {
        let _ = self
            .inner
            .tx
            .send(ServiceEvent::Cmd(ServiceCmd::DismissNotice(notice_id)));
    }

    /// Sets Windows default render output (all 3 roles) to `device_id` when router is Off.
    pub fn set_windows_default(&self, device_id: &str) -> anyhow::Result<()> {
        let id = device_id.to_string();
        self.inner
            .send_blocking(|tx| ServiceCmd::SetWindowsDefault(id, tx))
    }

    /// Returns a live [`EngineSnapshot`] when the engine is running, for diagnostic telemetry.
    pub fn engine_snapshot(&self) -> Option<EngineSnapshot> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.inner
            .tx
            .send(ServiceEvent::Cmd(ServiceCmd::EngineSnapshot(reply_tx)))
            .ok()?;
        reply_rx.recv_timeout(Duration::from_secs(2)).ok().flatten()
    }

    /// Disables routing (restoring Windows defaults if enabled) and stops the service thread.
    pub fn shutdown(&self) -> anyhow::Result<()> {
        self.inner.shutdown_internal()
    }
}

/// Puts Windows audio back the way it was before Audio Router, for the uninstaller.
///
/// Restores the previous default output if a crash left `default-backup.json` behind, then
/// turns every VB-CABLE endpoint back on (Audio Router hides them while Listen Together is off
/// and after Quit). Saved settings are not touched. Call it only when no other Audio Router
/// instance is running.
pub fn release_for_uninstall(config_dir: std::path::PathBuf) -> anyhow::Result<()> {
    let opts = RouterOptions {
        config_dir,
        silent: true,
        prepare_uninstall: true,
        ..Default::default()
    };
    let router = Router::start(opts, Box::new(|_| {})).context("start router service")?;
    router.shutdown()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn router_state_serializes_in_exact_camel_case() {
        let sample = RouterState {
            phase: Phase::Off,
            cable: CableStatus::Ready,
            streaming: 1,
            included: 2,
            master: MasterView {
                volume_pct: 75.0,
                db: Some(-6.0),
                muted: false,
                available: true,
            },
            metronome: false,
            devices: vec![DeviceView {
                id: "dev-1".to_string(),
                name: "Headphones".to_string(),
                kind: DeviceKind::Bluetooth,
                connected: true,
                included: true,
                volume_pct: 90.0,
                muted: false,
                offset_ms: 120.5,
                status: DeviceStatus::Playing,
                error: None,
                sample_rate: Some(48_000),
                testing: false,
                battery_pct: Some(70),
                sound: DeviceSoundView {
                    profile_id: Some("preset:flat".to_string()),
                    settings: SoundSettings::default(),
                    modified: false,
                },
            }],
            available: vec![AvailableDevice {
                id: "dev-2".to_string(),
                name: "Monitor".to_string(),
                kind: DeviceKind::Display,
            }],
            notices: vec![Notice {
                id: 1,
                kind: NoticeKind::DefaultRestored,
                message: "Restored".to_string(),
                at_unix_ms: 1_700_000_000_000,
                device_id: Some("dev-1".to_string()),
                action: Some(NoticeAction {
                    label: "Use Speakers".to_string(),
                    device_id: "dev-3".to_string(),
                }),
            }],
            guard_comms_mic: true,
            hide_cable_when_off: true,
            profiles: vec![ProfileView {
                id: "preset:flat".to_string(),
                name: "Flat".to_string(),
                builtin: true,
                settings: SoundSettings::default(),
                device_ids: vec!["dev-1".to_string()],
            }],
        };

        let json = serde_json::to_string(&sample).unwrap();
        assert!(json.contains("\"phase\":\"off\""), "json={json}");
        assert!(json.contains("\"cable\":\"ready\""), "json={json}");
        assert!(json.contains("\"kind\":\"bluetooth\""), "json={json}");
        assert!(json.contains("\"status\":\"playing\""), "json={json}");
        assert!(json.contains("\"kind\":\"defaultRestored\""), "json={json}");
        assert!(json.contains("\"volumePct\":90.0"), "json={json}");
        assert!(json.contains("\"offsetMs\":120.5"), "json={json}");
        assert!(json.contains("\"atUnixMs\":1700000000000"), "json={json}");
        assert!(json.contains("\"sampleRate\":48000"), "json={json}");
        assert!(json.contains("\"deviceId\":\"dev-1\""), "json={json}");
        assert!(json.contains("\"deviceId\":\"dev-3\""), "json={json}");
        assert!(json.contains("\"kind\":\"display\""), "json={json}");
        assert!(json.contains("\"guardCommsMic\":true"), "json={json}");
        assert!(json.contains("\"profileId\":\"preset:flat\""), "json={json}");
        assert!(json.contains("\"bandsDb\":"), "json={json}");
        assert!(json.contains("\"preampDb\":0.0"), "json={json}");
        assert!(json.contains("\"preampAuto\":true"), "json={json}");
        assert!(json.contains("\"balance\":0.0"), "json={json}");
        assert!(json.contains("\"modified\":false"), "json={json}");
        assert!(json.contains("\"profiles\":["), "json={json}");
        assert!(json.contains("\"builtin\":true"), "json={json}");
        assert!(json.contains("\"deviceIds\":[\"dev-1\"]"), "json={json}");
    }
}
