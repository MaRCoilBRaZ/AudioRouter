use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use ar_engine::com;
use ar_engine::devices::{
    DevState, Dir, Role, default_device_id, find_device, list_devices, list_present_devices,
    wait_for_state,
};
use ar_engine::engine::drift::DriftConfig;
use ar_engine::engine::{
    Engine, EngineConfig, EngineSnapshot, MAX_OUTPUTS, OutputId, OutputSpec, OutputState,
    SoundSettings, SourceConfig, TestToneTarget,
};
use ar_engine::policy::{set_default_endpoint, set_endpoint_visibility};
use ar_engine::tone::{ToneKind, play_on_device};
use ar_engine::volume::EndpointVolume;

use crate::config::{
    CableVolumeHint, DefaultsBackup, DeviceSound, RouterConfig, SavedDevice, backup_path,
    load_backup, load_config, quarantine_corrupt_backup, remove_backup, save_backup_atomic,
    save_config,
};
use crate::logger::RouterLogger;
use crate::logic::{
    ActiveDeviceMeta, ActiveEngineOutput, AntiFightDecision, AntiFightTracker, CommsMicDecision,
    DesiredOutput, ReconcileAction, ReconcileInput, RetryState, backoff_ms, build_backup_entries,
    compute_device_views_and_counters, decide_comms_mic, derive_device_kind,
    is_cable_capture_device, is_cable_render_device,
    pick_default_on_cable_action_target, reconcile, select_restore_target,
};
use crate::profiles;
use crate::types::{
    AvailableDevice, CableStatus, DeviceKind, MasterView, Notice, NoticeAction, NoticeKind, Phase,
    RouterOptions, RouterState,
};
use crate::win::{DeviceEnumeratorGuard, WinNotification, wait_for_default};

const MASTER_POLL_INTERVAL: Duration = Duration::from_millis(50);
const RECONCILE_INTERVAL: Duration = Duration::from_millis(250);
const FAST_ENGINE_POLL_INTERVAL: Duration = Duration::from_millis(50);
const DEFAULT_STEAL_DEBOUNCE: Duration = Duration::from_millis(300);
const CONFIG_SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
const TELEMETRY_LOG_INTERVAL: Duration = Duration::from_secs(60);
/// How often battery levels are re-read (Windows itself updates them rarely).
const BATTERY_POLL_INTERVAL: Duration = Duration::from_secs(30);
const DEFAULT_VERIFY_TIMEOUT: Duration = Duration::from_secs(2);
/// How long to wait for re-enabled VB-CABLE endpoints to become active.
const CABLE_ENABLE_TIMEOUT: Duration = Duration::from_secs(3);
const SOURCE_RESET_RUNNING_MS: u64 = 10_000;
const TEST_TONE_DURATION: Duration = Duration::from_secs(2);
const TEST_TONE_LEVEL_DB: f32 = -24.0;
const METRONOME_LEVEL_DB: f32 = -20.0;
const ENGINE_TARGET_MS: f64 = 40.0;
const ENGINE_BUFFER_MS: u32 = 20;
const MAX_NOTICES: usize = 5;

const MSG_CABLE_MISSING: &str = "VB-CABLE is not installed. Install it from vb-audio.com/Cable, then turn Listen Together on again.";
const MSG_RECOVERED: &str =
    "Audio Router closed unexpectedly last time. Your previous output was restored.";
const MSG_DEFAULT_ON_CABLE: &str =
    "Windows is sending sound to CABLE Input, which plays nowhere while Listen Together is off.";
const MSG_ANTI_FIGHT: &str =
    "Windows keeps changing the default output. Audio Router stopped switching it back.";
const MSG_METRONOME_OFF: &str = "Turn Listen Together on first.";
const MSG_CABLE_DISABLED: &str =
    "VB-CABLE was turned off in Windows Sound settings, so Listen Together stopped.";

pub type OnChangeCallback = Box<dyn Fn(&RouterState) + Send + Sync>;

/// Commands sent from `Router` public methods to the single service thread.
pub enum ServiceCmd {
    SetEnabled(bool, mpsc::SyncSender<anyhow::Result<()>>),
    AddDevice(String, mpsc::SyncSender<anyhow::Result<()>>),
    RemoveDevice(String, mpsc::SyncSender<anyhow::Result<()>>),
    SetDeviceIncluded(String, bool, mpsc::SyncSender<anyhow::Result<()>>),
    SetDeviceVolume(String, f32),
    SetDeviceMuted(String, bool),
    SetDeviceOffset(String, f64),
    SetDeviceSound(String, SoundSettings),
    ApplySoundProfile(String, String, mpsc::SyncSender<anyhow::Result<()>>),
    RevertDeviceSound(String, mpsc::SyncSender<anyhow::Result<()>>),
    ResetDeviceSound(String, mpsc::SyncSender<anyhow::Result<()>>),
    SaveDeviceSoundToProfile(String, mpsc::SyncSender<anyhow::Result<()>>),
    SaveDeviceSoundAsProfile(String, String, mpsc::SyncSender<anyhow::Result<String>>),
    RenameSoundProfile(String, String, mpsc::SyncSender<anyhow::Result<()>>),
    DuplicateSoundProfile(String, mpsc::SyncSender<anyhow::Result<String>>),
    DeleteSoundProfile(String, mpsc::SyncSender<anyhow::Result<()>>),
    SetMasterVolume(f32),
    SetMasterMuted(bool),
    SetGuardCommsMic(bool),
    SetHideCableWhenOff(bool),
    TestDevice(String, mpsc::SyncSender<anyhow::Result<()>>),
    SetMetronome(bool, mpsc::SyncSender<anyhow::Result<()>>),
    DismissNotice(u64),
    SetWindowsDefault(String, mpsc::SyncSender<anyhow::Result<()>>),
    EngineSnapshot(mpsc::SyncSender<Option<EngineSnapshot>>),
    Shutdown(mpsc::SyncSender<anyhow::Result<()>>),
}

/// Internal events processed by the service thread alongside commands.
pub enum ServiceEvent {
    Cmd(ServiceCmd),
    Win(WinNotification),
    StandaloneTestDone {
        device_id: String,
        result: anyhow::Result<()>,
    },
}

struct ActiveRenderInfo {
    id: String,
    name: String,
    kind: DeviceKind,
    sample_rate: Option<u32>,
    is_cable: bool,
}

/// A VB-CABLE endpoint (render or capture) that is active or disabled.
struct CableEndpoint {
    id: String,
    name: String,
    state: DevState,
}

struct StandaloneTestHandle {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

struct PendingDefaultRestore {
    deadline: Instant,
    stolen_device_id: Option<String>,
}

struct ServiceRuntime {
    opts: RouterOptions,
    on_change: OnChangeCallback,
    shared_state: Arc<Mutex<RouterState>>,
    event_tx: mpsc::Sender<ServiceEvent>,
    logger: RouterLogger,
    win_guard: DeviceEnumeratorGuard,

    epoch: Instant,
    phase: Phase,
    config: RouterConfig,
    config_dirty_at: Option<Instant>,

    active_render: Vec<ActiveRenderInfo>,
    cached_kinds: HashMap<String, DeviceKind>,
    cable_render_id: Option<String>,
    cable_render_name: Option<String>,
    cable_capture_id: Option<String>,
    cable_capture_name: Option<String>,
    /// `Ready` when CABLE Input and CABLE Output exist, even if disabled while off.
    cable_status: CableStatus,
    /// CABLE Input and CABLE Output are both enabled (usable by the engine).
    cable_active: bool,
    /// Every VB-CABLE endpoint (CABLE Input, CABLE In 16ch, CABLE Output) and its state.
    cable_endpoints: Vec<CableEndpoint>,

    master_ep: Option<(String, EndpointVolume)>,
    master_view: MasterView,
    /// Windows endpoint volume handles of saved, connected devices (keyed by device ID).
    /// When a handle exists the card slider drives the Windows volume and the engine
    /// plays that output at 100%; mute always stays internal to the app.
    device_eps: HashMap<String, EndpointVolume>,
    /// Last Windows volume read for each device in `device_eps` (`0..=100`).
    device_win_vol: HashMap<String, f32>,
    /// PnP node carrying the battery level, per connected saved device (`None`: none found yet).
    battery_nodes: HashMap<String, Option<String>>,
    /// Last battery level read per device (`0..=100`).
    device_battery: HashMap<String, u8>,
    next_battery_poll: Instant,
    last_engine_gain: Option<(f32, f32)>,

    engine: Option<Engine>,
    metronome: bool,
    retry_states: HashMap<String, RetryState>,
    standalone_tests: HashMap<String, StandaloneTestHandle>,

    source_failures: u32,
    source_retry_at: Option<Instant>,
    source_healthy_since: Option<Instant>,

    anti_fight: AntiFightTracker,
    pending_default_restore: Option<PendingDefaultRestore>,

    notices: Vec<Notice>,
    next_notice_id: u64,
    current_state: RouterState,

    /// Last non-Bluetooth default communications microphone (the one to switch back to).
    comms_mic_last_good: Option<String>,
    /// When a device last arrived or changed state (Windows picks a new mic right after).
    last_device_change: Option<Instant>,

    next_master_poll: Instant,
    next_reconcile: Instant,
    next_telemetry_log: Instant,
    shutdown_requested: bool,
}

/// Spawns the single COM MTA service thread and waits for startup (including crash recovery).
pub fn spawn_service(
    opts: RouterOptions,
    on_change: OnChangeCallback,
) -> anyhow::Result<(
    mpsc::Sender<ServiceEvent>,
    Arc<Mutex<RouterState>>,
    JoinHandle<()>,
)> {
    let initial_placeholder = RouterState {
        phase: Phase::Off,
        cable: CableStatus::Missing,
        streaming: 0,
        included: 0,
        master: MasterView {
            volume_pct: 0.0,
            db: None,
            muted: false,
            available: false,
        },
        metronome: false,
        devices: Vec::new(),
        available: Vec::new(),
        notices: Vec::new(),
        guard_comms_mic: true,
        hide_cable_when_off: true,
        profiles: Vec::new(),
    };
    let shared_state = Arc::new(Mutex::new(initial_placeholder));
    let shared_clone = Arc::clone(&shared_state);

    let (event_tx, event_rx) = mpsc::channel::<ServiceEvent>();
    let tx_for_thread = event_tx.clone();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<anyhow::Result<()>>(1);

    let handle = thread::Builder::new()
        .name("ar-router".to_string())
        .spawn(move || {
            run_service_thread(opts, on_change, shared_clone, tx_for_thread, event_rx, ready_tx);
        })
        .context("failed to spawn ar-router service thread")?;

    match ready_rx.recv_timeout(Duration::from_secs(15)) {
        Ok(Ok(())) => Ok((event_tx, shared_state, handle)),
        Ok(Err(err)) => {
            let _ = handle.join();
            Err(err)
        }
        Err(_) => {
            let _ = event_tx.send(ServiceEvent::Cmd(ServiceCmd::Shutdown(
                mpsc::sync_channel(1).0,
            )));
            let _ = handle.join();
            anyhow::bail!("ar-router service thread timed out during startup")
        }
    }
}

fn run_service_thread(
    opts: RouterOptions,
    on_change: OnChangeCallback,
    shared_state: Arc<Mutex<RouterState>>,
    event_tx: mpsc::Sender<ServiceEvent>,
    event_rx: mpsc::Receiver<ServiceEvent>,
    ready_tx: mpsc::SyncSender<anyhow::Result<()>>,
) {
    if let Err(err) = com::init_mta() {
        let _ = ready_tx.send(Err(err));
        return;
    }

    let tx_win = event_tx.clone();
    let win_guard = match DeviceEnumeratorGuard::register(Arc::new(move |ev| {
        let _ = tx_win.send(ServiceEvent::Win(ev));
    })) {
        Ok(g) => g,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let mut logger = RouterLogger::open(&opts.config_dir);
    logger.info("Router starting");

    let mut rt = match ServiceRuntime::init(opts, on_change, shared_state, event_tx, logger, win_guard)
    {
        Ok(rt) => {
            let _ = ready_tx.send(Ok(()));
            rt
        }
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let panic_res = catch_unwind(AssertUnwindSafe(|| {
        rt.run_loop(&event_rx);
    }));

    if let Err(payload) = panic_res {
        let msg = panic_payload_str(&*payload);
        rt.logger
            .error(&format!("Router service loop panicked: {msg}"));
        rt.emergency_panic_cleanup();
    }

    rt.logger.info("Router stopped");
    drop(rt);
}

fn panic_payload_str(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn now_unix_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn normalize_zero_f32(v: f32) -> f32 {
    if v == 0.0 { 0.0 } else { v }
}

impl ServiceRuntime {
    fn init(
        opts: RouterOptions,
        on_change: OnChangeCallback,
        shared_state: Arc<Mutex<RouterState>>,
        event_tx: mpsc::Sender<ServiceEvent>,
        logger: RouterLogger,
        win_guard: DeviceEnumeratorGuard,
    ) -> anyhow::Result<Self> {
        let unix_s = now_unix_s();
        let cfg_load = load_config(&opts.config_dir, unix_s)?;
        let config = cfg_load.config;

        let now = Instant::now();
        let placeholder = RouterState {
            phase: Phase::Off,
            cable: CableStatus::Missing,
            streaming: 0,
            included: 0,
            master: MasterView {
                volume_pct: 0.0,
                db: None,
                muted: false,
                available: false,
            },
            metronome: false,
            devices: Vec::new(),
            available: Vec::new(),
            notices: Vec::new(),
            guard_comms_mic: true,
            hide_cable_when_off: true,
            profiles: Vec::new(),
        };

        let mut rt = Self {
            opts,
            on_change,
            shared_state,
            event_tx,
            logger,
            win_guard,
            epoch: now,
            phase: Phase::Off,
            config,
            config_dirty_at: None,
            active_render: Vec::new(),
            cached_kinds: HashMap::new(),
            cable_render_id: None,
            cable_render_name: None,
            cable_capture_id: None,
            cable_capture_name: None,
            cable_status: CableStatus::Missing,
            cable_active: false,
            cable_endpoints: Vec::new(),
            master_ep: None,
            master_view: placeholder.master.clone(),
            device_eps: HashMap::new(),
            device_win_vol: HashMap::new(),
            battery_nodes: HashMap::new(),
            device_battery: HashMap::new(),
            next_battery_poll: now,
            last_engine_gain: None,
            engine: None,
            metronome: false,
            retry_states: HashMap::new(),
            standalone_tests: HashMap::new(),
            source_failures: 0,
            source_retry_at: None,
            source_healthy_since: None,
            anti_fight: AntiFightTracker::default(),
            pending_default_restore: None,
            notices: Vec::new(),
            next_notice_id: 1,
            current_state: placeholder,
            comms_mic_last_good: None,
            last_device_change: None,
            next_master_poll: now + MASTER_POLL_INTERVAL,
            next_reconcile: now + RECONCILE_INTERVAL,
            next_telemetry_log: now + TELEMETRY_LOG_INTERVAL,
            shutdown_requested: false,
        };

        if let Some(bad_name) = cfg_load.damaged_backup_name {
            rt.push_notice(
                NoticeKind::Error,
                format!(
                    "Your settings file was damaged and has been reset. A copy was kept as {bad_name}."
                ),
                None,
                None,
            );
        }

        rt.refresh_devices();
        rt.poll_master_volume();
        rt.poll_device_volumes();
        rt.init_comms_mic_tracking();

        if rt.opts.manage_default_device {
            rt.recover_from_crash_if_needed();
        }
        if rt.opts.prepare_uninstall {
            // Leave VB-CABLE usable by other apps once Audio Router is gone.
            if let Err(err) = rt.show_cable_endpoints(true) {
                rt.logger
                    .error(&format!("Failed to turn VB-CABLE back on for uninstall: {err:#}"));
            }
        } else if rt.hides_cable_when_off() {
            // The router always starts off: hide VB-CABLE now if the user wants it hidden.
            rt.hide_cable_endpoints();
        }
        rt.sync_default_on_cable_notice();

        let state = rt.build_state();
        rt.current_state = state.clone();
        if let Ok(mut guard) = rt.shared_state.lock() {
            *guard = state;
        }
        Ok(rt)
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    fn run_loop(&mut self, event_rx: &mpsc::Receiver<ServiceEvent>) {
        while !self.shutdown_requested {
            let timeout = self.next_wait_duration();
            match event_rx.recv_timeout(timeout) {
                Ok(ev) => {
                    self.handle_event(ev);
                    while !self.shutdown_requested {
                        match event_rx.try_recv() {
                            Ok(more) => self.handle_event(more),
                            Err(_) => break,
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.shutdown_requested = true;
                    break;
                }
            }

            if self.shutdown_requested {
                break;
            }
            self.run_periodic_tasks();
        }
    }

    fn next_wait_duration(&self) -> Duration {
        let now = Instant::now();
        let mut deadline = self.next_master_poll;

        if self.phase == Phase::On {
            let engine_poll = if self.needs_fast_engine_poll() {
                now + FAST_ENGINE_POLL_INTERVAL
            } else {
                self.next_reconcile
            };
            deadline = deadline.min(engine_poll).min(self.next_telemetry_log);
        }
        if let Some(d) = self.pending_default_restore.as_ref().map(|p| p.deadline) {
            deadline = deadline.min(d);
        }
        if let Some(d) = self.config_dirty_at {
            deadline = deadline.min(d);
        }
        if let Some(d) = self.source_retry_at {
            deadline = deadline.min(d);
        }

        deadline.saturating_duration_since(now)
    }

    fn needs_fast_engine_poll(&self) -> bool {
        if let Some(eng) = &self.engine {
            let snap = eng.snapshot();
            if snap.test_tone.is_some()
                || snap
                    .outputs
                    .iter()
                    .any(|o| o.state == OutputState::Starting)
            {
                return true;
            }
        }
        false
    }

    fn run_periodic_tasks(&mut self) {
        let now = Instant::now();

        if now >= self.next_master_poll {
            self.poll_master_volume();
            self.poll_device_volumes();
            self.next_master_poll = now + MASTER_POLL_INTERVAL;
        }

        if now >= self.next_battery_poll {
            self.poll_batteries();
            self.next_battery_poll = now + BATTERY_POLL_INTERVAL;
        }

        if let Some(pending) = &self.pending_default_restore
            && now >= pending.deadline
        {
            let stolen_id = self
                .pending_default_restore
                .take()
                .and_then(|p| p.stolen_device_id);
            self.handle_stolen_default_expired(stolen_id);
        }

        if self.phase == Phase::On {
            let fast = self.needs_fast_engine_poll();
            if now >= self.next_reconcile || fast {
                self.tick_on_phase();
                if now >= self.next_reconcile {
                    self.next_reconcile = now + RECONCILE_INTERVAL;
                }
            }
            if now >= self.next_telemetry_log {
                self.log_telemetry_line();
                self.next_telemetry_log = now + TELEMETRY_LOG_INTERVAL;
            }
        }

        if let Some(save_at) = self.config_dirty_at
            && now >= save_at
        {
            self.flush_config();
        }

        self.publish_if_changed();
    }

    fn handle_event(&mut self, ev: ServiceEvent) {
        match ev {
            ServiceEvent::Cmd(cmd) => self.handle_command(cmd),
            ServiceEvent::Win(win) => self.handle_win_notification(win),
            ServiceEvent::StandaloneTestDone { device_id, result } => {
                if let Some(mut handle) = self.standalone_tests.remove(&device_id)
                    && let Some(join) = handle.join.take()
                {
                    let _ = join.join();
                }
                if let Err(err) = result {
                    self.logger
                        .error(&format!("Test tone failed for {device_id}: {err:#}"));
                }
            }
        }
        self.publish_if_changed();
    }

    fn handle_command(&mut self, cmd: ServiceCmd) {
        match cmd {
            ServiceCmd::SetEnabled(on, reply) => {
                let res = if on {
                    self.enable_router()
                } else {
                    self.disable_router()
                };
                let _ = reply.send(res);
            }
            ServiceCmd::AddDevice(device_id, reply) => {
                let res = self.add_device(&device_id);
                let _ = reply.send(res);
            }
            ServiceCmd::RemoveDevice(device_id, reply) => {
                let res = self.remove_device(&device_id);
                let _ = reply.send(res);
            }
            ServiceCmd::SetDeviceIncluded(device_id, included, reply) => {
                let res = self.set_device_included(&device_id, included);
                let _ = reply.send(res);
            }
            ServiceCmd::SetDeviceVolume(device_id, pct) => {
                self.set_device_volume(&device_id, pct);
            }
            ServiceCmd::SetDeviceMuted(device_id, muted) => {
                self.set_device_muted(&device_id, muted);
            }
            ServiceCmd::SetDeviceOffset(device_id, offset_ms) => {
                self.set_device_offset(&device_id, offset_ms);
            }
            ServiceCmd::SetDeviceSound(device_id, settings) => {
                self.set_device_sound(&device_id, settings);
            }
            ServiceCmd::ApplySoundProfile(device_id, profile_id, reply) => {
                let res = self.apply_sound_profile(&device_id, &profile_id);
                let _ = reply.send(res);
            }
            ServiceCmd::RevertDeviceSound(device_id, reply) => {
                let res = self.revert_device_sound(&device_id);
                let _ = reply.send(res);
            }
            ServiceCmd::ResetDeviceSound(device_id, reply) => {
                let res = self.reset_device_sound(&device_id);
                let _ = reply.send(res);
            }
            ServiceCmd::SaveDeviceSoundToProfile(device_id, reply) => {
                let res = self.save_device_sound_to_profile(&device_id);
                let _ = reply.send(res);
            }
            ServiceCmd::SaveDeviceSoundAsProfile(device_id, name, reply) => {
                let res = self.save_device_sound_as_profile(&device_id, &name);
                let _ = reply.send(res);
            }
            ServiceCmd::RenameSoundProfile(profile_id, name, reply) => {
                let res = self.rename_sound_profile(&profile_id, &name);
                let _ = reply.send(res);
            }
            ServiceCmd::DuplicateSoundProfile(profile_id, reply) => {
                let res = self.duplicate_sound_profile(&profile_id);
                let _ = reply.send(res);
            }
            ServiceCmd::DeleteSoundProfile(profile_id, reply) => {
                let res = self.delete_sound_profile(&profile_id);
                let _ = reply.send(res);
            }
            ServiceCmd::SetMasterVolume(pct) => {
                self.set_master_volume(pct);
            }
            ServiceCmd::SetMasterMuted(muted) => {
                self.set_master_muted(muted);
            }
            ServiceCmd::SetGuardCommsMic(on) => {
                if self.config.guard_comms_mic != on {
                    self.config.guard_comms_mic = on;
                    self.mark_config_dirty();
                    self.logger
                        .info(&format!("Communications microphone guard set to {on}"));
                }
            }
            ServiceCmd::SetHideCableWhenOff(on) => {
                if self.config.hide_cable_when_off != on {
                    self.config.hide_cable_when_off = on;
                    self.mark_config_dirty();
                    self.logger
                        .info(&format!("Hide VB-CABLE while off set to {on}"));
                }
                if on {
                    if self.phase == Phase::Off {
                        self.hide_cable_endpoints();
                        self.sync_default_on_cable_notice();
                    }
                } else if let Err(err) = self.show_cable_endpoints(true) {
                    self.logger
                        .warn(&format!("Failed to turn VB-CABLE back on: {err:#}"));
                    self.push_notice(
                        NoticeKind::Error,
                        format!("Could not turn VB-CABLE back on: {err:#}"),
                        None,
                        None,
                    );
                }
            }
            ServiceCmd::TestDevice(device_id, reply) => {
                let res = self.test_device(&device_id);
                let _ = reply.send(res);
            }
            ServiceCmd::SetMetronome(on, reply) => {
                let res = self.set_metronome(on);
                let _ = reply.send(res);
            }
            ServiceCmd::DismissNotice(id) => {
                self.notices.retain(|n| n.id != id);
            }
            ServiceCmd::SetWindowsDefault(device_id, reply) => {
                let res = self.set_windows_default(&device_id);
                let _ = reply.send(res);
            }
            ServiceCmd::EngineSnapshot(reply) => {
                let snap = self.engine.as_ref().map(|e| e.snapshot());
                let _ = reply.send(snap);
            }
            ServiceCmd::Shutdown(reply) => {
                let res = self.perform_shutdown();
                self.shutdown_requested = true;
                let _ = reply.send(res);
            }
        }
    }

    fn handle_win_notification(&mut self, win: WinNotification) {
        match win {
            WinNotification::DevicesChanged => {
                self.last_device_change = Some(Instant::now());
                self.refresh_devices();
                self.poll_master_volume();
                self.poll_device_volumes();
                if self.phase == Phase::On {
                    if !self.stop_if_cable_disabled() {
                        self.tick_on_phase();
                    }
                } else if self.phase == Phase::Off {
                    self.sync_default_on_cable_notice();
                }
            }
            WinNotification::DefaultRenderChanged { role, device_id } => {
                if self.phase == Phase::On {
                    if !self.opts.manage_default_device || self.anti_fight.is_tripped() {
                        return;
                    }
                    // Ignore notifications caused by our own switch to CABLE Input.
                    if device_id.as_deref() == self.cable_render_id.as_deref()
                        && self.cable_render_id.is_some()
                    {
                        return;
                    }
                    self.pending_default_restore = Some(PendingDefaultRestore {
                        deadline: Instant::now() + DEFAULT_STEAL_DEBOUNCE,
                        stolen_device_id: device_id,
                    });
                } else if self.phase == Phase::Off && role == Role::Multimedia {
                    self.sync_default_on_cable_notice();
                }
            }
            WinNotification::DefaultCaptureChanged { role, device_id } => {
                if role == Role::Communications
                    && let Some(id) = device_id
                {
                    self.handle_comms_mic_changed(&id);
                }
            }
        }
    }

    fn capture_kind(&self, device_id: &str) -> DeviceKind {
        let (enumerator, form_factor) = self.win_guard.query_kind_properties(device_id);
        derive_device_kind(enumerator.as_deref(), form_factor)
    }

    /// Remembers the current communications microphone unless it is a Bluetooth one.
    fn init_comms_mic_tracking(&mut self) {
        match default_device_id(Dir::Capture, Role::Communications) {
            Ok(Some(id)) if self.capture_kind(&id) != DeviceKind::Bluetooth => {
                self.comms_mic_last_good = Some(id);
            }
            Ok(_) => {}
            Err(err) => self.logger.warn(&format!(
                "Failed reading the default communications microphone: {err:#}"
            )),
        }
    }

    /// Switches the communications microphone back when a Bluetooth device takes it on connect.
    fn handle_comms_mic_changed(&mut self, new_id: &str) {
        let captures = match list_devices(Dir::Capture, false) {
            Ok(list) => list,
            Err(err) => {
                self.logger
                    .warn(&format!("Failed to enumerate capture devices: {err:#}"));
                return;
            }
        };
        let name_of = |id: &str| {
            captures
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| id.to_string())
        };
        let last_good = self.comms_mic_last_good.clone();
        let last_good_active = last_good
            .as_deref()
            .is_some_and(|prev| captures.iter().any(|d| d.id == prev));
        let since_ms = self
            .last_device_change
            .map(|t| t.elapsed().as_millis() as u64);
        let decision = decide_comms_mic(
            new_id,
            self.capture_kind(new_id),
            last_good.as_deref(),
            last_good_active,
            self.config.guard_comms_mic,
            since_ms,
        );
        match decision {
            CommsMicDecision::Ignore => {}
            CommsMicDecision::Remember => {
                self.comms_mic_last_good = Some(new_id.to_string());
            }
            CommsMicDecision::Restore(prev) => {
                let taken_by = name_of(new_id);
                let prev_name = name_of(&prev);
                match set_default_endpoint(&prev, Role::Communications) {
                    Ok(()) => {
                        self.logger.info(&format!(
                            "Communications microphone taken by {taken_by} ({new_id}); switched back to {prev_name} ({prev})"
                        ));
                        self.push_notice(
                            NoticeKind::Info,
                            format!(
                                "Windows made {taken_by} the communications microphone when it connected. Switched back to {prev_name}."
                            ),
                            None,
                            None,
                        );
                    }
                    Err(err) => self.logger.warn(&format!(
                        "Failed switching the communications microphone back to {prev_name}: {err:#}"
                    )),
                }
            }
        }
    }

    fn refresh_devices(&mut self) {
        // Active and disabled endpoints: VB-CABLE stays "present" while it is hidden.
        let render_present = match list_present_devices(Dir::Render) {
            Ok(list) => list,
            Err(err) => {
                self.logger
                    .warn(&format!("Failed to enumerate render devices: {err:#}"));
                return;
            }
        };
        let capture_present = match list_present_devices(Dir::Capture) {
            Ok(list) => list,
            Err(err) => {
                self.logger
                    .warn(&format!("Failed to enumerate capture devices: {err:#}"));
                Vec::new()
            }
        };

        let render_candidates: Vec<(String, String)> = render_present
            .iter()
            .map(|d| (d.id.clone(), d.name.clone()))
            .collect();
        let capture_candidates: Vec<(String, String)> = capture_present
            .iter()
            .map(|d| (d.id.clone(), d.name.clone()))
            .collect();

        let cable_render = ar_engine::devices::select(&self.opts.cable_render_query, &render_candidates)
            .ok()
            .map(|idx| &render_present[idx]);
        let cable_capture =
            ar_engine::devices::select(&self.opts.cable_capture_query, &capture_candidates)
                .ok()
                .map(|idx| &capture_present[idx]);

        self.cable_render_id = cable_render.map(|d| d.id.clone());
        self.cable_render_name = cable_render.map(|d| d.name.clone());
        self.cable_capture_id = cable_capture.map(|d| d.id.clone());
        self.cable_capture_name = cable_capture.map(|d| d.name.clone());
        self.cable_active = cable_render.is_some_and(|d| d.state == DevState::Active)
            && cable_capture.is_some_and(|d| d.state == DevState::Active);

        self.cable_status =
            if self.cable_render_id.is_some() && self.cable_capture_id.is_some() {
                CableStatus::Ready
            } else {
                CableStatus::Missing
            };

        let mut cable_endpoints = Vec::new();
        for d in &render_present {
            if is_cable_render_device(
                &d.id,
                &d.name,
                self.cable_render_id.as_deref(),
                self.cable_render_name.as_deref(),
                self.cable_capture_name.as_deref(),
            ) {
                cable_endpoints.push(CableEndpoint {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    state: d.state,
                });
            }
        }
        for d in &capture_present {
            if is_cable_capture_device(&d.id, &d.name, self.cable_capture_id.as_deref()) {
                cable_endpoints.push(CableEndpoint {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    state: d.state,
                });
            }
        }
        self.cable_endpoints = cable_endpoints;

        let render_devs: Vec<_> = render_present
            .into_iter()
            .filter(|d| d.state == DevState::Active)
            .collect();

        if self.cable_status == CableStatus::Ready {
            self.notices
                .retain(|n| n.kind != NoticeKind::CableMissing);
        }

        let mut new_active = Vec::with_capacity(render_devs.len());
        let mut active_names: HashMap<String, String> = HashMap::with_capacity(render_devs.len());
        for d in render_devs {
            let (enumerator, form_factor) = self.win_guard.query_kind_properties(&d.id);
            let kind = derive_device_kind(enumerator.as_deref(), form_factor);
            self.cached_kinds.insert(d.id.clone(), kind);
            let is_cable = is_cable_render_device(
                &d.id,
                &d.name,
                self.cable_render_id.as_deref(),
                self.cable_render_name.as_deref(),
                self.cable_capture_name.as_deref(),
            );
            active_names.insert(d.id.clone(), d.name.clone());
            new_active.push(ActiveRenderInfo {
                id: d.id,
                name: d.name,
                kind,
                sample_rate: d.mix_format.map(|f| f.sample_rate),
                is_cable,
            });
        }
        self.active_render = new_active;

        // Refresh saved device friendly names and cached kinds while endpoints are visible.
        let mut name_updated = false;
        for saved in &mut self.config.devices {
            if let Some(new_name) = active_names.get(&saved.id) {
                if saved.name != *new_name && *new_name != saved.id {
                    saved.name = new_name.clone();
                    name_updated = true;
                }
            } else if !self.cached_kinds.contains_key(&saved.id) {
                let (enumerator, form_factor) = self.win_guard.query_kind_properties(&saved.id);
                let kind = derive_device_kind(enumerator.as_deref(), form_factor);
                if kind != DeviceKind::Other {
                    self.cached_kinds.insert(saved.id.clone(), kind);
                }
            }
        }
        if name_updated {
            self.mark_config_dirty();
        }

        // Refresh EndpointVolume handle for CABLE Input if missing or ID changed
        // (none while CABLE Input is disabled: its volume cannot be read then).
        let cable_render_live = self.cable_render_id.clone().filter(|cid| {
            self.cable_endpoints
                .iter()
                .any(|e| e.id == *cid && e.state == DevState::Active)
        });
        match &cable_render_live {
            Some(cid) => {
                let need_rebind = self
                    .master_ep
                    .as_ref()
                    .is_none_or(|(bound_id, _)| bound_id != cid);
                if need_rebind {
                    self.master_ep = find_device(Dir::Render, cid)
                        .ok()
                        .and_then(|dev| EndpointVolume::for_device(&dev).ok())
                        .map(|ep| (cid.clone(), ep));
                }
            }
            None => {
                self.master_ep = None;
            }
        }

        self.rebind_device_endpoints();
    }

    /// Binds Windows endpoint volume handles for saved, connected, non-CABLE devices and
    /// drops handles of devices that are gone or no longer saved.
    fn rebind_device_endpoints(&mut self) {
        let wanted: HashSet<String> = self
            .config
            .devices
            .iter()
            .filter(|d| {
                self.active_render
                    .iter()
                    .any(|a| a.id == d.id && !a.is_cable)
            })
            .map(|d| d.id.clone())
            .collect();

        let stale: Vec<String> = self
            .device_eps
            .keys()
            .filter(|id| !wanted.contains(*id))
            .cloned()
            .collect();
        for id in stale {
            self.device_eps.remove(&id);
            self.device_win_vol.remove(&id);
            self.sync_internal_volume(&id);
        }

        // Battery tracking follows the same set of saved, connected devices.
        self.battery_nodes.retain(|id, _| wanted.contains(id));
        self.device_battery.retain(|id, _| wanted.contains(id));
        let new_battery_ids: Vec<String> = wanted
            .iter()
            .filter(|id| !self.battery_nodes.contains_key(*id))
            .cloned()
            .collect();
        if !new_battery_ids.is_empty() {
            for id in new_battery_ids {
                self.battery_nodes.insert(id, None);
            }
            // Look for the new devices' battery soon, not 30 s from now.
            self.next_battery_poll = Instant::now();
        }

        for id in wanted {
            if self.device_eps.contains_key(&id) {
                continue;
            }
            match find_device(Dir::Render, &id).and_then(|dev| EndpointVolume::for_device(&dev)) {
                Ok(ep) => {
                    self.device_eps.insert(id.clone(), ep);
                    self.sync_internal_volume(&id);
                }
                Err(err) => {
                    self.logger.warn(&format!(
                        "No Windows volume control for {id}, using the app volume: {err:#}"
                    ));
                }
            }
        }
    }

    /// Reads the Windows volume of every bound device; drops handles that stop working.
    fn poll_device_volumes(&mut self) {
        let mut broken = Vec::new();
        for (id, ep) in &self.device_eps {
            match ep.scalar() {
                Ok(v) if v.is_finite() => {
                    let pct = normalize_zero_f32((v * 100.0).clamp(0.0, 100.0));
                    self.device_win_vol.insert(id.clone(), pct);
                }
                _ => broken.push(id.clone()),
            }
        }
        for id in broken {
            self.device_eps.remove(&id);
            self.device_win_vol.remove(&id);
            self.sync_internal_volume(&id);
        }
    }

    /// Re-reads battery levels; looks again for devices whose battery node was not found yet
    /// (Bluetooth nodes can appear a little after the audio endpoint).
    fn poll_batteries(&mut self) {
        let ids: Vec<String> = self.battery_nodes.keys().cloned().collect();
        for id in ids {
            let known = self.battery_nodes.get(&id).cloned().flatten();
            let node = match known {
                Some(n) => Some(n),
                None => {
                    let found = crate::battery::find_battery_node(&id);
                    if let Some(n) = &found {
                        self.logger
                            .info(&format!("Battery level found for {id} on {n}"));
                    }
                    self.battery_nodes.insert(id.clone(), found.clone());
                    found
                }
            };
            match node.as_deref().and_then(crate::battery::read_battery) {
                Some(pct) => {
                    self.device_battery.insert(id, pct);
                }
                None => {
                    self.device_battery.remove(&id);
                    // The node vanished or stopped reporting: search again next time.
                    if node.is_some() {
                        self.battery_nodes.insert(id, None);
                    }
                }
            }
        }
    }

    /// Internal (engine) volume for a device: 100% when Windows volume is in charge,
    /// otherwise the app's own saved volume as a fallback.
    fn internal_volume_pct(&self, device_id: &str) -> f32 {
        if self.device_eps.contains_key(device_id) {
            100.0
        } else {
            self.config
                .devices
                .iter()
                .find(|d| d.id == device_id)
                .map_or(100.0, |d| d.volume_pct)
        }
    }

    /// Pushes the current internal volume of a device to its engine output, if any.
    fn sync_internal_volume(&self, device_id: &str) {
        if let Some(out_id) = self.find_engine_output_id(device_id)
            && let Some(eng) = &self.engine
        {
            eng.set_output_volume_pct(out_id, self.internal_volume_pct(device_id));
        }
    }

    fn poll_master_volume(&mut self) {
        if self.cable_status != CableStatus::Ready {
            self.master_view = MasterView {
                volume_pct: 0.0,
                db: None,
                muted: false,
                available: false,
            };
            return;
        }

        let Some((cid, ep)) = &self.master_ep else {
            // CABLE Input hidden while off: show the volume it had before (read-only).
            let hint = self.config.cable_volume_hint.unwrap_or(CableVolumeHint {
                volume_pct: 0.0,
                muted: false,
            });
            self.master_view = MasterView {
                volume_pct: hint.volume_pct,
                db: None,
                muted: hint.muted,
                available: false,
            };
            return;
        };

        let read_res = (|| -> anyhow::Result<(f32, f32, bool)> {
            let scalar = ep.scalar()?;
            let db = ep.db()?;
            let muted = ep.mute()?;
            Ok((scalar, db, muted))
        })();

        let (scalar, raw_db, muted) = match read_res {
            Ok(v) => v,
            Err(_) => {
                let cid_clone = cid.clone();
                self.master_ep = None;
                if let Ok(dev) = find_device(Dir::Render, &cid_clone)
                    && let Ok(new_ep) = EndpointVolume::for_device(&dev)
                {
                    self.master_ep = Some((cid_clone, new_ep));
                }
                if self.master_ep.is_none() {
                    self.master_view.available = false;
                }
                return;
            }
        };

        let volume_pct = if scalar.is_finite() {
            normalize_zero_f32((scalar * 100.0).clamp(0.0, 100.0))
        } else {
            0.0
        };
        let db_opt = raw_db.is_finite().then(|| normalize_zero_f32(raw_db));

        self.master_view = MasterView {
            volume_pct,
            db: db_opt,
            muted,
            available: true,
        };

        let linear = if muted || !scalar.is_finite() || scalar <= 0.0 || !raw_db.is_finite() {
            0.0
        } else {
            10.0_f32.powf(raw_db / 20.0)
        };
        let engine_db = if muted {
            -120.0
        } else {
            db_opt.unwrap_or(-120.0)
        };

        let changed = self.last_engine_gain != Some((linear, engine_db));
        if changed {
            self.last_engine_gain = Some((linear, engine_db));
            if let Some(eng) = &self.engine {
                eng.set_master_gain(linear, Some(engine_db));
            }
        }
    }

    fn current_master_gain_pair(&self) -> (f32, Option<f32>) {
        if let Some((linear, db)) = self.last_engine_gain {
            (linear, Some(db))
        } else if !self.master_view.available {
            (1.0, None)
        } else if self.master_view.muted || self.master_view.volume_pct <= 0.0 {
            (0.0, Some(-120.0))
        } else if let Some(db) = self.master_view.db {
            (10.0_f32.powf(db / 20.0), Some(db))
        } else {
            (1.0, None)
        }
    }

    fn enable_router(&mut self) -> anyhow::Result<()> {
        if self.phase == Phase::On {
            return Ok(());
        }

        self.refresh_devices();
        self.poll_master_volume();

        // (a) Verify VB-CABLE pair is present.
        if self.cable_status != CableStatus::Ready {
            self.notices
                .retain(|n| n.kind != NoticeKind::CableMissing);
            self.push_notice(
                NoticeKind::CableMissing,
                MSG_CABLE_MISSING.to_string(),
                None,
                None,
            );
            self.logger.warn("Turn on aborted: VB-CABLE missing");
            anyhow::bail!(MSG_CABLE_MISSING);
        }

        let cable_render_id = self
            .cable_render_id
            .clone()
            .context("CABLE render device missing")?;
        let cable_capture_id = self
            .cable_capture_id
            .clone()
            .context("CABLE capture device missing")?;

        self.notices.retain(|n| {
            n.kind != NoticeKind::CableMissing
                && n.kind != NoticeKind::DefaultOnCable
                && n.message != MSG_CABLE_DISABLED
        });

        self.phase = Phase::Starting;
        self.anti_fight.reset();
        self.pending_default_restore = None;
        self.retry_states.clear();
        self.source_failures = 0;
        self.source_retry_at = None;
        self.source_healthy_since = None;
        self.publish_if_changed();

        // (b) Save Windows default render endpoints backup before switching.
        let mut created_backup = false;
        if self.opts.manage_default_device {
            if !backup_path(&self.opts.config_dir).exists() {
                let active_ids: HashSet<String> =
                    self.active_render.iter().map(|d| d.id.clone()).collect();
                let current_defaults = self.read_current_render_defaults();
                let entries = build_backup_entries(
                    &current_defaults,
                    &cable_render_id,
                    &self.config.devices,
                    &active_ids,
                );
                let backup = DefaultsBackup {
                    saved_unix_s: now_unix_s(),
                    entries,
                };
                if let Err(err) = save_backup_atomic(&self.opts.config_dir, &backup) {
                    self.phase = Phase::Off;
                    self.publish_if_changed();
                    return Err(err).context("failed to save default output backup");
                }
                created_backup = true;
                self.logger.info(&format!(
                    "Saved default output backup ({} role entries)",
                    backup.entries.len()
                ));
            }
        }

        // (b2) Turn CABLE Input and CABLE Output back on if they were hidden while off.
        if let Err(err) = self.show_cable_endpoints(false) {
            self.logger
                .error(&format!("Failed to turn VB-CABLE on: {err:#}"));
            if created_backup {
                let _ = remove_backup(&self.opts.config_dir);
            }
            if self.hides_cable_when_off() {
                self.hide_cable_endpoints();
            }
            self.phase = Phase::Off;
            self.publish_if_changed();
            return Err(err).context("failed to turn VB-CABLE on");
        }

        // (c) Start Engine with zero outputs, then reconcile desired outputs.
        let (init_gain, init_db) = self.current_master_gain_pair();
        let eng = match Engine::start(EngineConfig {
            source: SourceConfig::Cable {
                device_query: cable_capture_id,
            },
            outputs: Vec::new(),
            target_ms: ENGINE_TARGET_MS,
            buffer_ms: ENGINE_BUFFER_MS,
            no_drift_correction: false,
            silent: self.opts.silent,
            initial_master_gain: init_gain,
            initial_master_gain_db: init_db,
            drift: DriftConfig::default(),
        }) {
            Ok(e) => e,
            Err(err) => {
                self.logger
                    .error(&format!("Engine failed to start: {err:#}"));
                if created_backup {
                    let _ = remove_backup(&self.opts.config_dir);
                }
                if self.hides_cable_when_off() {
                    self.hide_cable_endpoints();
                }
                self.phase = Phase::Off;
                self.publish_if_changed();
                return Err(err).context("failed to start audio engine");
            }
        };

        self.engine = Some(eng);
        self.source_healthy_since = Some(Instant::now());
        self.reconcile_outputs();

        // (d) Set CABLE Input as default render output for all 3 roles.
        if self.opts.manage_default_device {
            if let Err(err) = self.set_all_render_defaults(&cable_render_id, "CABLE Input") {
                self.logger.error(&format!(
                    "Failed to switch Windows default to CABLE Input, rolling back: {err:#}"
                ));
                if let Some(e) = self.engine.take() {
                    let _ = e.shutdown();
                }
                let _ = self.restore_from_backup(false);
                if created_backup {
                    let _ = remove_backup(&self.opts.config_dir);
                }
                if self.hides_cable_when_off() {
                    self.hide_cable_endpoints();
                }
                self.retry_states.clear();
                self.phase = Phase::Off;
                self.publish_if_changed();
                return Err(err);
            }
        }

        self.phase = Phase::On;
        self.next_reconcile = Instant::now() + RECONCILE_INTERVAL;
        self.next_telemetry_log = Instant::now() + TELEMETRY_LOG_INTERVAL;
        self.logger.info("Listen Together enabled (Phase::On)");
        self.publish_if_changed();
        Ok(())
    }

    fn disable_router(&mut self) -> anyhow::Result<()> {
        if self.phase == Phase::Off {
            return Ok(());
        }

        self.phase = Phase::Stopping;
        self.metronome = false;
        self.pending_default_restore = None;
        self.source_retry_at = None;
        self.source_healthy_since = None;
        self.source_failures = 0;
        self.anti_fight.reset();
        self.retry_states.clear();

        if let Some(eng) = &self.engine {
            eng.stop_test_tone();
        }
        self.publish_if_changed();

        if let Some(eng) = self.engine.take() {
            if let Err(err) = eng.shutdown() {
                self.logger
                    .warn(&format!("Engine shutdown returned error: {err:#}"));
            }
        }

        self.refresh_devices();

        if self.opts.manage_default_device {
            if let Err(err) = self.restore_from_backup(false) {
                self.logger
                    .error(&format!("Failed to restore default outputs: {err:#}"));
                self.push_notice(
                    NoticeKind::Error,
                    format!("Could not fully restore your previous Windows default output: {err:#}"),
                    None,
                    None,
                );
            }
        }

        // Hide VB-CABLE after the previous output is back (Windows would pick a fallback
        // default by itself if CABLE Input were still the default).
        if self.hides_cable_when_off() {
            self.hide_cable_endpoints();
        }

        self.sync_default_on_cable_notice();
        self.phase = Phase::Off;
        self.logger.info("Listen Together disabled (Phase::Off)");
        self.publish_if_changed();
        Ok(())
    }

    /// While on, turns Listen Together off if CABLE Input or CABLE Output was disabled outside
    /// the app (Sound settings). Returns `true` if it did.
    fn stop_if_cable_disabled(&mut self) -> bool {
        if self.cable_status != CableStatus::Ready || self.cable_active {
            return false;
        }
        self.logger.warn(
            "VB-CABLE was disabled outside Audio Router while on; turning Listen Together off",
        );
        self.notices.retain(|n| n.message != MSG_CABLE_DISABLED);
        self.push_notice(NoticeKind::Error, MSG_CABLE_DISABLED.to_string(), None, None);
        let _ = self.disable_router();
        true
    }

    /// Whether VB-CABLE should be disabled while Listen Together is off. Never in uninstall
    /// mode, which hands VB-CABLE back to Windows.
    fn hides_cable_when_off(&self) -> bool {
        self.config.hide_cable_when_off && !self.opts.prepare_uninstall
    }

    /// Disables every enabled VB-CABLE endpoint (used while Listen Together is off), after
    /// remembering the CABLE Input volume so the Master control can still show it.
    fn hide_cable_endpoints(&mut self) {
        self.refresh_devices();
        self.poll_master_volume();
        if self.master_view.available {
            let hint = CableVolumeHint {
                volume_pct: self.master_view.volume_pct,
                muted: self.master_view.muted,
            };
            if self.config.cable_volume_hint != Some(hint) {
                self.config.cable_volume_hint = Some(hint);
                self.mark_config_dirty();
            }
        }

        let targets: Vec<(String, String)> = self
            .cable_endpoints
            .iter()
            .filter(|e| e.state == DevState::Active)
            .map(|e| (e.id.clone(), e.name.clone()))
            .collect();
        if targets.is_empty() {
            return;
        }

        // The volume handle stops working once CABLE Input is disabled.
        self.master_ep = None;
        let mut failed = Vec::new();
        for (id, name) in &targets {
            if let Err(err) = set_endpoint_visibility(id, false) {
                self.logger
                    .warn(&format!("Failed to disable {name} ({id}): {err:#}"));
                failed.push(name.clone());
            }
        }
        let hidden = targets.len() - failed.len();
        if hidden > 0 {
            self.logger.info(&format!(
                "Disabled {hidden} VB-CABLE endpoint(s) while Listen Together is off"
            ));
        }
        if !failed.is_empty() {
            self.push_notice(
                NoticeKind::Error,
                format!(
                    "Could not hide {} while Listen Together is off.",
                    failed.join(", ")
                ),
                None,
                None,
            );
        }
        self.refresh_devices();
        self.poll_master_volume();
    }

    /// Enables disabled VB-CABLE endpoints and waits until they are active. With `all` it
    /// also enables the ones the router never uses (CABLE In 16ch); otherwise only
    /// CABLE Input and CABLE Output.
    fn show_cable_endpoints(&mut self, all: bool) -> anyhow::Result<()> {
        self.refresh_devices();
        let targets: Vec<(String, String)> = self
            .cable_endpoints
            .iter()
            .filter(|e| e.state == DevState::Disabled)
            .filter(|e| {
                all || self.cable_render_id.as_deref() == Some(e.id.as_str())
                    || self.cable_capture_id.as_deref() == Some(e.id.as_str())
            })
            .map(|e| (e.id.clone(), e.name.clone()))
            .collect();
        if targets.is_empty() {
            return Ok(());
        }

        let started = Instant::now();
        for (id, name) in &targets {
            set_endpoint_visibility(id, true).with_context(|| format!("could not turn on {name}"))?;
        }
        for (id, name) in &targets {
            if wait_for_state(id, DevState::Active, CABLE_ENABLE_TIMEOUT)?.is_none() {
                anyhow::bail!(
                    "{name} did not turn on within {} s",
                    CABLE_ENABLE_TIMEOUT.as_secs()
                );
            }
        }
        self.logger.info(&format!(
            "Enabled {} VB-CABLE endpoint(s) in {:.0} ms",
            targets.len(),
            started.elapsed().as_secs_f64() * 1000.0
        ));
        self.refresh_devices();
        self.poll_master_volume();
        Ok(())
    }

    fn perform_shutdown(&mut self) -> anyhow::Result<()> {
        self.stop_all_standalone_tests();
        let res = self.disable_router();
        if self.config_dirty_at.is_some() {
            self.flush_config();
        }
        res
    }

    fn stop_all_standalone_tests(&mut self) {
        for (_, mut handle) in self.standalone_tests.drain() {
            handle.stop.store(true, Ordering::Release);
            if let Some(join) = handle.join.take() {
                let _ = join.join();
            }
        }
    }

    fn emergency_panic_cleanup(&mut self) {
        self.stop_all_standalone_tests();
        if let Some(eng) = self.engine.take() {
            let _ = eng.shutdown();
        }
        if self.opts.manage_default_device {
            self.refresh_devices();
            let _ = self.restore_from_backup(false);
        }
        if self.hides_cable_when_off() {
            self.hide_cable_endpoints();
        }
        if self.config_dirty_at.is_some() {
            self.flush_config();
        }
    }

    fn recover_from_crash_if_needed(&mut self) {
        if !backup_path(&self.opts.config_dir).exists() {
            return;
        }
        self.logger
            .warn("Found leftover default-backup.json on startup; attempting crash recovery");
        match self.restore_from_backup(true) {
            Ok(restored_any) => {
                if restored_any {
                    self.push_notice(NoticeKind::Recovered, MSG_RECOVERED.to_string(), None, None);
                }
            }
            Err(err) => {
                self.logger
                    .error(&format!("Crash recovery failed: {err:#}"));
                self.push_notice(
                    NoticeKind::Error,
                    format!("Audio Router could not restore your previous output after a crash: {err:#}"),
                    None,
                    None,
                );
            }
        }
    }

    /// Restores Windows default render roles from `default-backup.json`.
    /// Returns `Ok(true)` if at least one role was restored cleanly.
    fn restore_from_backup(&mut self, from_crash: bool) -> anyhow::Result<bool> {
        let backup = match load_backup(&self.opts.config_dir) {
            Ok(Some(b)) => b,
            Ok(None) => return Ok(false),
            Err(err) => {
                let unix_s = now_unix_s();
                let bad = quarantine_corrupt_backup(&self.opts.config_dir, unix_s)
                    .unwrap_or_else(|_| "corrupt".to_string());
                anyhow::bail!("corrupt default backup quarantined as {bad}: {err:#}");
            }
        };

        let active_ids: HashSet<String> =
            self.active_render.iter().map(|d| d.id.clone()).collect();
        let saved_connected: Vec<(String, String)> = self
            .config
            .devices
            .iter()
            .filter(|d| active_ids.contains(&d.id))
            .map(|d| (d.id.clone(), d.name.clone()))
            .collect();

        let mut all_verified = true;
        let mut restored_any = false;
        let mut errors = Vec::new();

        for entry in &backup.entries {
            let Some(target) = select_restore_target(
                entry,
                &active_ids,
                &saved_connected,
                self.cable_render_id.as_deref(),
            ) else {
                self.logger.warn(&format!(
                    "Backup device {} ({}) inactive and no saved connected fallback for {:?}; leaving default unchanged",
                    entry.name, entry.id, entry.role
                ));
                continue;
            };

            if let Err(err) = set_default_endpoint(&target.id, entry.role) {
                all_verified = false;
                errors.push(format!("{:?} -> {}: {err:#}", entry.role, target.name));
                continue;
            }

            match wait_for_default(
                Dir::Render,
                entry.role,
                &target.id,
                DEFAULT_VERIFY_TIMEOUT,
            ) {
                Ok(true) => {
                    restored_any = true;
                    let kind_note = if target.is_fallback {
                        "fallback"
                    } else if from_crash {
                        "crash-recovered"
                    } else {
                        "restored"
                    };
                    self.logger.info(&format!(
                        "Default {:?} {kind_note} -> {} ({})",
                        entry.role, target.name, target.id
                    ));
                }
                Ok(false) => {
                    all_verified = false;
                    errors.push(format!(
                        "{:?} -> {} verification timed out after 2s",
                        entry.role, target.name
                    ));
                }
                Err(err) => {
                    all_verified = false;
                    errors.push(format!(
                        "{:?} -> {} verify failed: {err:#}",
                        entry.role, target.name
                    ));
                }
            }
        }

        if all_verified {
            remove_backup(&self.opts.config_dir)?;
            Ok(restored_any)
        } else {
            anyhow::bail!(
                "failed to verify restored roles (backup kept): {}",
                errors.join("; ")
            );
        }
    }

    fn set_all_render_defaults(&mut self, device_id: &str, label: &str) -> anyhow::Result<()> {
        for role in [Role::Console, Role::Multimedia, Role::Communications] {
            set_default_endpoint(device_id, role)
                .with_context(|| format!("failed to set {role:?} default to {label}"))?;
            let ok = wait_for_default(Dir::Render, role, device_id, DEFAULT_VERIFY_TIMEOUT)?;
            if !ok {
                anyhow::bail!("timed out verifying {role:?} default switched to {label}");
            }
        }
        self.logger
            .info(&format!("Windows default render outputs set to {label} ({device_id})"));
        Ok(())
    }

    fn read_current_render_defaults(&self) -> Vec<(Role, Option<(String, String)>)> {
        let mut out = Vec::with_capacity(3);
        for role in [Role::Console, Role::Multimedia, Role::Communications] {
            let entry = default_device_id(Dir::Render, role)
                .ok()
                .flatten()
                .map(|id| {
                    let name = self
                        .active_render
                        .iter()
                        .find(|d| d.id == id)
                        .map(|d| d.name.clone())
                        .unwrap_or_else(|| id.clone());
                    (id, name)
                });
            out.push((role, entry));
        }
        out
    }

    fn handle_stolen_default_expired(&mut self, stolen_hint_id: Option<String>) {
        if self.phase != Phase::On || !self.opts.manage_default_device || self.anti_fight.is_tripped()
        {
            return;
        }
        let Some(cable_id) = self.cable_render_id.clone() else {
            return;
        };

        let mut stolen_id: Option<String> = None;
        for role in [Role::Console, Role::Multimedia, Role::Communications] {
            if let Ok(Some(cur)) = default_device_id(Dir::Render, role)
                && cur != cable_id
            {
                stolen_id = Some(cur);
                break;
            }
        }
        if stolen_id.is_none() {
            return;
        }

        let stolen_ref = stolen_id.or(stolen_hint_id);
        let stolen_name = stolen_ref
            .as_deref()
            .and_then(|id| {
                self.active_render
                    .iter()
                    .find(|d| d.id == id)
                    .map(|d| d.name.clone())
                    .or_else(|| {
                        self.config
                            .devices
                            .iter()
                            .find(|d| d.id == id)
                            .map(|d| d.name.clone())
                    })
            })
            .unwrap_or_else(|| "another device".to_string());

        let now_ms = self.now_ms();
        match self.anti_fight.record_stolen(now_ms) {
            AntiFightDecision::Restore => {
                if let Err(err) = self.set_all_render_defaults(&cable_id, "CABLE Input") {
                    self.logger
                        .error(&format!("Failed restoring default to CABLE Input: {err:#}"));
                    return;
                }
                let saved_stolen_id = stolen_ref
                    .as_deref()
                    .filter(|id| self.config.devices.iter().any(|d| d.id == *id))
                    .map(str::to_string);
                let msg = format!(
                    "Windows switched the default output to {stolen_name}. Audio Router set it back to CABLE Input."
                );
                self.push_notice(NoticeKind::DefaultRestored, msg, saved_stolen_id, None);
            }
            AntiFightDecision::TripAndStop => {
                self.logger
                    .warn("Default output changed >5 times in 30s; stopping automatic restore");
                self.push_notice(NoticeKind::Error, MSG_ANTI_FIGHT.to_string(), None, None);
            }
            AntiFightDecision::AlreadyTripped => {}
        }
    }

    fn sync_default_on_cable_notice(&mut self) {
        if self.phase != Phase::Off {
            self.notices
                .retain(|n| n.kind != NoticeKind::DefaultOnCable);
            return;
        }
        let Some(cable_id) = &self.cable_render_id else {
            self.notices
                .retain(|n| n.kind != NoticeKind::DefaultOnCable);
            return;
        };

        let is_on_cable = default_device_id(Dir::Render, Role::Multimedia)
            .ok()
            .flatten()
            .as_deref()
            == Some(cable_id.as_str());

        if !is_on_cable {
            self.notices
                .retain(|n| n.kind != NoticeKind::DefaultOnCable);
            return;
        }

        let active_map: HashMap<&str, &ActiveRenderInfo> = self
            .active_render
            .iter()
            .map(|a| (a.id.as_str(), a))
            .collect();
        let saved_connected: Vec<(String, String)> = self
            .config
            .devices
            .iter()
            .filter_map(|d| {
                active_map
                    .get(d.id.as_str())
                    .filter(|a| !a.is_cable)
                    .map(|a| (d.id.clone(), a.name.clone()))
            })
            .collect();
        let available = self.build_available_list();
        let action = pick_default_on_cable_action_target(&saved_connected, &available);
        let device_id = action
            .as_ref()
            .map(|a| &a.device_id)
            .filter(|id| self.config.devices.iter().any(|d| d.id == **id))
            .cloned();

        if let Some(existing) = self
            .notices
            .iter_mut()
            .find(|n| n.kind == NoticeKind::DefaultOnCable)
        {
            existing.device_id = device_id;
            existing.action = action;
        } else {
            self.push_notice(
                NoticeKind::DefaultOnCable,
                MSG_DEFAULT_ON_CABLE.to_string(),
                device_id,
                action,
            );
        }
    }

    fn tick_on_phase(&mut self) {
        if self.phase != Phase::On {
            return;
        }

        // Check if we are waiting to restart a failed source.
        if self.engine.is_none() {
            if let Some(retry_at) = self.source_retry_at
                && Instant::now() >= retry_at
            {
                self.try_restart_engine();
            }
            return;
        }

        let snap = self.engine.as_ref().unwrap().snapshot();
        if snap.stopped || snap.source_error.is_some() {
            self.handle_source_failure(snap.source_error);
            return;
        }

        if self.source_failures > 0
            && let Some(since) = self.source_healthy_since
            && since.elapsed().as_millis() as u64 >= SOURCE_RESET_RUNNING_MS
        {
            self.source_failures = 0;
        }

        self.sync_engine_test_tone_state(&snap);
        self.reconcile_outputs();
    }

    fn handle_source_failure(&mut self, source_error: Option<String>) {
        let err_desc = source_error.unwrap_or_else(|| "source stopped unexpectedly".to_string());
        self.logger
            .error(&format!("Audio source failed: {err_desc}"));
        self.metronome = false;
        self.source_healthy_since = None;

        if let Some(eng) = self.engine.take() {
            let _ = eng.shutdown();
        }

        self.refresh_devices();
        if self.stop_if_cable_disabled() {
            return;
        }
        if self.cable_status == CableStatus::Missing {
            self.logger
                .warn("VB-CABLE disappeared while running; turning Listen Together off");
            self.notices
                .retain(|n| n.kind != NoticeKind::CableMissing);
            self.push_notice(
                NoticeKind::CableMissing,
                MSG_CABLE_MISSING.to_string(),
                None,
                None,
            );
            let _ = self.disable_router();
            return;
        }

        self.source_failures = self.source_failures.saturating_add(1);
        let delay_ms = backoff_ms(self.source_failures);
        self.source_retry_at = Some(Instant::now() + Duration::from_millis(delay_ms));
        self.logger.info(&format!(
            "Scheduled engine restart attempt #{} in {} ms",
            self.source_failures, delay_ms
        ));
    }

    fn try_restart_engine(&mut self) {
        self.source_retry_at = None;
        self.refresh_devices();
        if self.stop_if_cable_disabled() {
            return;
        }
        if self.cable_status == CableStatus::Missing {
            self.notices
                .retain(|n| n.kind != NoticeKind::CableMissing);
            self.push_notice(
                NoticeKind::CableMissing,
                MSG_CABLE_MISSING.to_string(),
                None,
                None,
            );
            let _ = self.disable_router();
            return;
        }

        let Some(cable_capture_id) = self.cable_capture_id.clone() else {
            return;
        };
        let (init_gain, init_db) = self.current_master_gain_pair();
        match Engine::start(EngineConfig {
            source: SourceConfig::Cable {
                device_query: cable_capture_id,
            },
            outputs: Vec::new(),
            target_ms: ENGINE_TARGET_MS,
            buffer_ms: ENGINE_BUFFER_MS,
            no_drift_correction: false,
            silent: self.opts.silent,
            initial_master_gain: init_gain,
            initial_master_gain_db: init_db,
            drift: DriftConfig::default(),
        }) {
            Ok(eng) => {
                self.logger.info("Audio engine restarted successfully");
                self.engine = Some(eng);
                self.source_healthy_since = Some(Instant::now());
                self.retry_states.clear();
                self.reconcile_outputs();
            }
            Err(err) => {
                self.source_failures = self.source_failures.saturating_add(1);
                let delay_ms = backoff_ms(self.source_failures);
                self.source_retry_at = Some(Instant::now() + Duration::from_millis(delay_ms));
                self.logger.error(&format!(
                    "Engine restart failed (attempt #{}, retry in {} ms): {err:#}",
                    self.source_failures, delay_ms
                ));
            }
        }
    }

    fn reconcile_outputs(&mut self) {
        let Some(eng) = self.engine.as_ref() else {
            return;
        };
        let snap = eng.snapshot();
        if snap.stopped || snap.source_error.is_some() {
            return;
        }

        let active_set: HashSet<&str> = self
            .active_render
            .iter()
            .filter(|a| !a.is_cable)
            .map(|a| a.id.as_str())
            .collect();

        let desired: Vec<DesiredOutput> = self
            .config
            .devices
            .iter()
            .filter(|d| d.included && active_set.contains(d.id.as_str()))
            .map(|d| DesiredOutput {
                device_id: d.id.clone(),
                name: d.name.clone(),
                volume_pct: self.internal_volume_pct(&d.id),
                muted: d.muted,
                offset_ms: d.offset_ms,
                sound: profiles::effective_settings(&self.config, &d.sound),
            })
            .collect();

        let active_outputs: Vec<ActiveEngineOutput> = snap
            .outputs
            .iter()
            .map(|o| ActiveEngineOutput {
                output_id: o.id,
                device_id: o.device_id.clone(),
                state: o.state,
                error: o.error.clone(),
            })
            .collect();

        let now_ms = self.now_ms();
        let plan = reconcile(&ReconcileInput {
            now_ms,
            max_outputs: MAX_OUTPUTS,
            desired: &desired,
            active_outputs: &active_outputs,
            retry_states: &self.retry_states,
        });

        for dev_id in plan.mark_running {
            if let Some(r) = self.retry_states.get_mut(&dev_id) {
                r.running_since_ms = Some(now_ms);
            }
        }
        for dev_id in plan.reset_backoff {
            self.retry_states.remove(&dev_id);
        }
        for dev_id in plan.clear_retry {
            self.retry_states.remove(&dev_id);
        }

        for action in plan.actions {
            match action {
                ReconcileAction::Remove {
                    output_id,
                    device_id,
                } => {
                    if let Some(eng) = self.engine.as_ref() {
                        let _ = eng.remove_output(output_id);
                    }
                    self.logger
                        .info(&format!("Output removed from engine: {device_id}"));
                }
                ReconcileAction::RemoveFailed {
                    output_id,
                    device_id,
                    error,
                } => {
                    if let Some(eng) = self.engine.as_ref() {
                        let _ = eng.remove_output(output_id);
                    }
                    let msg = error.unwrap_or_else(|| "output stream failed".to_string());
                    let now_ms = self.now_ms();
                    let entry = self.retry_states.entry(device_id.clone()).or_default();
                    entry.record_failure(now_ms, msg.clone());
                    self.logger.error(&format!(
                        "Output failed ({device_id}, attempt #{}, retry in {} ms): {msg}",
                        entry.failures,
                        backoff_ms(entry.failures)
                    ));
                }
                ReconcileAction::Add(d) => {
                    let Some(eng) = self.engine.as_ref() else {
                        break;
                    };
                    let res = eng.add_output(OutputSpec {
                        query: d.device_id.clone(),
                        offset_ms: d.offset_ms,
                        vol_pct: d.volume_pct,
                        muted: d.muted,
                        sound: d.sound,
                    });
                    match res {
                        Ok(out_id) => {
                            if let Some(r) = self.retry_states.get_mut(&d.device_id) {
                                r.running_since_ms = None;
                            }
                            self.logger.info(&format!(
                                "Output added: {} ({}) as o{} (vol={:.0}%, offset={:.1}ms, muted={})",
                                d.name,
                                d.device_id,
                                out_id.0 + 1,
                                d.volume_pct,
                                d.offset_ms,
                                d.muted
                            ));
                        }
                        Err(err) => {
                            let msg = format!("{err:#}");
                            let now_ms = self.now_ms();
                            let entry = self.retry_states.entry(d.device_id.clone()).or_default();
                            entry.record_failure(now_ms, msg.clone());
                            self.logger.error(&format!(
                                "Output failed to open ({}, attempt #{}, retry in {} ms): {msg}",
                                d.name,
                                entry.failures,
                                backoff_ms(entry.failures)
                            ));
                        }
                    }
                }
            }
        }
    }

    fn sync_engine_test_tone_state(&mut self, snap: &EngineSnapshot) {
        self.metronome = snap.test_tone == Some(TestToneTarget::All);
    }

    fn add_device(&mut self, device_id: &str) -> anyhow::Result<()> {
        if self.config.devices.iter().any(|d| d.id == device_id) {
            anyhow::bail!("device is already saved");
        }
        self.refresh_devices();

        let dev = self
            .active_render
            .iter()
            .find(|d| d.id == device_id)
            .ok_or_else(|| anyhow::anyhow!("device is not active or not available"))?;

        if dev.is_cable {
            anyhow::bail!("cannot add VB-CABLE render endpoint as an output");
        }

        self.config.devices.push(SavedDevice {
            id: dev.id.clone(),
            name: dev.name.clone(),
            included: true,
            volume_pct: 100.0,
            offset_ms: 0.0,
            muted: false,
            sound: DeviceSound::default(),
        });
        let added_name = dev.name.clone();
        self.mark_config_dirty();
        self.rebind_device_endpoints();
        self.poll_device_volumes();
        self.logger
            .info(&format!("Device saved: {added_name} ({device_id})"));

        if self.phase == Phase::On {
            self.reconcile_outputs();
        } else if self.phase == Phase::Off {
            self.sync_default_on_cable_notice();
        }
        Ok(())
    }

    fn remove_device(&mut self, device_id: &str) -> anyhow::Result<()> {
        let Some(pos) = self.config.devices.iter().position(|d| d.id == device_id) else {
            anyhow::bail!("unknown saved device id {device_id}");
        };
        let removed = self.config.devices.remove(pos);
        self.retry_states.remove(device_id);

        if let Some(mut handle) = self.standalone_tests.remove(device_id) {
            handle.stop.store(true, Ordering::Release);
            if let Some(join) = handle.join.take() {
                let _ = join.join();
            }
        }

        if let Some(out_id) = self.find_engine_output_id(device_id)
            && let Some(eng) = &self.engine
        {
            let _ = eng.remove_output(out_id);
        }

        self.device_eps.remove(device_id);
        self.device_win_vol.remove(device_id);
        self.battery_nodes.remove(device_id);
        self.device_battery.remove(device_id);
        self.mark_config_dirty();
        self.logger
            .info(&format!("Device removed: {} ({})", removed.name, removed.id));

        if self.phase == Phase::On {
            self.reconcile_outputs();
        } else if self.phase == Phase::Off {
            self.sync_default_on_cable_notice();
        }
        Ok(())
    }

    fn set_device_included(&mut self, device_id: &str, included: bool) -> anyhow::Result<()> {
        let Some(dev) = self.config.devices.iter_mut().find(|d| d.id == device_id) else {
            anyhow::bail!("unknown saved device id {device_id}");
        };
        if dev.included == included {
            return Ok(());
        }
        dev.included = included;
        if !included {
            self.retry_states.remove(device_id);
        }
        self.mark_config_dirty();

        if self.phase == Phase::On {
            self.reconcile_outputs();
        }
        Ok(())
    }

    fn set_device_volume(&mut self, device_id: &str, pct: f32) {
        if !pct.is_finite() {
            return;
        }
        let clamped = pct.clamp(0.0, 100.0);
        if let Some(ep) = self.device_eps.get(device_id) {
            // Windows volume is in charge: it stays as set after the router or app stops.
            match ep.set_scalar(clamped / 100.0) {
                Ok(()) => {
                    self.device_win_vol
                        .insert(device_id.to_string(), normalize_zero_f32(clamped));
                }
                Err(err) => self.logger.warn(&format!(
                    "Failed setting Windows volume of {device_id}: {err:#}"
                )),
            }
            return;
        }
        if let Some(dev) = self.config.devices.iter_mut().find(|d| d.id == device_id) {
            dev.volume_pct = clamped;
            self.mark_config_dirty();
        }
        if let Some(out_id) = self.find_engine_output_id(device_id)
            && let Some(eng) = &self.engine
        {
            eng.set_output_volume_pct(out_id, clamped);
        }
    }

    fn set_device_muted(&mut self, device_id: &str, muted: bool) {
        if let Some(dev) = self.config.devices.iter_mut().find(|d| d.id == device_id) {
            dev.muted = muted;
            self.mark_config_dirty();
        }
        if let Some(out_id) = self.find_engine_output_id(device_id)
            && let Some(eng) = &self.engine
        {
            eng.set_output_muted(out_id, muted);
        }
    }

    fn set_device_offset(&mut self, device_id: &str, offset_ms: f64) {
        if !offset_ms.is_finite() {
            return;
        }
        let clamped = offset_ms.clamp(0.0, 1000.0);
        if let Some(dev) = self.config.devices.iter_mut().find(|d| d.id == device_id) {
            dev.offset_ms = clamped;
            self.mark_config_dirty();
        }
        if let Some(out_id) = self.find_engine_output_id(device_id)
            && let Some(eng) = &self.engine
        {
            eng.set_output_offset_ms(out_id, clamped);
        }
    }

    fn sync_all_engine_sounds(&self) {
        let Some(eng) = &self.engine else {
            return;
        };
        for dev in &self.config.devices {
            if let Some(out_id) = self.find_engine_output_id(&dev.id) {
                eng.set_output_sound(out_id, profiles::effective_settings(&self.config, &dev.sound));
            }
        }
    }

    fn set_device_sound(&mut self, device_id: &str, settings: SoundSettings) {
        if let Err(err) = profiles::set_device_sound(&mut self.config, device_id, settings) {
            self.logger
                .warn(&format!("Ignoring set_device_sound for {device_id}: {err:#}"));
            return;
        }
        self.mark_config_dirty();
        self.sync_all_engine_sounds();
    }

    fn apply_sound_profile(&mut self, device_id: &str, profile_id: &str) -> anyhow::Result<()> {
        profiles::apply_profile(&mut self.config, device_id, profile_id)?;
        self.mark_config_dirty();
        self.sync_all_engine_sounds();
        self.logger.info(&format!(
            "Sound profile {profile_id} applied to {device_id}"
        ));
        Ok(())
    }

    fn revert_device_sound(&mut self, device_id: &str) -> anyhow::Result<()> {
        profiles::revert_device(&mut self.config, device_id)?;
        self.mark_config_dirty();
        self.sync_all_engine_sounds();
        self.logger
            .info(&format!("Sound settings reverted for {device_id}"));
        Ok(())
    }

    fn reset_device_sound(&mut self, device_id: &str) -> anyhow::Result<()> {
        profiles::reset_device(&mut self.config, device_id)?;
        self.mark_config_dirty();
        self.sync_all_engine_sounds();
        self.logger
            .info(&format!("Sound settings reset to Flat for {device_id}"));
        Ok(())
    }

    fn save_device_sound_to_profile(&mut self, device_id: &str) -> anyhow::Result<()> {
        profiles::save_device_to_profile(&mut self.config, device_id)?;
        self.mark_config_dirty();
        self.sync_all_engine_sounds();
        self.logger
            .info(&format!("Saved sound settings from {device_id} to profile"));
        Ok(())
    }

    fn save_device_sound_as_profile(
        &mut self,
        device_id: &str,
        name: &str,
    ) -> anyhow::Result<String> {
        let id = profiles::save_device_as_profile(&mut self.config, device_id, name)?;
        self.mark_config_dirty();
        self.sync_all_engine_sounds();
        self.logger.info(&format!(
            "Saved sound profile '{name}' ({id}) from {device_id}"
        ));
        Ok(id)
    }

    fn rename_sound_profile(&mut self, profile_id: &str, name: &str) -> anyhow::Result<()> {
        profiles::rename_profile(&mut self.config, profile_id, name)?;
        self.mark_config_dirty();
        self.sync_all_engine_sounds();
        self.logger
            .info(&format!("Renamed sound profile {profile_id} to '{name}'"));
        Ok(())
    }

    fn duplicate_sound_profile(&mut self, profile_id: &str) -> anyhow::Result<String> {
        let new_id = profiles::duplicate_profile(&mut self.config, profile_id)?;
        self.mark_config_dirty();
        self.sync_all_engine_sounds();
        self.logger.info(&format!(
            "Duplicated sound profile {profile_id} as {new_id}"
        ));
        Ok(new_id)
    }

    fn delete_sound_profile(&mut self, profile_id: &str) -> anyhow::Result<()> {
        profiles::delete_profile(&mut self.config, profile_id)?;
        self.mark_config_dirty();
        self.sync_all_engine_sounds();
        self.logger
            .info(&format!("Deleted sound profile {profile_id}"));
        Ok(())
    }

    fn set_master_volume(&mut self, pct: f32) {
        if !pct.is_finite() {
            return;
        }
        let scalar = (pct.clamp(0.0, 100.0)) / 100.0;
        if let Some((_, ep)) = &self.master_ep
            && let Err(err) = ep.set_scalar(scalar)
        {
            self.logger
                .warn(&format!("Failed setting CABLE Input scalar volume: {err:#}"));
            return;
        }
        self.poll_master_volume();
    }

    fn set_master_muted(&mut self, muted: bool) {
        if let Some((_, ep)) = &self.master_ep
            && let Err(err) = ep.set_mute(muted)
        {
            self.logger
                .warn(&format!("Failed setting CABLE Input mute: {err:#}"));
            return;
        }
        self.poll_master_volume();
    }

    fn test_device(&mut self, device_id: &str) -> anyhow::Result<()> {
        let is_connected = self
            .active_render
            .iter()
            .find(|d| d.id == device_id)
            .ok_or_else(|| anyhow::anyhow!("device is disconnected"))?;
        if is_connected.is_cable {
            anyhow::bail!("cannot play test tone on VB-CABLE endpoint");
        }

        if self.is_device_testing(device_id) {
            anyhow::bail!("device is already running a test tone");
        }

        if self.phase == Phase::On
            && let Some(eng) = &self.engine
        {
            let snap = eng.snapshot();
            if let Some(out) = snap
                .outputs
                .iter()
                .find(|o| o.device_id == device_id && o.state == OutputState::Running)
            {
                eng.play_test_tone(
                    TestToneTarget::Output(out.id),
                    ToneKind::Beep,
                    TEST_TONE_LEVEL_DB,
                    Some(TEST_TONE_DURATION),
                )?;
                self.metronome = false;
                return Ok(());
            }
        }

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let id_bg = device_id.to_string();
        let tx_bg = self.event_tx.clone();
        let join = thread::Builder::new()
            .name("ar-test-tone".to_string())
            .spawn(move || {
                let result = play_on_device(
                    &id_bg,
                    ToneKind::Beep,
                    TEST_TONE_LEVEL_DB,
                    TEST_TONE_DURATION,
                    &stop_bg,
                );
                let _ = tx_bg.send(ServiceEvent::StandaloneTestDone {
                    device_id: id_bg,
                    result,
                });
            })
            .context("failed to spawn test tone thread")?;

        self.standalone_tests.insert(
            device_id.to_string(),
            StandaloneTestHandle {
                stop,
                join: Some(join),
            },
        );
        Ok(())
    }

    fn set_metronome(&mut self, on: bool) -> anyhow::Result<()> {
        if on {
            if self.phase != Phase::On {
                anyhow::bail!(MSG_METRONOME_OFF);
            }
            let eng = self
                .engine
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!(MSG_METRONOME_OFF))?;
            eng.play_test_tone(
                TestToneTarget::All,
                ToneKind::Click,
                METRONOME_LEVEL_DB,
                None,
            )?;
            self.metronome = true;
        } else {
            if let Some(eng) = &self.engine {
                eng.stop_test_tone();
            }
            self.metronome = false;
        }
        Ok(())
    }

    fn set_windows_default(&mut self, device_id: &str) -> anyhow::Result<()> {
        if self.phase != Phase::Off {
            anyhow::bail!("cannot change Windows default output while Listen Together is on");
        }
        if !self.opts.manage_default_device {
            anyhow::bail!("default device management is disabled");
        }
        self.refresh_devices();

        let dev = self
            .active_render
            .iter()
            .find(|d| d.id == device_id)
            .ok_or_else(|| anyhow::anyhow!("target device is not connected"))?;
        if dev.is_cable {
            anyhow::bail!("cannot set VB-CABLE as Windows default output");
        }
        let dev_name = dev.name.clone();

        self.set_all_render_defaults(device_id, &dev_name)?;
        self.notices
            .retain(|n| n.kind != NoticeKind::DefaultOnCable);
        Ok(())
    }

    fn find_engine_output_id(&self, device_id: &str) -> Option<OutputId> {
        let eng = self.engine.as_ref()?;
        eng.output_infos()
            .into_iter()
            .find(|o| o.device_id == device_id)
            .map(|o| o.id)
    }

    fn is_device_testing(&self, device_id: &str) -> bool {
        if self.standalone_tests.contains_key(device_id) {
            return true;
        }
        if let Some(eng) = &self.engine {
            let snap = eng.snapshot();
            if let Some(TestToneTarget::Output(out_id)) = snap.test_tone {
                return snap
                    .outputs
                    .iter()
                    .any(|o| o.id == out_id && o.device_id == device_id);
            }
        }
        false
    }

    fn mark_config_dirty(&mut self) {
        self.config_dirty_at = Some(Instant::now() + CONFIG_SAVE_DEBOUNCE);
    }

    fn flush_config(&mut self) {
        self.config_dirty_at = None;
        if let Err(err) = save_config(&self.opts.config_dir, &self.config) {
            self.logger
                .error(&format!("Failed to save config.json: {err:#}"));
        }
    }

    fn push_notice(
        &mut self,
        kind: NoticeKind,
        message: String,
        device_id: Option<String>,
        action: Option<NoticeAction>,
    ) {
        let id = self.next_notice_id;
        self.next_notice_id = self.next_notice_id.saturating_add(1);
        if self.notices.len() >= MAX_NOTICES {
            self.notices.remove(0);
        }
        self.logger.info(&format!("Notice [{kind:?}]: {message}"));
        self.notices.push(Notice {
            id,
            kind,
            message,
            at_unix_ms: now_unix_ms(),
            device_id,
            action,
        });
    }

    fn build_available_list(&self) -> Vec<AvailableDevice> {
        let saved_ids: HashSet<&str> = self.config.devices.iter().map(|d| d.id.as_str()).collect();
        let mut avail: Vec<AvailableDevice> = self
            .active_render
            .iter()
            .filter(|d| !d.is_cable && !saved_ids.contains(d.id.as_str()))
            .map(|d| AvailableDevice {
                id: d.id.clone(),
                name: d.name.clone(),
                kind: d.kind,
            })
            .collect();
        avail.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        avail
    }

    fn build_state(&self) -> RouterState {
        let mut active_map: HashMap<String, ActiveDeviceMeta> =
            HashMap::with_capacity(self.active_render.len());
        for a in &self.active_render {
            active_map.insert(
                a.id.clone(),
                ActiveDeviceMeta {
                    name: a.name.clone(),
                    kind: a.kind,
                    sample_rate: a.sample_rate,
                },
            );
        }

        let snap = self.engine.as_ref().map(|e| e.snapshot());
        let engine_active_list: Vec<ActiveEngineOutput> = snap
            .as_ref()
            .map(|s| {
                s.outputs
                    .iter()
                    .map(|o| ActiveEngineOutput {
                        output_id: o.id,
                        device_id: o.device_id.clone(),
                        state: o.state,
                        error: o.error.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut engine_outputs_map: HashMap<String, &ActiveEngineOutput> = HashMap::new();
        for o in &engine_active_list {
            engine_outputs_map.insert(o.device_id.clone(), o);
        }

        let mut testing_ids: HashSet<String> = self.standalone_tests.keys().cloned().collect();
        if let Some(s) = &snap
            && let Some(TestToneTarget::Output(out_id)) = s.test_tone
            && let Some(out) = s.outputs.iter().find(|o| o.id == out_id)
        {
            testing_ids.insert(out.device_id.clone());
        }

        let (mut devices, streaming, included) = compute_device_views_and_counters(
            self.phase,
            &self.config.devices,
            &self.config.profiles,
            &active_map,
            &self.cached_kinds,
            &engine_outputs_map,
            &self.retry_states,
            &testing_ids,
            self.now_ms(),
        );
        for view in &mut devices {
            if let Some(pct) = self.device_win_vol.get(&view.id) {
                view.volume_pct = *pct;
            }
            view.battery_pct = self.device_battery.get(&view.id).copied();
        }

        let metronome = snap
            .as_ref()
            .is_some_and(|s| s.test_tone == Some(TestToneTarget::All))
            && self.metronome;

        RouterState {
            phase: self.phase,
            cable: self.cable_status,
            streaming,
            included,
            master: self.master_view.clone(),
            metronome,
            devices,
            available: self.build_available_list(),
            notices: self.notices.clone(),
            guard_comms_mic: self.config.guard_comms_mic,
            hide_cable_when_off: self.config.hide_cable_when_off,
            profiles: profiles::profile_views(&self.config),
        }
    }

    fn publish_if_changed(&mut self) {
        let next = self.build_state();
        if next != self.current_state {
            self.current_state = next.clone();
            if let Ok(mut guard) = self.shared_state.lock() {
                *guard = next.clone();
            }
            (self.on_change)(&next);
        }
    }

    fn log_telemetry_line(&mut self) {
        let Some(eng) = &self.engine else {
            return;
        };
        let snap = eng.snapshot();
        let src_ppm = snap
            .src_clock_ppm
            .map(|v| format!("{v:+.2}"))
            .unwrap_or_else(|| "n/a".to_string());
        self.logger.info(&format!(
            "Telemetry source: clock_ppm={src_ppm} discontinuities={}",
            snap.src_discontinuities
        ));
        for out in &snap.outputs {
            let fill = out
                .filtered_fill_ms
                .map(|v| format!("{v:.2}ms"))
                .unwrap_or_else(|| "n/a".to_string());
            self.logger.info(&format!(
                "Telemetry output: name=\"{}\" state={:?} underruns={} overflows={} filtered_fill_ms={} corr_ppm={:+.2}",
                out.name, out.state, out.underruns, out.overflows, fill, out.corr_ppm
            ));
        }
    }
}
