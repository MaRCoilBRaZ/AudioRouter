use std::path::PathBuf;

use ar_engine::engine::SoundSettings;

/// Configuration options passed to [`crate::Router::start`].
#[derive(Debug, Clone)]
pub struct RouterOptions {
    pub config_dir: PathBuf,
    pub cable_render_query: String,
    pub cable_capture_query: String,
    pub manage_default_device: bool,
    pub silent: bool,
    /// Uninstall mode: after crash recovery the service turns every VB-CABLE endpoint back
    /// on instead of hiding them, and never hides them again. See
    /// [`crate::release_for_uninstall`].
    pub prepare_uninstall: bool,
}

impl Default for RouterOptions {
    fn default() -> Self {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        Self {
            config_dir: base.join("AudioRouter"),
            cable_render_query: "CABLE Input".to_string(),
            cable_capture_query: "CABLE Output".to_string(),
            manage_default_device: true,
            silent: false,
            prepare_uninstall: false,
        }
    }
}

/// Overall lifecycle phase of the router.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Off,
    Starting,
    On,
    Stopping,
}

/// Availability status of the VB-CABLE virtual audio device pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CableStatus {
    Ready,
    Missing,
}

/// Master volume view mirrored from the CABLE Input Windows endpoint.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MasterView {
    pub volume_pct: f32,
    pub db: Option<f32>,
    pub muted: bool,
    pub available: bool,
}

/// Hardware/driver classification of a render endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
    Wired,
    Bluetooth,
    Usb,
    Display,
    Virtual,
    Other,
}

/// Runtime status of a saved output device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceStatus {
    Idle,
    Starting,
    Playing,
    Disconnected,
    Error,
}

/// Observable sound state of a saved output device.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSoundView {
    pub profile_id: Option<String>,
    pub settings: SoundSettings,
    pub modified: bool,
}

/// View model of a built-in preset or user-defined sound profile.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub settings: SoundSettings,
    pub device_ids: Vec<String>,
}

/// View model of a saved output device.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub connected: bool,
    pub included: bool,
    pub volume_pct: f32,
    pub muted: bool,
    pub offset_ms: f64,
    pub status: DeviceStatus,
    pub error: Option<String>,
    pub sample_rate: Option<u32>,
    pub testing: bool,
    /// Battery level reported by Windows for the physical device (Bluetooth), if any.
    pub battery_pct: Option<u8>,
    pub sound: DeviceSoundView,
}

/// Active non-saved, non-CABLE render endpoint available to add.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableDevice {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
}

/// Classification of user-facing router notices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NoticeKind {
    DefaultRestored,
    Recovered,
    CableMissing,
    DefaultOnCable,
    Error,
    Info,
}

/// Optional call-to-action attached to a [`Notice`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeAction {
    pub label: String,
    pub device_id: String,
}

/// User-facing status/warning notification (most recent at the end, max 5 retained).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub id: u64,
    pub kind: NoticeKind,
    pub message: String,
    pub at_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    pub action: Option<NoticeAction>,
}

/// Complete observable state snapshot exposed to the UI and CLI.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouterState {
    pub phase: Phase,
    pub cable: CableStatus,
    pub streaming: u32,
    pub included: u32,
    pub master: MasterView,
    pub metronome: bool,
    pub devices: Vec<DeviceView>,
    pub available: Vec<AvailableDevice>,
    pub notices: Vec<Notice>,
    /// Whether the communications microphone is switched back when a Bluetooth device takes it.
    pub guard_comms_mic: bool,
    /// Whether the VB-CABLE endpoints are disabled while Listen Together is off.
    pub hide_cable_when_off: bool,
    pub profiles: Vec<ProfileView>,
}
