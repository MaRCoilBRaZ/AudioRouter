use std::collections::{HashMap, HashSet};

use ar_engine::devices::Role;
use ar_engine::engine::{OutputId, OutputState, SoundSettings, check_feedback_guard};

use crate::config::{BackupEntry, SavedDevice, SoundProfile};
use crate::profiles::device_sound_view_from_profiles;
use crate::types::{AvailableDevice, DeviceKind, DeviceStatus, DeviceView, NoticeAction, Phase};

/// Windows `EndpointFormFactor::DigitalAudioDisplayDevice` numeric value (`9`).
pub const FORM_FACTOR_DIGITAL_AUDIO_DISPLAY_DEVICE: u32 = 9;

/// Continuous `Running` duration required to reset output failure backoff (10 seconds).
pub const RUNNING_BACKOFF_RESET_MS: u64 = 10_000;

/// Anti-fight sliding window length (30 seconds) and max allowed restores inside it.
pub const ANTI_FIGHT_WINDOW_MS: u64 = 30_000;
pub const ANTI_FIGHT_MAX_RESTORES: usize = 5;

/// Derives [`DeviceKind`] from PnP enumerator name and `PKEY_AudioEndpoint_FormFactor`.
///
/// Precedence ensures virtual software drivers (e.g. NVIDIA Broadcast with `ROOT` + form factor 9)
/// classify as `Virtual`, while HDMI/DP monitors on GPU HDAUDIO classify as `Display` rather than `Wired`.
pub fn derive_device_kind(enumerator: Option<&str>, form_factor: Option<u32>) -> DeviceKind {
    let enum_upper = enumerator
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_uppercase);

    match enum_upper.as_deref() {
        Some("BTHENUM" | "BTHHFENUM") => return DeviceKind::Bluetooth,
        Some("ROOT" | "SWD") => return DeviceKind::Virtual,
        _ => {}
    }

    if form_factor == Some(FORM_FACTOR_DIGITAL_AUDIO_DISPLAY_DEVICE) {
        return DeviceKind::Display;
    }

    match enum_upper.as_deref() {
        Some("USB") => DeviceKind::Usb,
        Some("HDAUDIO") => DeviceKind::Wired,
        _ => DeviceKind::Other,
    }
}

/// Returns `true` if the render endpoint belongs to VB-CABLE (including `CABLE In 16ch`).
pub fn is_cable_render_device(
    dev_id: &str,
    dev_name: &str,
    cable_render_id: Option<&str>,
    cable_render_name: Option<&str>,
    cable_capture_name: Option<&str>,
) -> bool {
    if cable_render_id == Some(dev_id) {
        return true;
    }
    if let Some(src_name) = cable_capture_name
        && check_feedback_guard(src_name, dev_name).is_err()
    {
        return true;
    }
    if let Some(ren_name) = cable_render_name
        && check_feedback_guard(ren_name, dev_name).is_err()
    {
        return true;
    }
    dev_name.to_ascii_lowercase().contains("vb-audio virtual cable")
}

/// Returns `true` if the capture endpoint belongs to VB-CABLE (`CABLE Output`).
pub fn is_cable_capture_device(
    dev_id: &str,
    dev_name: &str,
    cable_capture_id: Option<&str>,
) -> bool {
    cable_capture_id == Some(dev_id)
        || dev_name.to_ascii_lowercase().contains("vb-audio virtual cable")
}

/// Exponential-like retry delay in milliseconds after `failures` consecutive failures:
/// `1s, 2s, 5s, 10s, 10s, ...`.
pub fn backoff_ms(failures: u32) -> u64 {
    match failures {
        0 => 0,
        1 => 1_000,
        2 => 2_000,
        3 => 5_000,
        _ => 10_000,
    }
}

/// Per-device failure and retry state tracked across reconcile passes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RetryState {
    pub failures: u32,
    pub retry_at_ms: u64,
    pub running_since_ms: Option<u64>,
    pub last_error: Option<String>,
}

impl RetryState {
    /// Records a failure at `now_ms`, advancing the backoff schedule (`1/2/5/10 s`).
    pub fn record_failure(&mut self, now_ms: u64, error: String) {
        self.failures = self.failures.saturating_add(1);
        self.retry_at_ms = now_ms.saturating_add(backoff_ms(self.failures));
        self.running_since_ms = None;
        self.last_error = Some(error);
    }
}

/// Saved + connected device desired inside the engine.
#[derive(Debug, Clone, PartialEq)]
pub struct DesiredOutput {
    pub device_id: String,
    pub name: String,
    pub volume_pct: f32,
    pub muted: bool,
    pub offset_ms: f64,
    pub sound: SoundSettings,
}

/// Snapshot view of an output currently registered in `Engine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveEngineOutput {
    pub output_id: OutputId,
    pub device_id: String,
    pub state: OutputState,
    pub error: Option<String>,
}

/// Inputs to the pure [`reconcile`] planner.
pub struct ReconcileInput<'a> {
    pub now_ms: u64,
    pub max_outputs: usize,
    pub desired: &'a [DesiredOutput],
    pub active_outputs: &'a [ActiveEngineOutput],
    pub retry_states: &'a HashMap<String, RetryState>,
}

/// Imperative engine actions emitted by [`reconcile`].
#[derive(Debug, Clone, PartialEq)]
pub enum ReconcileAction {
    Remove {
        output_id: OutputId,
        device_id: String,
    },
    RemoveFailed {
        output_id: OutputId,
        device_id: String,
        error: Option<String>,
    },
    Add(DesiredOutput),
}

/// Pure reconciliation result: engine actions plus retry-state bookkeeping updates.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReconcilePlan {
    pub actions: Vec<ReconcileAction>,
    pub mark_running: Vec<String>,
    pub reset_backoff: Vec<String>,
    pub clear_retry: Vec<String>,
}

/// Pure reconciliation planner: matches desired outputs against live engine outputs.
pub fn reconcile(input: &ReconcileInput<'_>) -> ReconcilePlan {
    let mut plan = ReconcilePlan::default();
    let desired_ids: HashSet<&str> = input.desired.iter().map(|d| d.device_id.as_str()).collect();
    let mut kept_device_ids: HashSet<&str> = HashSet::new();

    for out in input.active_outputs {
        if out.state == OutputState::Failed {
            plan.actions.push(ReconcileAction::RemoveFailed {
                output_id: out.output_id,
                device_id: out.device_id.clone(),
                error: out.error.clone(),
            });
            continue;
        }
        if !desired_ids.contains(out.device_id.as_str()) {
            plan.actions.push(ReconcileAction::Remove {
                output_id: out.output_id,
                device_id: out.device_id.clone(),
            });
            continue;
        }

        kept_device_ids.insert(out.device_id.as_str());

        if out.state == OutputState::Running
            && let Some(retry) = input.retry_states.get(&out.device_id)
            && retry.failures > 0
        {
            match retry.running_since_ms {
                None => plan.mark_running.push(out.device_id.clone()),
                Some(since)
                    if input.now_ms.saturating_sub(since) >= RUNNING_BACKOFF_RESET_MS =>
                {
                    plan.reset_backoff.push(out.device_id.clone());
                }
                Some(_) => {}
            }
        }
    }

    for dev_id in input.retry_states.keys() {
        if !desired_ids.contains(dev_id.as_str()) {
            plan.clear_retry.push(dev_id.clone());
        }
    }

    let mut active_count = kept_device_ids.len();
    for d in input.desired {
        if kept_device_ids.contains(d.device_id.as_str()) {
            continue;
        }
        if active_count >= input.max_outputs {
            break;
        }
        if let Some(retry) = input.retry_states.get(&d.device_id)
            && input.now_ms < retry.retry_at_ms
        {
            continue;
        }
        kept_device_ids.insert(d.device_id.as_str());
        active_count += 1;
        plan.actions.push(ReconcileAction::Add(d.clone()));
    }

    plan
}

/// Picks what should be stored in `default-backup.json` for one role when turning on.
///
/// If the current Windows default is already CABLE Input, substitutes the first saved device
/// that is both included and connected; if none exists, returns `None` (omit entry).
pub fn select_backup_target(
    current_default: Option<(&str, &str)>,
    cable_render_id: &str,
    saved: &[SavedDevice],
    active_ids: &HashSet<String>,
) -> Option<(String, String)> {
    let (cur_id, cur_name) = current_default?;
    if cur_id != cable_render_id {
        return Some((cur_id.to_string(), cur_name.to_string()));
    }

    saved
        .iter()
        .find(|d| d.included && active_ids.contains(&d.id) && d.id != cable_render_id)
        .map(|d| (d.id.clone(), d.name.clone()))
}

/// Builds all role backup entries when turning Listen Together on.
pub fn build_backup_entries(
    current_defaults: &[(Role, Option<(String, String)>)],
    cable_render_id: &str,
    saved: &[SavedDevice],
    active_ids: &HashSet<String>,
) -> Vec<BackupEntry> {
    let mut entries = Vec::new();
    for (role, cur) in current_defaults {
        let cur_ref = cur.as_ref().map(|(id, name)| (id.as_str(), name.as_str()));
        if let Some((id, name)) =
            select_backup_target(cur_ref, cable_render_id, saved, active_ids)
        {
            entries.push(BackupEntry {
                role: *role,
                id,
                name,
            });
        }
    }
    entries
}

/// Chosen restore target for one backup entry during turn-off or crash recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreTarget {
    pub id: String,
    pub name: String,
    pub is_fallback: bool,
}

/// Selects the Windows default restore target for one backed-up entry.
///
/// Uses the backed-up device if it is currently active (and not CABLE Input), otherwise falls back
/// to the first saved connected device (ignoring `included`).
pub fn select_restore_target(
    entry: &BackupEntry,
    active_ids: &HashSet<String>,
    saved_connected: &[(String, String)],
    cable_render_id: Option<&str>,
) -> Option<RestoreTarget> {
    if active_ids.contains(&entry.id) && cable_render_id != Some(entry.id.as_str()) {
        return Some(RestoreTarget {
            id: entry.id.clone(),
            name: entry.name.clone(),
            is_fallback: false,
        });
    }

    saved_connected
        .iter()
        .find(|(id, _)| cable_render_id != Some(id.as_str()))
        .map(|(id, name)| RestoreTarget {
            id: id.clone(),
            name: name.clone(),
            is_fallback: true,
        })
}

/// Outcome of recording a stolen-default event in [`AntiFightTracker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AntiFightDecision {
    Restore,
    TripAndStop,
    AlreadyTripped,
}

/// Tracks stolen Windows default switches within a 30-second sliding window.
#[derive(Debug, Clone, Default)]
pub struct AntiFightTracker {
    recent_ms: Vec<u64>,
    tripped: bool,
}

impl AntiFightTracker {
    pub fn reset(&mut self) {
        self.recent_ms.clear();
        self.tripped = false;
    }

    pub fn is_tripped(&self) -> bool {
        self.tripped
    }

    /// Records a stolen-default event at `now_ms`.
    /// Up to 5 restores inside 30 s are allowed; more than 5 (> 5) trips the breaker.
    pub fn record_stolen(&mut self, now_ms: u64) -> AntiFightDecision {
        if self.tripped {
            return AntiFightDecision::AlreadyTripped;
        }
        self.recent_ms
            .retain(|&t| now_ms.saturating_sub(t) <= ANTI_FIGHT_WINDOW_MS);
        self.recent_ms.push(now_ms);
        if self.recent_ms.len() > ANTI_FIGHT_MAX_RESTORES {
            self.tripped = true;
            AntiFightDecision::TripAndStop
        } else {
            AntiFightDecision::Restore
        }
    }
}

/// Active device metadata needed to build [`DeviceView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveDeviceMeta {
    pub name: String,
    pub kind: DeviceKind,
    pub sample_rate: Option<u32>,
}

/// Builds `DeviceView` list plus `streaming` and `included` counters from pure snapshots.
pub fn compute_device_views_and_counters(
    phase: Phase,
    saved: &[SavedDevice],
    profiles: &[SoundProfile],
    active: &HashMap<String, ActiveDeviceMeta>,
    cached_kinds: &HashMap<String, DeviceKind>,
    engine_outputs: &HashMap<String, &ActiveEngineOutput>,
    retry_states: &HashMap<String, RetryState>,
    testing_ids: &HashSet<String>,
    now_ms: u64,
) -> (Vec<DeviceView>, u32, u32) {
    let mut views = Vec::with_capacity(saved.len());
    let mut streaming = 0u32;
    let mut included = 0u32;

    for dev in saved {
        if dev.included {
            included += 1;
        }
        let meta = active.get(&dev.id);
        let connected = meta.is_some();
        let kind = meta
            .map(|m| m.kind)
            .or_else(|| cached_kinds.get(&dev.id).copied())
            .unwrap_or(DeviceKind::Other);
        let sample_rate = meta.and_then(|m| m.sample_rate);
        let testing = testing_ids.contains(&dev.id);

        let (status, error) = if !connected {
            (DeviceStatus::Disconnected, None)
        } else if !dev.included || matches!(phase, Phase::Off | Phase::Stopping) {
            (DeviceStatus::Idle, None)
        } else if let Some(out) = engine_outputs.get(&dev.id) {
            match out.state {
                OutputState::Running => {
                    streaming += 1;
                    (DeviceStatus::Playing, None)
                }
                OutputState::Starting => (DeviceStatus::Starting, None),
                OutputState::Failed => (DeviceStatus::Error, out.error.clone()),
            }
        } else if let Some(retry) = retry_states.get(&dev.id)
            && retry.failures > 0
            && now_ms < retry.retry_at_ms
        {
            (DeviceStatus::Error, retry.last_error.clone())
        } else {
            (DeviceStatus::Starting, None)
        };

        views.push(DeviceView {
            id: dev.id.clone(),
            name: dev.name.clone(),
            kind,
            connected,
            included: dev.included,
            volume_pct: dev.volume_pct,
            muted: dev.muted,
            offset_ms: dev.offset_ms,
            status,
            error,
            sample_rate,
            testing,
            battery_pct: None,
            sound: device_sound_view_from_profiles(profiles, &dev.sound),
        });
    }

    (views, streaming, included)
}

/// Picks the action button target for a `DefaultOnCable` notice.
pub fn pick_default_on_cable_action_target(
    saved_connected: &[(String, String)],
    available: &[AvailableDevice],
) -> Option<NoticeAction> {
    if let Some((id, name)) = saved_connected.first() {
        return Some(NoticeAction {
            label: format!("Use {name}"),
            device_id: id.clone(),
        });
    }
    available.first().map(|a| NoticeAction {
        label: format!("Use {}", a.name),
        device_id: a.id.clone(),
    })
}

/// How long after a device arrives a switch of the communications microphone counts as
/// Windows' automatic choice (and not the user's own pick in Sound settings).
pub const COMMS_MIC_GUARD_WINDOW_MS: u64 = 10_000;

/// What to do when Windows changes the default communications microphone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommsMicDecision {
    /// Nothing to do (our own switch back, or a Bluetooth mic we leave alone).
    Ignore,
    /// A non-Bluetooth microphone: remember it as the one to switch back to.
    Remember,
    /// A Bluetooth device took it right after connecting: switch back to this device ID.
    Restore(String),
}

/// Decides how to react to a new default communications microphone.
///
/// `ms_since_device_change` is the time since the last device arrival or state change
/// (`None` if there was none since the router started).
pub fn decide_comms_mic(
    new_id: &str,
    new_kind: DeviceKind,
    last_good: Option<&str>,
    last_good_active: bool,
    guard_enabled: bool,
    ms_since_device_change: Option<u64>,
) -> CommsMicDecision {
    if last_good == Some(new_id) {
        return CommsMicDecision::Ignore;
    }
    if new_kind != DeviceKind::Bluetooth {
        return CommsMicDecision::Remember;
    }
    match last_good {
        Some(prev)
            if guard_enabled
                && last_good_active
                && ms_since_device_change.is_some_and(|ms| ms <= COMMS_MIC_GUARD_WINDOW_MS) =>
        {
            CommsMicDecision::Restore(prev.to_string())
        }
        _ => CommsMicDecision::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comms_mic_bluetooth_taking_over_on_connect_is_restored() {
        let d = decide_comms_mic("bt-mic", DeviceKind::Bluetooth, Some("nv"), true, true, Some(1_500));
        assert_eq!(d, CommsMicDecision::Restore("nv".to_string()));
    }

    #[test]
    fn comms_mic_our_own_switch_back_is_ignored() {
        let d = decide_comms_mic("nv", DeviceKind::Virtual, Some("nv"), true, true, Some(100));
        assert_eq!(d, CommsMicDecision::Ignore);
    }

    #[test]
    fn comms_mic_user_pick_long_after_connect_is_left_alone() {
        let d = decide_comms_mic("bt-mic", DeviceKind::Bluetooth, Some("nv"), true, true, Some(60_000));
        assert_eq!(d, CommsMicDecision::Ignore);
        let d = decide_comms_mic("bt-mic", DeviceKind::Bluetooth, Some("nv"), true, true, None);
        assert_eq!(d, CommsMicDecision::Ignore);
    }

    #[test]
    fn comms_mic_guard_off_or_previous_gone_does_nothing() {
        let d = decide_comms_mic("bt-mic", DeviceKind::Bluetooth, Some("nv"), true, false, Some(500));
        assert_eq!(d, CommsMicDecision::Ignore);
        let d = decide_comms_mic("bt-mic", DeviceKind::Bluetooth, Some("nv"), false, true, Some(500));
        assert_eq!(d, CommsMicDecision::Ignore);
        let d = decide_comms_mic("bt-mic", DeviceKind::Bluetooth, None, true, true, Some(500));
        assert_eq!(d, CommsMicDecision::Ignore);
    }

    #[test]
    fn comms_mic_non_bluetooth_choice_is_remembered() {
        let d = decide_comms_mic("cam", DeviceKind::Usb, Some("nv"), true, true, Some(500));
        assert_eq!(d, CommsMicDecision::Remember);
        let d = decide_comms_mic("nv", DeviceKind::Virtual, None, false, true, None);
        assert_eq!(d, CommsMicDecision::Remember);
    }

    fn desired(id: &str) -> DesiredOutput {
        DesiredOutput {
            device_id: id.to_string(),
            name: format!("Name {id}"),
            volume_pct: 100.0,
            muted: false,
            offset_ms: 0.0,
            sound: SoundSettings::default(),
        }
    }

    fn saved_dev(id: &str, name: &str, included: bool) -> SavedDevice {
        SavedDevice {
            id: id.to_string(),
            name: name.to_string(),
            included,
            volume_pct: 100.0,
            offset_ms: 0.0,
            muted: false,
            sound: crate::config::DeviceSound::default(),
        }
    }

    #[test]
    fn reconcile_adds_missing_desired_and_removes_unwanted() {
        let d = vec![desired("a"), desired("b")];
        let active = vec![
            ActiveEngineOutput {
                output_id: OutputId(1),
                device_id: "a".to_string(),
                state: OutputState::Running,
                error: None,
            },
            ActiveEngineOutput {
                output_id: OutputId(2),
                device_id: "c".to_string(),
                state: OutputState::Running,
                error: None,
            },
        ];
        let retry = HashMap::new();

        let plan = reconcile(&ReconcileInput {
            now_ms: 1000,
            max_outputs: 10,
            desired: &d,
            active_outputs: &active,
            retry_states: &retry,
        });

        assert_eq!(
            plan.actions,
            vec![
                ReconcileAction::Remove {
                    output_id: OutputId(2),
                    device_id: "c".to_string(),
                },
                ReconcileAction::Add(desired("b")),
            ]
        );
    }

    #[test]
    fn reconcile_never_duplicates_existing_or_duplicate_desired_and_enforces_max_10() {
        let d: Vec<DesiredOutput> = (0..12)
            .map(|i| desired(&format!("d{i}")))
            .chain(std::iter::once(desired("d0")))
            .collect();
        let active = vec![ActiveEngineOutput {
            output_id: OutputId(10),
            device_id: "d0".to_string(),
            state: OutputState::Running,
            error: None,
        }];
        let retry = HashMap::new();

        let plan = reconcile(&ReconcileInput {
            now_ms: 0,
            max_outputs: 10,
            desired: &d,
            active_outputs: &active,
            retry_states: &retry,
        });

        let added_ids: Vec<&str> = plan
            .actions
            .iter()
            .filter_map(|a| match a {
                ReconcileAction::Add(x) => Some(x.device_id.as_str()),
                _ => None,
            })
            .collect();
        // d0 already active, so d1..=d9 added (9 adds + 1 existing = 10 max)
        assert_eq!(
            added_ids,
            vec!["d1", "d2", "d3", "d4", "d5", "d6", "d7", "d8", "d9"]
        );
    }

    #[test]
    fn reconcile_failed_backoff_1_2_5_10_and_reset_after_10s_running() {
        let d = vec![desired("a")];
        let mut retry_map = HashMap::new();

        // Failure 1 -> 1s backoff
        let mut r = RetryState::default();
        r.record_failure(1_000, "err1".to_string());
        assert_eq!(r.failures, 1);
        assert_eq!(r.retry_at_ms, 2_000);
        retry_map.insert("a".to_string(), r.clone());

        // Before 2000ms -> does not add
        let plan_wait = reconcile(&ReconcileInput {
            now_ms: 1_999,
            max_outputs: 10,
            desired: &d,
            active_outputs: &[],
            retry_states: &retry_map,
        });
        assert!(plan_wait.actions.is_empty());

        // At 2000ms -> adds
        let plan_retry1 = reconcile(&ReconcileInput {
            now_ms: 2_000,
            max_outputs: 10,
            desired: &d,
            active_outputs: &[],
            retry_states: &retry_map,
        });
        assert_eq!(plan_retry1.actions, vec![ReconcileAction::Add(desired("a"))]);

        // Failure 2 -> +2s, Failure 3 -> +5s, Failure 4 -> +10s, Failure 5 -> +10s
        r.record_failure(2_000, "err2".to_string());
        assert_eq!(r.retry_at_ms, 4_000);
        r.record_failure(4_000, "err3".to_string());
        assert_eq!(r.retry_at_ms, 9_000);
        r.record_failure(9_000, "err4".to_string());
        assert_eq!(r.retry_at_ms, 19_000);
        r.record_failure(19_000, "err5".to_string());
        assert_eq!(r.retry_at_ms, 29_000);
        retry_map.insert("a".to_string(), r.clone());

        // Now suppose output enters Running at t=30_000
        let running = vec![ActiveEngineOutput {
            output_id: OutputId(5),
            device_id: "a".to_string(),
            state: OutputState::Running,
            error: None,
        }];
        let plan_mark = reconcile(&ReconcileInput {
            now_ms: 30_000,
            max_outputs: 10,
            desired: &d,
            active_outputs: &running,
            retry_states: &retry_map,
        });
        assert_eq!(plan_mark.mark_running, vec!["a".to_string()]);
        assert!(plan_mark.reset_backoff.is_empty());

        // After 9.999 s of Running -> NOT reset yet
        retry_map.get_mut("a").unwrap().running_since_ms = Some(30_000);
        let plan_almost = reconcile(&ReconcileInput {
            now_ms: 39_999,
            max_outputs: 10,
            desired: &d,
            active_outputs: &running,
            retry_states: &retry_map,
        });
        assert!(plan_almost.reset_backoff.is_empty());

        // At 10.000 s of Running -> reset!
        let plan_reset = reconcile(&ReconcileInput {
            now_ms: 40_000,
            max_outputs: 10,
            desired: &d,
            active_outputs: &running,
            retry_states: &retry_map,
        });
        assert_eq!(plan_reset.reset_backoff, vec!["a".to_string()]);
    }

    #[test]
    fn reconcile_removes_failed_output_so_it_can_retry() {
        let d = vec![desired("a")];
        let active = vec![ActiveEngineOutput {
            output_id: OutputId(7),
            device_id: "a".to_string(),
            state: OutputState::Failed,
            error: Some("stream invalidated".to_string()),
        }];
        let plan = reconcile(&ReconcileInput {
            now_ms: 5_000,
            max_outputs: 10,
            desired: &d,
            active_outputs: &active,
            retry_states: &HashMap::new(),
        });
        // Note: on the tick Failed is detected, RemoveFailed is emitted (Add happens after backoff or if retry state allows;
        // service applies failure backoff when processing RemoveFailed, and RemoveFailed frees the slot).
        assert_eq!(
            plan.actions[0],
            ReconcileAction::RemoveFailed {
                output_id: OutputId(7),
                device_id: "a".to_string(),
                error: Some("stream invalidated".to_string()),
            }
        );
    }

    #[test]
    fn anti_fight_allows_5_in_30s_and_stops_on_6th() {
        let mut tracker = AntiFightTracker::default();
        for i in 0..5 {
            assert_eq!(tracker.record_stolen(1_000 + i * 2_000), AntiFightDecision::Restore);
            assert!(!tracker.is_tripped());
        }
        assert_eq!(tracker.record_stolen(12_000), AntiFightDecision::TripAndStop);
        assert!(tracker.is_tripped());
        assert_eq!(tracker.record_stolen(13_000), AntiFightDecision::AlreadyTripped);

        // Reset allows restoring again; also events > 30s ago expire.
        tracker.reset();
        for i in 0..5 {
            assert_eq!(tracker.record_stolen(i * 1_000), AntiFightDecision::Restore);
        }
        // At t=31_001, t=0 has aged out (> 30_000 ms), so count is 5 (<= 5).
        assert_eq!(tracker.record_stolen(31_001), AntiFightDecision::Restore);
    }

    #[test]
    fn backup_target_skips_cable_and_uses_first_included_connected_or_omits() {
        let cable_id = "cable-render";
        let active: HashSet<String> = ["cable-render", "realtek", "usb"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let saved = vec![
            saved_dev("bt-offline", "BT", true),
            saved_dev("usb", "USB", false), // excluded
            saved_dev("realtek", "Realtek", true),
        ];

        // Current default is already CABLE -> picks first saved included+connected ("realtek")
        let entries = build_backup_entries(
            &[
                (
                    Role::Console,
                    Some(("cable-render".to_string(), "CABLE Input".to_string())),
                ),
                (
                    Role::Multimedia,
                    Some(("realtek".to_string(), "Realtek".to_string())),
                ),
            ],
            cable_id,
            &saved,
            &active,
        );
        assert_eq!(
            entries,
            vec![
                BackupEntry {
                    role: Role::Console,
                    id: "realtek".to_string(),
                    name: "Realtek".to_string(),
                },
                BackupEntry {
                    role: Role::Multimedia,
                    id: "realtek".to_string(),
                    name: "Realtek".to_string(),
                },
            ]
        );

        // No saved included+connected device when default is CABLE -> role omitted
        let only_cable_active: HashSet<String> = ["cable-render"].into_iter().map(str::to_string).collect();
        let empty = build_backup_entries(
            &[(
                Role::Multimedia,
                Some(("cable-render".to_string(), "CABLE Input".to_string())),
            )],
            cable_id,
            &saved,
            &only_cable_active,
        );
        assert!(empty.is_empty());
    }

    #[test]
    fn restore_target_uses_backup_if_active_else_first_saved_connected() {
        let entry = BackupEntry {
            role: Role::Multimedia,
            id: "bt-1".to_string(),
            name: "Headphones".to_string(),
        };
        let active_with_bt: HashSet<String> = ["bt-1", "realtek"].into_iter().map(str::to_string).collect();
        let saved_conn = vec![("realtek".to_string(), "Realtek".to_string())];

        assert_eq!(
            select_restore_target(&entry, &active_with_bt, &saved_conn, Some("cable")),
            Some(RestoreTarget {
                id: "bt-1".to_string(),
                name: "Headphones".to_string(),
                is_fallback: false,
            })
        );

        let active_without_bt: HashSet<String> = ["realtek"].into_iter().map(str::to_string).collect();
        assert_eq!(
            select_restore_target(&entry, &active_without_bt, &saved_conn, Some("cable")),
            Some(RestoreTarget {
                id: "realtek".to_string(),
                name: "Realtek".to_string(),
                is_fallback: true,
            })
        );

        assert_eq!(
            select_restore_target(&entry, &HashSet::new(), &[], Some("cable")),
            None
        );
    }

    #[test]
    fn compute_views_and_counters_handles_all_statuses() {
        let saved = vec![
            saved_dev("playing", "Playing Dev", true),
            saved_dev("starting", "Starting Dev", true),
            saved_dev("err", "Errored Dev", true),
            saved_dev("excluded", "Excluded Dev", false),
            saved_dev("offline", "Offline Dev", true),
        ];

        let mut active = HashMap::new();
        for id in ["playing", "starting", "err", "excluded"] {
            active.insert(
                id.to_string(),
                ActiveDeviceMeta {
                    name: id.to_string(),
                    kind: DeviceKind::Wired,
                    sample_rate: Some(48_000),
                },
            );
        }

        let out_play = ActiveEngineOutput {
            output_id: OutputId(1),
            device_id: "playing".to_string(),
            state: OutputState::Running,
            error: None,
        };
        let out_start = ActiveEngineOutput {
            output_id: OutputId(2),
            device_id: "starting".to_string(),
            state: OutputState::Starting,
            error: None,
        };
        let mut engine_outputs = HashMap::new();
        engine_outputs.insert("playing".to_string(), &out_play);
        engine_outputs.insert("starting".to_string(), &out_start);

        let mut retry_states = HashMap::new();
        let mut err_retry = RetryState::default();
        err_retry.record_failure(1_000, "device in use".to_string());
        retry_states.insert("err".to_string(), err_retry);

        let testing: HashSet<String> = ["playing"].into_iter().map(str::to_string).collect();

        let (views, streaming, included) = compute_device_views_and_counters(
            Phase::On,
            &saved,
            &[],
            &active,
            &HashMap::new(),
            &engine_outputs,
            &retry_states,
            &testing,
            1_500,
        );

        assert_eq!(streaming, 1);
        assert_eq!(included, 4); // playing, starting, err, offline
        assert_eq!(views[0].status, DeviceStatus::Playing);
        assert!(views[0].testing);
        assert_eq!(views[1].status, DeviceStatus::Starting);
        assert_eq!(views[2].status, DeviceStatus::Error);
        assert_eq!(views[2].error.as_deref(), Some("device in use"));
        assert_eq!(views[3].status, DeviceStatus::Idle);
        assert_eq!(views[4].status, DeviceStatus::Disconnected);
        assert!(!views[4].connected);
    }

    #[test]
    fn derive_kind_covers_all_variants() {
        assert_eq!(derive_device_kind(Some("BTHENUM"), Some(3)), DeviceKind::Bluetooth);
        assert_eq!(derive_device_kind(Some("BTHHFENUM"), None), DeviceKind::Bluetooth);
        assert_eq!(derive_device_kind(Some("USB"), Some(1)), DeviceKind::Usb);
        assert_eq!(derive_device_kind(Some("HDAUDIO"), Some(9)), DeviceKind::Display);
        assert_eq!(derive_device_kind(Some("HDAUDIO"), Some(1)), DeviceKind::Wired);
        assert_eq!(derive_device_kind(Some("ROOT"), Some(9)), DeviceKind::Virtual);
        assert_eq!(derive_device_kind(Some("SWD"), Some(1)), DeviceKind::Virtual);
        assert_eq!(derive_device_kind(None, None), DeviceKind::Other);
    }

    #[test]
    fn cable_capture_filter_matches_cable_output_only() {
        assert!(is_cable_capture_device("x", "CABLE Output (VB-Audio Virtual Cable)", None));
        assert!(is_cable_capture_device("cap-id", "Renamed mic", Some("cap-id")));
        assert!(!is_cable_capture_device("nv", "Microfono (NVIDIA Broadcast)", Some("cap-id")));
    }

    #[test]
    fn cable_filter_excludes_cable_input_and_16ch_only() {
        let cap = Some("CABLE Output (VB-Audio Virtual Cable)");
        let ren = Some("CABLE Input (VB-Audio Virtual Cable)");
        assert!(is_cable_render_device(
            "id-in",
            "CABLE Input (VB-Audio Virtual Cable)",
            Some("id-in"),
            ren,
            cap
        ));
        assert!(is_cable_render_device(
            "id-16",
            "CABLE In 16ch (VB-Audio Virtual Cable)",
            Some("id-in"),
            ren,
            cap
        ));
        assert!(!is_cable_render_device(
            "id-rtk",
            "Altoparlanti (Realtek(R) Audio)",
            Some("id-in"),
            ren,
            cap
        ));
        assert!(!is_cable_render_device(
            "id-nv",
            "Speakers (NVIDIA Broadcast)",
            Some("id-in"),
            ren,
            cap
        ));
    }

    #[test]
    fn streaming_and_included_counters_count_disconnected_included_devices() {
        let saved = vec![
            saved_dev("a", "A", true),
            saved_dev("b", "B", true),
            saved_dev("c", "C", false),
        ];
        let mut active = HashMap::new();
        active.insert(
            "a".to_string(),
            ActiveDeviceMeta {
                name: "A".to_string(),
                kind: DeviceKind::Wired,
                sample_rate: Some(48_000),
            },
        );
        let out_a = ActiveEngineOutput {
            output_id: OutputId(1),
            device_id: "a".to_string(),
            state: OutputState::Running,
            error: None,
        };
        let mut engine_outputs = HashMap::new();
        engine_outputs.insert("a".to_string(), &out_a);

        // When On: 1 streaming (a), 2 included (a connected + b disconnected)
        let (_, streaming_on, included_on) = compute_device_views_and_counters(
            Phase::On,
            &saved,
            &[],
            &active,
            &HashMap::new(),
            &engine_outputs,
            &HashMap::new(),
            &HashSet::new(),
            0,
        );
        assert_eq!(streaming_on, 1);
        assert_eq!(included_on, 2);

        // When Off: 0 streaming, still 2 included
        let (_, streaming_off, included_off) = compute_device_views_and_counters(
            Phase::Off,
            &saved,
            &[],
            &active,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashSet::new(),
            0,
        );
        assert_eq!(streaming_off, 0);
        assert_eq!(included_off, 2);
    }

    #[test]
    fn default_on_cable_action_prefers_saved_connected_else_available() {
        let saved_conn = vec![("id-s".to_string(), "Saved Headphone".to_string())];
        let avail = vec![AvailableDevice {
            id: "id-a".to_string(),
            name: "Avail Speaker".to_string(),
            kind: DeviceKind::Wired,
        }];
        assert_eq!(
            pick_default_on_cable_action_target(&saved_conn, &avail),
            Some(NoticeAction {
                label: "Use Saved Headphone".to_string(),
                device_id: "id-s".to_string(),
            })
        );
        assert_eq!(
            pick_default_on_cable_action_target(&[], &avail),
            Some(NoticeAction {
                label: "Use Avail Speaker".to_string(),
                device_id: "id-a".to_string(),
            })
        );
        assert_eq!(pick_default_on_cable_action_target(&[], &[]), None);
    }
}
