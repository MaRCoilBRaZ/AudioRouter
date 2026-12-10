//! Dynamic multi-output "Listen Together" audio engine with adaptive drift correction.

pub mod drift;
pub mod dsp;
mod output;
mod registry;
pub mod sound;
mod source;
mod tone_mix;
mod watchdog;

pub use sound::{EQ_BANDS, EQ_FREQS_HZ, EQ_GAIN_LIMIT_DB, PREAMP_LIMIT_DB, SoundSettings};

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Context;
use ringbuf::HeapRb;
use ringbuf::traits::Split;

use crate::clock::qpc_seconds;
use crate::com;
use crate::devices::{Dir, MixFormat, find_device};
use crate::engine::drift::DriftConfig;
use crate::engine::output::{OutputOpenedInfo, OutputShared, OutputWorkerArgs, run_output_worker};
use crate::engine::registry::{OutputRegistry, TestToneTracker};
use crate::engine::source::{
    OutputProducer, SourceCmd, SourceShared, SourceWorkerKind, run_source_worker,
};
use crate::tone::ToneKind;

/// Maximum number of simultaneous output endpoints supported by the engine.
pub const MAX_OUTPUTS: usize = 10;

/// Maximum latency offset in milliseconds for each output delay line.
pub const MAX_OFFSET_MS: f64 = 1000.0;

const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
const REMOVE_FADEOUT_WAIT: Duration = Duration::from_millis(40);

/// Stable identifier assigned monotonically to each added output for the lifetime of an [`Engine`].
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct OutputId(pub u64);

/// Configuration for a single render output endpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputSpec {
    pub query: String,
    pub offset_ms: f64,
    pub vol_pct: f32,
    pub muted: bool,
    pub sound: SoundSettings,
}

/// Parses `--out "<Q>[,offset=<ms>][,vol=<pct>][,eq=<b0>:...:<b9>][,preamp=auto|<dB>][,balance=<-1..1>]"`
/// specifications (`muted` defaults to `false`).
pub fn parse_output_spec(raw: &str) -> anyhow::Result<OutputSpec> {
    let mut parts = raw.split(',');
    let query = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("output spec missing device query: {raw:?}"))?
        .to_string();

    let mut offset_ms: Option<f64> = None;
    let mut vol_pct: Option<f32> = None;
    let mut eq_bands: Option<[f32; EQ_BANDS]> = None;
    let mut preamp: Option<(bool, f32)> = None;
    let mut balance: Option<f32> = None;

    for token in parts {
        let token = token.trim();
        if token.is_empty() {
            anyhow::bail!("empty parameter in output spec {raw:?}");
        }
        let (key, val) = token.split_once('=').ok_or_else(|| {
            anyhow::anyhow!("expected key=value in output spec {raw:?}, got {token:?}")
        })?;
        let key = key.trim();
        let val = val.trim();
        match key {
            "offset" => {
                if offset_ms.is_some() {
                    anyhow::bail!("duplicate offset parameter in output spec {raw:?}");
                }
                let parsed: f64 = val
                    .parse()
                    .with_context(|| format!("invalid offset value {val:?} in {raw:?}"))?;
                if !parsed.is_finite() || !(0.0..=MAX_OFFSET_MS).contains(&parsed) {
                    anyhow::bail!(
                        "offset {parsed} ms out of valid range 0..={MAX_OFFSET_MS} in {raw:?}"
                    );
                }
                offset_ms = Some(parsed);
            }
            "vol" => {
                if vol_pct.is_some() {
                    anyhow::bail!("duplicate vol parameter in output spec {raw:?}");
                }
                let parsed: f32 = val
                    .parse()
                    .with_context(|| format!("invalid vol value {val:?} in {raw:?}"))?;
                if !parsed.is_finite() || !(0.0..=100.0).contains(&parsed) {
                    anyhow::bail!("vol {parsed}% out of valid range 0..=100 in {raw:?}");
                }
                vol_pct = Some(parsed);
            }
            "eq" => {
                if eq_bands.is_some() {
                    anyhow::bail!("duplicate eq parameter in output spec {raw:?}");
                }
                let raw_bands: Vec<&str> = val.split(':').collect();
                if raw_bands.len() != EQ_BANDS {
                    anyhow::bail!(
                        "eq requires exactly {EQ_BANDS} colon-separated dB values, got {} in {raw:?}",
                        raw_bands.len()
                    );
                }
                let mut bands = [0.0_f32; EQ_BANDS];
                for (idx, part) in raw_bands.iter().enumerate() {
                    let parsed: f32 = part.trim().parse().with_context(|| {
                        format!(
                            "invalid eq band {} value {:?} in {raw:?}",
                            idx + 1,
                            part.trim()
                        )
                    })?;
                    if !parsed.is_finite() {
                        anyhow::bail!(
                            "non-finite eq band {} value {parsed} in {raw:?}",
                            idx + 1
                        );
                    }
                    bands[idx] = parsed;
                }
                eq_bands = Some(bands);
            }
            "preamp" => {
                if preamp.is_some() {
                    anyhow::bail!("duplicate preamp parameter in output spec {raw:?}");
                }
                if val.eq_ignore_ascii_case("auto") {
                    preamp = Some((true, 0.0));
                } else {
                    let parsed: f32 = val
                        .parse()
                        .with_context(|| format!("invalid preamp value {val:?} in {raw:?}"))?;
                    if !parsed.is_finite() {
                        anyhow::bail!("non-finite preamp value {parsed} in {raw:?}");
                    }
                    preamp = Some((false, parsed));
                }
            }
            "balance" => {
                if balance.is_some() {
                    anyhow::bail!("duplicate balance parameter in output spec {raw:?}");
                }
                let parsed: f32 = val
                    .parse()
                    .with_context(|| format!("invalid balance value {val:?} in {raw:?}"))?;
                if !parsed.is_finite() {
                    anyhow::bail!("non-finite balance value {parsed} in {raw:?}");
                }
                balance = Some(parsed);
            }
            other => {
                anyhow::bail!("unknown parameter {other:?} in output spec {raw:?}");
            }
        }
    }

    let mut sound = SoundSettings::default();
    if let Some(bands) = eq_bands {
        sound.bands_db = bands;
    }
    if let Some((auto, db)) = preamp {
        sound.preamp_auto = auto;
        sound.preamp_db = db;
    }
    if let Some(bal) = balance {
        sound.balance = bal;
    }

    Ok(OutputSpec {
        query,
        offset_ms: offset_ms.unwrap_or(0.0),
        vol_pct: vol_pct.unwrap_or(100.0),
        muted: false,
        sound: sound.sanitized(),
    })
}

/// Extracts the inner text of the last balanced parenthesized group in a device friendly name.
///
/// Handles nested parentheses such as `"Altoparlanti (Realtek(R) Audio)"` -> `Some("Realtek(R) Audio")`.
pub fn last_parenthesized_group(name: &str) -> Option<&str> {
    let trimmed = name.trim_end();
    let close_idx = trimmed.rfind(')')?;
    let bytes = trimmed.as_bytes();
    let mut depth = 0usize;
    let mut idx = close_idx;
    loop {
        match bytes[idx] {
            b')' => depth += 1,
            b'(' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let inner = trimmed[idx + 1..close_idx].trim();
                    return (!inner.is_empty()).then_some(inner);
                }
            }
            _ => {}
        }
        if idx == 0 {
            return None;
        }
        idx -= 1;
    }
}

/// Refuses cable-source outputs whose last parenthesized suffix matches the capture source device.
pub fn check_feedback_guard(source_name: &str, output_name: &str) -> anyhow::Result<()> {
    if let (Some(src_tag), Some(out_tag)) = (
        last_parenthesized_group(source_name),
        last_parenthesized_group(output_name),
    ) && src_tag.eq_ignore_ascii_case(out_tag)
    {
        anyhow::bail!(
            "feedback guard refused output \"{output_name}\" because it shares \"({out_tag})\" with source \"{source_name}\""
        );
    }
    Ok(())
}

/// Lifecycle state of an active output stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum OutputState {
    Starting,
    Running,
    Failed,
}

/// Target selection for injected test tones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TestToneTarget {
    All,
    Output(OutputId),
}

/// Audio source configuration for [`Engine`].
#[derive(Debug, Clone)]
pub enum SourceConfig {
    Cable {
        device_query: String,
    },
    Tone {
        kind: ToneKind,
        level_db: f32,
        rate_ppm: f64,
    },
}

/// Complete configuration for starting [`Engine`].
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub source: SourceConfig,
    pub outputs: Vec<OutputSpec>,
    pub target_ms: f64,
    pub buffer_ms: u32,
    pub no_drift_correction: bool,
    pub silent: bool,
    pub initial_master_gain: f32,
    pub initial_master_gain_db: Option<f32>,
    pub drift: DriftConfig,
}

/// Static metadata for the active audio source.
#[derive(Debug, Clone)]
pub struct SourceInfo {
    pub description: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub is_cable: bool,
}

/// Static metadata for one opened output stream.
#[derive(Debug, Clone)]
pub struct OutputInfo {
    pub id: OutputId,
    pub device_id: String,
    pub name: String,
    pub format: MixFormat,
    pub buffer_frames: u32,
    pub initial_offset_ms: f64,
    pub initial_vol_pct: f32,
}

/// Live telemetry snapshot for one output stream.
#[derive(Debug, Clone)]
pub struct OutputSnapshot {
    pub id: OutputId,
    pub device_id: String,
    pub name: String,
    pub state: OutputState,
    pub offset_ms: f64,
    pub vol_pct: f32,
    pub muted: bool,
    pub sound: SoundSettings,
    pub fill_ms: Option<f64>,
    pub filtered_fill_ms: Option<f64>,
    pub corr_ppm: f64,
    pub clock_ppm: Option<f64>,
    pub underruns: u64,
    pub overflows: u64,
    pub failed: bool,
    pub error: Option<String>,
}

/// Live telemetry snapshot for the entire engine.
#[derive(Debug, Clone)]
pub struct EngineSnapshot {
    pub elapsed_s: f64,
    pub src_clock_ppm: Option<f64>,
    pub src_discontinuities: u64,
    pub master_gain_db: Option<f32>,
    pub source_error: Option<String>,
    pub stopped: bool,
    pub all_outputs_failed: bool,
    pub test_tone: Option<TestToneTarget>,
    pub outputs: Vec<OutputSnapshot>,
}

struct OutputEntry {
    info: OutputInfo,
    shared: Arc<OutputShared>,
    out_stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    removing: bool,
}

struct EngineControl {
    registry: OutputRegistry<OutputEntry>,
    test_tone: TestToneTracker,
}

struct ResolvedOutput {
    device_id: String,
    name: String,
    spec: OutputSpec,
}

/// Dynamic multi-output audio routing engine.
pub struct Engine {
    source_info: SourceInfo,
    src_shared: Arc<SourceShared>,
    cmd_tx: Mutex<mpsc::Sender<SourceCmd>>,
    control: Mutex<EngineControl>,
    buffer_ms: u32,
    no_drift_correction: bool,
    silent: bool,
    drift_cfg: DriftConfig,
    master_gain_bits: Arc<AtomicU32>,
    master_gain_db_bits: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    abort_now: Arc<AtomicBool>,
    start_qpc: f64,
    source_thread: Option<JoinHandle<()>>,
}

const _: () = {
    fn assert_send_sync<T: Send + Sync>() {}
    fn check() {
        assert_send_sync::<Engine>();
    }
    let _ = check;
};

impl Engine {
    /// Starts the audio source and opens any initial outputs (`0..=MAX_OUTPUTS`).
    pub fn start(cfg: EngineConfig) -> anyhow::Result<Self> {
        Self::start_with_stop(cfg, Arc::new(AtomicBool::new(false)))
    }

    /// Same as [`Engine::start`], using a caller-supplied stop flag (e.g. bound to `Ctrl+C`).
    pub fn start_with_stop(mut cfg: EngineConfig, stop: Arc<AtomicBool>) -> anyhow::Result<Self> {
        if cfg.outputs.len() > MAX_OUTPUTS {
            anyhow::bail!(
                "expected 0..={MAX_OUTPUTS} outputs, got {}",
                cfg.outputs.len()
            );
        }
        if !cfg.target_ms.is_finite() || cfg.target_ms <= 0.0 || cfg.target_ms > 1500.0 {
            anyhow::bail!("target-ms must be in (0, 1500], got {}", cfg.target_ms);
        }
        if cfg.buffer_ms > 500 {
            anyhow::bail!("buffer-ms must be <= 500, got {}", cfg.buffer_ms);
        }
        cfg.drift.target_ms = cfg.target_ms;

        com::init_mta()?;

        // 1. Resolve source and validate initial output list up front (all-or-nothing startup).
        let (src_device_id, src_desc, is_cable) = match &cfg.source {
            SourceConfig::Cable { device_query } => {
                let dev = find_device(Dir::Capture, device_query)?;
                let id = dev.get_id()?;
                let name = dev.get_friendlyname().unwrap_or_else(|_| device_query.clone());
                (Some(id), name, true)
            }
            SourceConfig::Tone {
                kind,
                level_db,
                rate_ppm,
            } => {
                if !level_db.is_finite() {
                    anyhow::bail!("tone source level_db must be finite");
                }
                if !rate_ppm.is_finite() {
                    anyhow::bail!("tone source rate_ppm must be finite");
                }
                if let ToneKind::Sine { freq_hz } = kind
                    && (!freq_hz.is_finite() || *freq_hz <= 0.0)
                {
                    anyhow::bail!("tone source sine frequency must be finite and > 0");
                }
                let kind_str = match kind {
                    ToneKind::Click => "click".to_string(),
                    ToneKind::Beep => "beep".to_string(),
                    ToneKind::Sine { freq_hz } => format!("sine {freq_hz:.0} Hz"),
                };
                let clamped_db = level_db.min(-6.0);
                let desc = format!("tone ({kind_str}, {clamped_db:.1} dBFS, {rate_ppm:+.1} ppm)");
                (None, desc, false)
            }
        };

        let mut resolved_outputs = Vec::with_capacity(cfg.outputs.len());
        let mut resolved_ids = Vec::with_capacity(cfg.outputs.len());
        for spec in &cfg.outputs {
            let dev = find_device(Dir::Render, &spec.query)?;
            let device_id = dev.get_id()?;
            let name = dev.get_friendlyname().unwrap_or_else(|_| spec.query.clone());
            if is_cable {
                check_feedback_guard(&src_desc, &name)?;
            }
            resolved_ids.push(device_id.clone());
            resolved_outputs.push(ResolvedOutput {
                device_id,
                name,
                spec: spec.clone(),
            });
        }
        OutputRegistry::<OutputEntry>::validate_initial_batch(&resolved_ids, MAX_OUTPUTS)?;

        // 2. Spawn the source worker and wait for the capture stream (if cable) to open.
        let src_shared = Arc::new(SourceShared::new());
        let abort_now = Arc::new(AtomicBool::new(false));
        let (cmd_tx, cmd_rx) = mpsc::channel();

        let (src_fmt, src_init_rx, src_worker_kind) = if let Some(dev_id) = src_device_id {
            let (tx, rx) = mpsc::sync_channel(1);
            (
                MixFormat {
                    sample_rate: 48_000,
                    channels: 2,
                    bits: 32,
                    float: true,
                },
                Some(rx),
                SourceWorkerKind::Cable {
                    device_id: dev_id,
                    buffer_ms: cfg.buffer_ms.max(20),
                    init_tx: tx,
                },
            )
        } else {
            let SourceConfig::Tone {
                kind,
                level_db,
                rate_ppm,
            } = cfg.source
            else {
                unreachable!();
            };
            (
                MixFormat {
                    sample_rate: 48_000,
                    channels: 2,
                    bits: 32,
                    float: true,
                },
                None,
                SourceWorkerKind::Tone {
                    kind,
                    fs: 48_000,
                    level_db,
                    rate_ppm,
                },
            )
        };

        let src_shared_bg = Arc::clone(&src_shared);
        let stop_bg = Arc::clone(&stop);
        let abort_bg = Arc::clone(&abort_now);
        let source_thread = thread::Builder::new()
            .name("ar-source".to_string())
            .spawn(move || {
                run_source_worker(src_worker_kind, cmd_rx, src_shared_bg, stop_bg, abort_bg);
            })
            .context("failed to spawn source thread")?;

        let actual_src_fmt = if let Some(rx) = src_init_rx {
            match wait_init_with_stop(&rx, &stop, OPEN_TIMEOUT) {
                Ok(Ok(fmt)) => fmt,
                Ok(Err(err)) => {
                    abort_now.store(true, Ordering::Release);
                    stop.store(true, Ordering::Release);
                    source_thread.thread().unpark();
                    let _ = source_thread.join();
                    anyhow::bail!("source \"{src_desc}\" failed to open: {err:#}");
                }
                Err(reason) => {
                    abort_now.store(true, Ordering::Release);
                    stop.store(true, Ordering::Release);
                    source_thread.thread().unpark();
                    let _ = source_thread.join();
                    anyhow::bail!("source \"{src_desc}\" failed during setup: {reason}");
                }
            }
        } else {
            src_fmt
        };

        let initial_master = if cfg.initial_master_gain.is_finite() {
            cfg.initial_master_gain.max(0.0)
        } else {
            0.0
        };
        let master_gain_bits = Arc::new(AtomicU32::new(initial_master.to_bits()));
        let master_gain_db_bits = Arc::new(AtomicU32::new(
            cfg.initial_master_gain_db.unwrap_or(f32::NAN).to_bits(),
        ));

        let engine = Self {
            source_info: SourceInfo {
                description: src_desc,
                sample_rate: actual_src_fmt.sample_rate,
                channels: actual_src_fmt.channels,
                is_cable,
            },
            src_shared,
            cmd_tx: Mutex::new(cmd_tx),
            control: Mutex::new(EngineControl {
                registry: OutputRegistry::new(MAX_OUTPUTS),
                test_tone: TestToneTracker::default(),
            }),
            buffer_ms: cfg.buffer_ms,
            no_drift_correction: cfg.no_drift_correction,
            silent: cfg.silent,
            drift_cfg: cfg.drift,
            master_gain_bits,
            master_gain_db_bits,
            stop,
            abort_now,
            start_qpc: qpc_seconds(),
            source_thread: Some(source_thread),
        };

        // 3. Open each initial output along the unified dynamic path; abort cleanly on any failure.
        for (idx, rout) in resolved_outputs.into_iter().enumerate() {
            if let Err(err) = engine.add_resolved_output(rout) {
                engine.abort_and_join();
                anyhow::bail!("initial output {} failed to open: {err:#}", idx + 1);
            }
        }

        Ok(engine)
    }

    /// Returns static metadata for the active audio source.
    pub fn source_info(&self) -> &SourceInfo {
        &self.source_info
    }

    /// Dynamically resolves, opens, and attaches a new render output while the engine is running.
    pub fn add_output(&self, spec: OutputSpec) -> anyhow::Result<OutputId> {
        if self.is_stopped() {
            anyhow::bail!("engine is stopped");
        }
        com::init_mta()?;
        let dev = find_device(Dir::Render, &spec.query)?;
        let device_id = dev.get_id()?;
        let name = dev.get_friendlyname().unwrap_or_else(|_| spec.query.clone());
        if self.source_info.is_cable {
            check_feedback_guard(&self.source_info.description, &name)?;
        }
        self.add_resolved_output(ResolvedOutput {
            device_id,
            name,
            spec,
        })
    }

    fn add_resolved_output(&self, rout: ResolvedOutput) -> anyhow::Result<OutputId> {
        let initial_offset_ms = if rout.spec.offset_ms.is_finite() {
            rout.spec.offset_ms.clamp(0.0, MAX_OFFSET_MS)
        } else {
            0.0
        };
        let initial_vol_pct = if rout.spec.vol_pct.is_finite() {
            rout.spec.vol_pct.clamp(0.0, 100.0)
        } else {
            100.0
        };

        let id = {
            let mut guard = self
                .control
                .lock()
                .map_err(|_| anyhow::anyhow!("engine control mutex poisoned"))?;
            if self.is_stopped() {
                anyhow::bail!("engine is stopped");
            }
            guard.registry.reserve(&rout.device_id, &rout.name)?
        };

        let fs = self.source_info.sample_rate;
        let ring_cap_samples = (fs as usize * 2) * 2;
        let rb = HeapRb::<f32>::new(ring_cap_samples);
        let (prod, cons) = rb.split();
        let master_gain = f32::from_bits(self.master_gain_bits.load(Ordering::Acquire));
        let shared = Arc::new(OutputShared::new(
            initial_offset_ms,
            initial_vol_pct,
            rout.spec.muted,
            master_gain,
            rout.spec.sound,
        ));
        let out_stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<anyhow::Result<OutputOpenedInfo>>(1);

        let worker_args = OutputWorkerArgs {
            device_id: rout.device_id.clone(),
            buffer_ms: self.buffer_ms,
            cons,
            src_fs: fs,
            drift_cfg: self.drift_cfg,
            no_drift_correction: self.no_drift_correction,
            silent: self.silent,
            src_shared: Arc::clone(&self.src_shared),
            shared: Arc::clone(&shared),
            init_tx: tx,
            out_stop: Arc::clone(&out_stop),
            stop: Arc::clone(&self.stop),
            abort_now: Arc::clone(&self.abort_now),
        };

        let handle = match thread::Builder::new()
            .name(format!("ar-out-{}", id.0))
            .spawn(move || run_output_worker(worker_args))
        {
            Ok(h) => h,
            Err(err) => {
                self.cancel_pending_id(id);
                return Err(err).context("failed to spawn output render thread");
            }
        };

        let opened = match wait_init_with_stop(&rx, &self.stop, OPEN_TIMEOUT) {
            Ok(Ok(info)) => info,
            Ok(Err(err)) => {
                out_stop.store(true, Ordering::Release);
                handle.thread().unpark();
                let _ = handle.join();
                self.cancel_pending_id(id);
                anyhow::bail!("output \"{}\" failed to open: {err:#}", rout.name);
            }
            Err(reason) => {
                out_stop.store(true, Ordering::Release);
                handle.thread().unpark();
                let _ = handle.join();
                self.cancel_pending_id(id);
                anyhow::bail!("output \"{}\" failed to open: {reason}", rout.name);
            }
        };

        let send_res = self.send_source_cmd(SourceCmd::AddOutput(OutputProducer {
            id,
            prod,
            shared: Arc::clone(&shared),
        }));
        if let Err(err) = send_res {
            out_stop.store(true, Ordering::Release);
            handle.thread().unpark();
            let _ = handle.join();
            self.cancel_pending_id(id);
            return Err(err);
        }

        let info = OutputInfo {
            id,
            device_id: rout.device_id,
            name: rout.name,
            format: opened.format,
            buffer_frames: opened.buffer_frames,
            initial_offset_ms,
            initial_vol_pct,
        };

        let mut guard = self
            .control
            .lock()
            .map_err(|_| anyhow::anyhow!("engine control mutex poisoned"))?;
        if self.stop.load(Ordering::Acquire) {
            guard.registry.cancel_pending(id);
            drop(guard);
            let _ = self.send_source_cmd(SourceCmd::RemoveOutput(id));
            out_stop.store(true, Ordering::Release);
            handle.thread().unpark();
            let _ = handle.join();
            anyhow::bail!("engine stopped while adding output");
        }

        // Refresh master gain under the control lock so concurrent `set_master_gain` is never missed.
        let latest_master = self.master_gain_bits.load(Ordering::Acquire);
        shared
            .master_gain_bits
            .store(latest_master, Ordering::Relaxed);

        guard.registry.commit_pending(
            id,
            OutputEntry {
                info,
                shared,
                out_stop,
                handle: Some(handle),
                removing: false,
            },
        )?;

        Ok(id)
    }

    fn cancel_pending_id(&self, id: OutputId) {
        if let Ok(mut guard) = self.control.lock() {
            guard.registry.cancel_pending(id);
        }
    }

    /// Smoothly fades out (if `Running`), stops, joins, and removes an output by [`OutputId`].
    pub fn remove_output(&self, id: OutputId) -> anyhow::Result<()> {
        let (shared, out_stop, thread, stop_tone) = {
            let mut guard = self
                .control
                .lock()
                .map_err(|_| anyhow::anyhow!("engine control mutex poisoned"))?;
            let entry = guard
                .registry
                .get_mut(id)
                .filter(|e| !e.removing)
                .ok_or_else(|| anyhow::anyhow!("unknown output id {}", id.0))?;
            entry.removing = true;
            let shared = Arc::clone(&entry.shared);
            let out_stop = Arc::clone(&entry.out_stop);
            let thread = entry.handle.as_ref().map(|h| h.thread().clone());
            let stop_tone = guard.test_tone.clear_if_target(id);
            (shared, out_stop, thread, stop_tone)
        };

        shared.fading_out.store(true, Ordering::Release);
        if stop_tone {
            let _ = self.send_source_cmd(SourceCmd::StopTestTone);
        }

        if shared.state() == OutputState::Running {
            let fade_end = qpc_seconds() + REMOVE_FADEOUT_WAIT.as_secs_f64();
            while shared.state() == OutputState::Running
                && !shared.exited.load(Ordering::Acquire)
                && qpc_seconds() < fade_end
            {
                thread::sleep(Duration::from_millis(5));
            }
        }

        shared.removed.store(true, Ordering::Release);
        let _ = self.send_source_cmd(SourceCmd::RemoveOutput(id));
        out_stop.store(true, Ordering::Release);
        if let Some(t) = thread {
            t.unpark();
        }

        let handle = {
            let mut guard = self
                .control
                .lock()
                .map_err(|_| anyhow::anyhow!("engine control mutex poisoned"))?;
            guard.registry.get_mut(id).and_then(|e| e.handle.take())
        };
        if let Some(h) = handle {
            let _ = h.join();
        }

        let mut guard = self
            .control
            .lock()
            .map_err(|_| anyhow::anyhow!("engine control mutex poisoned"))?;
        guard.registry.remove(id);
        Ok(())
    }

    /// Returns static metadata for all active outputs in insertion order.
    pub fn output_infos(&self) -> Vec<OutputInfo> {
        let Ok(guard) = self.control.lock() else {
            return Vec::new();
        };
        guard
            .registry
            .iter()
            .map(|(_, _, entry)| entry.info.clone())
            .collect()
    }

    /// Sets delay offset in milliseconds for `id`, returning `false` if `id` is unknown.
    pub fn set_output_offset_ms(&self, id: OutputId, offset_ms: f64) -> bool {
        let Ok(guard) = self.control.lock() else {
            return false;
        };
        let Some(entry) = guard.registry.get(id) else {
            return false;
        };
        if offset_ms.is_finite() {
            let clamped = offset_ms.clamp(0.0, MAX_OFFSET_MS);
            entry
                .shared
                .offset_ms_bits
                .store(clamped.to_bits(), Ordering::Relaxed);
        }
        true
    }

    /// Sets per-output volume percentage (`0..=100`) for `id`, returning `false` if `id` is unknown.
    pub fn set_output_volume_pct(&self, id: OutputId, pct: f32) -> bool {
        let Ok(guard) = self.control.lock() else {
            return false;
        };
        let Some(entry) = guard.registry.get(id) else {
            return false;
        };
        if pct.is_finite() {
            let clamped = pct.clamp(0.0, 100.0);
            entry
                .shared
                .vol_pct_bits
                .store(clamped.to_bits(), Ordering::Relaxed);
        }
        true
    }

    /// Sets mute state for `id`, returning `false` if `id` is unknown.
    pub fn set_output_muted(&self, id: OutputId, muted: bool) -> bool {
        let Ok(guard) = self.control.lock() else {
            return false;
        };
        let Some(entry) = guard.registry.get(id) else {
            return false;
        };
        entry.shared.muted.store(muted, Ordering::Relaxed);
        true
    }

    /// Sets per-output sound settings (EQ, preamp, balance) for `id`, returning `false` if `id` is unknown.
    pub fn set_output_sound(&self, id: OutputId, settings: SoundSettings) -> bool {
        let Ok(guard) = self.control.lock() else {
            return false;
        };
        let Some(entry) = guard.registry.get(id) else {
            return false;
        };
        entry.shared.set_sound(settings);
        true
    }

    /// Adjusts delay offset in milliseconds by `delta_ms`, returning the new clamped offset.
    pub fn adjust_output_offset_ms(&self, id: OutputId, delta_ms: f64) -> Option<f64> {
        let guard = self.control.lock().ok()?;
        let entry = guard.registry.get(id)?;
        let cur = f64::from_bits(entry.shared.offset_ms_bits.load(Ordering::Relaxed));
        let next = if delta_ms.is_finite() {
            (cur + delta_ms).clamp(0.0, MAX_OFFSET_MS)
        } else {
            cur
        };
        entry
            .shared
            .offset_ms_bits
            .store(next.to_bits(), Ordering::Relaxed);
        Some(next)
    }

    /// Adjusts per-output volume percentage by `delta_pct`, returning the new clamped volume.
    pub fn adjust_output_volume_pct(&self, id: OutputId, delta_pct: f32) -> Option<f32> {
        let guard = self.control.lock().ok()?;
        let entry = guard.registry.get(id)?;
        let cur = f32::from_bits(entry.shared.vol_pct_bits.load(Ordering::Relaxed));
        let next = if delta_pct.is_finite() {
            (cur + delta_pct).clamp(0.0, 100.0)
        } else {
            cur
        };
        entry
            .shared
            .vol_pct_bits
            .store(next.to_bits(), Ordering::Relaxed);
        Some(next)
    }

    /// Toggles mute state for `id`, returning the new mute state.
    pub fn toggle_output_mute(&self, id: OutputId) -> Option<bool> {
        let guard = self.control.lock().ok()?;
        let entry = guard.registry.get(id)?;
        let prev = entry.shared.muted.fetch_xor(true, Ordering::Relaxed);
        Some(!prev)
    }

    /// Updates the linear master gain (propagated immediately to all current and future outputs).
    pub fn set_master_gain(&self, linear_gain: f32, gain_db: Option<f32>) {
        let clamped = if linear_gain.is_finite() {
            linear_gain.max(0.0)
        } else {
            0.0
        };
        let bits = clamped.to_bits();
        self.master_gain_bits.store(bits, Ordering::Release);
        let db_val = gain_db.unwrap_or(f32::NAN);
        self.master_gain_db_bits
            .store(db_val.to_bits(), Ordering::Relaxed);

        if let Ok(guard) = self.control.lock() {
            for (_, _, entry) in guard.registry.iter() {
                entry.shared.master_gain_bits.store(bits, Ordering::Relaxed);
            }
        }
    }

    /// Injects (or replaces) a test tone summed onto the source audio stream.
    pub fn play_test_tone(
        &self,
        target: TestToneTarget,
        kind: ToneKind,
        level_db: f32,
        duration: Option<Duration>,
    ) -> anyhow::Result<()> {
        if !level_db.is_finite() {
            anyhow::bail!("test tone level_db must be finite, got {level_db}");
        }
        if let ToneKind::Sine { freq_hz } = kind
            && (!freq_hz.is_finite() || freq_hz <= 0.0)
        {
            anyhow::bail!("sine frequency must be finite and > 0 Hz, got {freq_hz}");
        }

        {
            let mut guard = self
                .control
                .lock()
                .map_err(|_| anyhow::anyhow!("engine control mutex poisoned"))?;
            if self.is_stopped() {
                anyhow::bail!("engine is stopped");
            }
            if let TestToneTarget::Output(id) = target
                && guard
                    .registry
                    .get(id)
                    .filter(|e| !e.removing)
                    .is_none()
            {
                anyhow::bail!("unknown output id {}", id.0);
            }

            if matches!(duration, Some(d) if d.is_zero()) {
                guard.test_tone.stop();
                drop(guard);
                self.send_source_cmd(SourceCmd::StopTestTone)?;
                return Ok(());
            }

            self.send_source_cmd(SourceCmd::PlayTestTone {
                target,
                kind,
                level_db,
                duration,
            })?;
            guard.test_tone.start(
                target,
                qpc_seconds(),
                duration.map(|d| d.as_secs_f64()),
            );
        }

        Ok(())
    }

    /// Stops any active injected test tone.
    pub fn stop_test_tone(&self) {
        if let Ok(mut guard) = self.control.lock() {
            guard.test_tone.stop();
        }
        let _ = self.send_source_cmd(SourceCmd::StopTestTone);
    }

    /// Returns a coherent telemetry snapshot of the engine and all active outputs in insertion order.
    pub fn snapshot(&self) -> EngineSnapshot {
        let now = qpc_seconds();
        let elapsed_s = (now - self.start_qpc).max(0.0);
        let db_raw = f32::from_bits(self.master_gain_db_bits.load(Ordering::Relaxed));
        let master_gain_db = db_raw.is_finite().then_some(db_raw);
        let source_error = self.src_shared.error();
        let stopped = self.is_stopped() || source_error.is_some();

        let (outputs, test_tone) = match self.control.lock() {
            Ok(mut guard) => {
                let test_tone = if stopped {
                    guard.test_tone.stop();
                    None
                } else {
                    guard.test_tone.active_at(now)
                };
                let outputs = guard
                    .registry
                    .iter()
                    .map(|(id, _, entry)| {
                        let s = &entry.shared;
                        let state = s.state();
                        let failed = state == OutputState::Failed;
                        let fill_raw = f64::from_bits(s.fill_ms_bits.load(Ordering::Relaxed));
                        let filt_raw =
                            f64::from_bits(s.filtered_fill_ms_bits.load(Ordering::Relaxed));
                        let clk_raw = f64::from_bits(s.clock_ppm_bits.load(Ordering::Relaxed));
                        OutputSnapshot {
                            id,
                            device_id: entry.info.device_id.clone(),
                            name: entry.info.name.clone(),
                            state,
                            offset_ms: f64::from_bits(s.offset_ms_bits.load(Ordering::Relaxed)),
                            vol_pct: f32::from_bits(s.vol_pct_bits.load(Ordering::Relaxed)),
                            muted: s.muted.load(Ordering::Relaxed),
                            sound: s.sound(),
                            fill_ms: (!failed && fill_raw.is_finite()).then_some(fill_raw),
                            filtered_fill_ms: (!failed && filt_raw.is_finite())
                                .then_some(filt_raw),
                            corr_ppm: f64::from_bits(s.corr_ppm_bits.load(Ordering::Relaxed)),
                            clock_ppm: clk_raw.is_finite().then_some(clk_raw),
                            underruns: s.underruns.load(Ordering::Relaxed),
                            overflows: s.overflows.load(Ordering::Relaxed),
                            failed,
                            error: if failed { s.error() } else { None },
                        }
                    })
                    .collect::<Vec<_>>();
                (outputs, test_tone)
            }
            Err(_) => (Vec::new(), None),
        };

        let all_outputs_failed = !outputs.is_empty() && outputs.iter().all(|o| o.failed);

        EngineSnapshot {
            elapsed_s,
            src_clock_ppm: self.src_shared.clock_ppm(),
            src_discontinuities: self.src_shared.discontinuities(),
            master_gain_db,
            source_error,
            stopped,
            all_outputs_failed,
            test_tone,
            outputs,
        }
    }

    /// Returns a clone of the shared stop flag.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// Requests a smooth parallel stop (running outputs fade to 0 together before exiting).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(guard) = self.control.lock() {
            for (_, _, entry) in guard.registry.iter() {
                entry.shared.fading_out.store(true, Ordering::Release);
                if let Some(h) = &entry.handle {
                    h.thread().unpark();
                }
            }
        }
        if let Some(h) = &self.source_thread {
            h.thread().unpark();
        }
    }

    /// Signals stop (with common fade-out), joins all worker threads, and returns the final snapshot.
    pub fn shutdown(mut self) -> anyhow::Result<EngineSnapshot> {
        self.stop();
        self.join_all_threads();
        Ok(self.snapshot())
    }

    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.src_shared.is_exited()
    }

    fn send_source_cmd(&self, cmd: SourceCmd) -> anyhow::Result<()> {
        let tx = self
            .cmd_tx
            .lock()
            .map_err(|_| anyhow::anyhow!("source command mutex poisoned"))?;
        tx.send(cmd)
            .map_err(|_| anyhow::anyhow!("source thread is not running"))
    }

    fn abort_and_join(mut self) {
        self.abort_now.store(true, Ordering::Release);
        self.stop.store(true, Ordering::Release);
        if let Ok(guard) = self.control.lock() {
            for (_, _, entry) in guard.registry.iter() {
                entry.out_stop.store(true, Ordering::Release);
                if let Some(h) = &entry.handle {
                    h.thread().unpark();
                }
            }
        }
        if let Some(h) = &self.source_thread {
            h.thread().unpark();
        }
        self.join_all_threads();
    }

    fn join_all_threads(&mut self) {
        let handles: Vec<JoinHandle<()>> = if let Ok(mut guard) = self.control.lock() {
            guard
                .registry
                .iter_mut()
                .filter_map(|(_, _, entry)| entry.handle.take())
                .collect()
        } else {
            Vec::new()
        };
        for h in handles {
            let _ = h.join();
        }
        if let Some(h) = self.source_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
        self.join_all_threads();
    }
}

fn wait_init_with_stop<T>(
    rx: &mpsc::Receiver<anyhow::Result<T>>,
    stop: &AtomicBool,
    timeout: Duration,
) -> Result<anyhow::Result<T>, String> {
    let deadline = qpc_seconds() + timeout.as_secs_f64();
    loop {
        if stop.load(Ordering::Acquire) {
            return Err("engine stopped during setup".to_string());
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(v) => return Ok(v),
            Err(RecvTimeoutError::Timeout) => {
                if qpc_seconds() >= deadline {
                    return Err(format!("timed out after {:.0} s", timeout.as_secs_f64()));
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err("worker exited unexpectedly during setup".to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rubato::audioadapter_buffers::direct::InterleavedSlice;
    use rubato::{
        Async, FixedAsync, Resampler, SincInterpolationParameters, SincInterpolationType,
        WindowFunction,
    };

    #[test]
    fn parse_output_name_only() {
        let spec = parse_output_spec("Realtek").unwrap();
        assert_eq!(spec.query, "Realtek");
        assert_eq!(spec.offset_ms, 0.0);
        assert_eq!(spec.vol_pct, 100.0);
        assert!(!spec.muted);
    }

    #[test]
    fn parse_output_offset_only() {
        let spec = parse_output_spec("Realtek,offset=120").unwrap();
        assert_eq!(spec.query, "Realtek");
        assert_eq!(spec.offset_ms, 120.0);
        assert_eq!(spec.vol_pct, 100.0);
        assert!(!spec.muted);
    }

    #[test]
    fn parse_output_vol_only() {
        let spec = parse_output_spec("Realtek,vol=80").unwrap();
        assert_eq!(spec.query, "Realtek");
        assert_eq!(spec.offset_ms, 0.0);
        assert_eq!(spec.vol_pct, 80.0);
        assert!(!spec.muted);
    }

    #[test]
    fn parse_output_both_any_order() {
        let a = parse_output_spec("Realtek,offset=120,vol=80").unwrap();
        let b = parse_output_spec("Realtek,vol=80,offset=120").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.offset_ms, 120.0);
        assert_eq!(a.vol_pct, 80.0);
        assert!(!a.muted);
    }

    #[test]
    fn parse_output_rejects_invalid_values() {
        assert!(parse_output_spec("").is_err());
        assert!(parse_output_spec(",offset=10").is_err());
        assert!(parse_output_spec("Realtek,").is_err());
        assert!(parse_output_spec("Realtek,offset=-1").is_err());
        assert!(parse_output_spec("Realtek,offset=1001").is_err());
        assert!(parse_output_spec("Realtek,offset=nan").is_err());
        assert!(parse_output_spec("Realtek,vol=-5").is_err());
        assert!(parse_output_spec("Realtek,vol=105").is_err());
        assert!(parse_output_spec("Realtek,vol=abc").is_err());
        assert!(parse_output_spec("Realtek,foo=1").is_err());
        assert!(parse_output_spec("Realtek,offset=10,offset=20").is_err());
    }

    #[test]
    fn parse_output_sound_defaults() {
        let spec = parse_output_spec("Realtek").unwrap();
        assert_eq!(spec.sound, SoundSettings::default());
    }

    #[test]
    fn parse_output_eq_ten_bands() {
        let spec =
            parse_output_spec("Realtek,eq=3:2:1:0:-1:-2:0:4.5:6:-3").unwrap();
        assert_eq!(
            spec.sound.bands_db,
            [3.0, 2.0, 1.0, 0.0, -1.0, -2.0, 0.0, 4.5, 6.0, -3.0]
        );
        assert!(spec.sound.preamp_auto);
        assert_eq!(spec.sound.balance, 0.0);
    }

    #[test]
    fn parse_output_preamp_auto_and_manual() {
        let auto_spec = parse_output_spec("Realtek,preamp=auto").unwrap();
        assert!(auto_spec.sound.preamp_auto);
        assert_eq!(auto_spec.sound.preamp_db, 0.0);

        let manual_spec = parse_output_spec("Realtek,preamp=-4.5").unwrap();
        assert!(!manual_spec.sound.preamp_auto);
        assert_eq!(manual_spec.sound.preamp_db, -4.5);
    }

    #[test]
    fn parse_output_balance() {
        let spec = parse_output_spec("Realtek,balance=-0.5").unwrap();
        assert_eq!(spec.sound.balance, -0.5);

        let clamped = parse_output_spec("Realtek,balance=2.5").unwrap();
        assert_eq!(clamped.sound.balance, 1.0);
    }

    #[test]
    fn parse_output_eq_rejects_nine_values() {
        let err = parse_output_spec("Realtek,eq=0:1:2:3:4:5:6:7:8").unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("10"), "unexpected error message: {msg}");
    }

    #[test]
    fn parse_output_sound_rejects_invalid_and_duplicates() {
        assert!(parse_output_spec("Realtek,eq=0:1:2:3:4:5:6:7:8:x").is_err());
        assert!(parse_output_spec("Realtek,eq=0:1:2:3:4:5:6:7:8:nan").is_err());
        assert!(parse_output_spec("Realtek,eq=0:0:0:0:0:0:0:0:0:0,eq=1:0:0:0:0:0:0:0:0:0").is_err());
        assert!(parse_output_spec("Realtek,preamp=nope").is_err());
        assert!(parse_output_spec("Realtek,preamp=nan").is_err());
        assert!(parse_output_spec("Realtek,preamp=auto,preamp=-3").is_err());
        assert!(parse_output_spec("Realtek,balance=left").is_err());
        assert!(parse_output_spec("Realtek,balance=inf").is_err());
        assert!(parse_output_spec("Realtek,balance=0.2,balance=0.4").is_err());
    }

    #[test]
    fn feedback_guard_refuses_vb_cable_loopback_accepts_realtek() {
        let src = "CABLE Output (VB-Audio Virtual Cable)";
        assert!(check_feedback_guard(src, "CABLE Input (VB-Audio Virtual Cable)").is_err());
        assert!(check_feedback_guard(src, "CABLE In 16ch (VB-Audio Virtual Cable)").is_err());
        assert!(check_feedback_guard(src, "Altoparlanti (Realtek(R) Audio)").is_ok());
    }

    #[test]
    fn adjustable_sinc_resampler_runs_at_44100_48000_192000() {
        let params = SincInterpolationParameters {
            sinc_len: 64,
            f_cutoff: None,
            oversampling_factor: 128,
            interpolation: SincInterpolationType::Cubic,
            window: WindowFunction::Blackman2,
        };
        for fd in [44_100u32, 48_000, 192_000] {
            let chunk_size = ((fd as f64 * 0.0025).round() as usize).clamp(64, 512);
            let mut r = Async::<f32>::new_sinc(
                fd as f64 / 48_000.0,
                1.01,
                &params,
                chunk_size,
                2,
                FixedAsync::Output,
            )
            .unwrap();
            r.as_adjustable()
                .unwrap()
                .set_resample_ratio_relative(1.0 - 300e-6, true)
                .unwrap();

            let needed_in = r.input_frames_next();
            let out_frames = r.output_frames_next();
            let input = vec![0.1_f32; needed_in * 2];
            let mut output = vec![0.0_f32; out_frames * 2];
            let in_ad = InterleavedSlice::new(&input, 2, needed_in).unwrap();
            let mut out_ad = InterleavedSlice::new_mut(&mut output, 2, out_frames).unwrap();
            let (in_used, out_prod) = r.process_into_buffer(&in_ad, &mut out_ad, None).unwrap();
            assert_eq!(in_used, needed_in);
            assert_eq!(out_prod, chunk_size);
        }
    }

    #[test]
    fn engine_starts_with_zero_outputs_and_handles_unknown_ids() {
        let engine = Engine::start(EngineConfig {
            source: SourceConfig::Tone {
                kind: ToneKind::Click,
                level_db: -20.0,
                rate_ppm: 0.0,
            },
            outputs: Vec::new(),
            target_ms: 40.0,
            buffer_ms: 20,
            no_drift_correction: false,
            silent: true,
            initial_master_gain: 1.0,
            initial_master_gain_db: None,
            drift: DriftConfig::default(),
        })
        .unwrap();

        assert!(engine.output_infos().is_empty());
        let snap = engine.snapshot();
        assert!(!snap.stopped);
        assert!(!snap.all_outputs_failed);
        assert_eq!(snap.test_tone, None);
        assert!(snap.outputs.is_empty());

        let unknown = OutputId(99);
        assert!(!engine.set_output_offset_ms(unknown, 10.0));
        assert!(!engine.set_output_volume_pct(unknown, 50.0));
        assert!(!engine.set_output_muted(unknown, true));
        assert!(!engine.set_output_sound(unknown, SoundSettings::default()));
        assert_eq!(engine.adjust_output_offset_ms(unknown, 5.0), None);
        assert_eq!(engine.adjust_output_volume_pct(unknown, 5.0), None);
        assert_eq!(engine.toggle_output_mute(unknown), None);
        assert!(engine.remove_output(unknown).is_err());
        assert!(
            engine
                .play_test_tone(TestToneTarget::Output(unknown), ToneKind::Beep, -18.0, None)
                .is_err()
        );

        engine
            .play_test_tone(TestToneTarget::All, ToneKind::Beep, -18.0, None)
            .unwrap();
        assert_eq!(engine.snapshot().test_tone, Some(TestToneTarget::All));
        engine.stop_test_tone();
        assert_eq!(engine.snapshot().test_tone, None);

        let final_snap = engine.shutdown().unwrap();
        assert!(final_snap.stopped);
        assert!(!final_snap.all_outputs_failed);
    }
}
