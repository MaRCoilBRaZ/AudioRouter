//! Multi-output "Listen Together" audio engine with adaptive drift correction.

pub mod drift;
pub mod dsp;
mod output;
mod source;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Context;
use ringbuf::HeapRb;
use ringbuf::traits::Split;

use crate::clock::qpc_seconds;
use crate::com;
use crate::devices::{Dir, MixFormat, find_device};
use crate::engine::drift::DriftConfig;
use crate::engine::output::{OutputShared, OutputWorkerArgs, run_output_worker};
use crate::engine::source::{OutputProducer, SourceShared, SourceWorkerKind, run_source_worker};
use crate::tone::ToneKind;

/// Maximum number of simultaneous output endpoints supported by the engine.
pub const MAX_OUTPUTS: usize = 10;

/// Maximum latency offset in milliseconds for each output delay line.
pub const MAX_OFFSET_MS: f64 = 1000.0;

/// Parsed configuration for a single render output endpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputSpec {
    pub query: String,
    pub offset_ms: f64,
    pub vol_pct: f32,
}

/// Parses `--out "<Q>[,offset=<ms>][,vol=<pct>]"` specifications.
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
            other => {
                anyhow::bail!("unknown parameter {other:?} in output spec {raw:?}");
            }
        }
    }

    Ok(OutputSpec {
        query,
        offset_ms: offset_ms.unwrap_or(0.0),
        vol_pct: vol_pct.unwrap_or(100.0),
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
    pub index: usize,
    pub name: String,
    pub format: MixFormat,
    pub buffer_frames: u32,
    pub initial_offset_ms: f64,
    pub initial_vol_pct: f32,
}

/// Live telemetry snapshot for one output stream.
#[derive(Debug, Clone)]
pub struct OutputSnapshot {
    pub index: usize,
    pub offset_ms: f64,
    pub vol_pct: f32,
    pub muted: bool,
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
    pub all_outputs_failed: bool,
    pub outputs: Vec<OutputSnapshot>,
}

/// Running multi-output audio routing engine.
pub struct Engine {
    source_info: SourceInfo,
    output_infos: Vec<OutputInfo>,
    src_shared: Arc<SourceShared>,
    out_shared: Vec<Arc<OutputShared>>,
    master_gain_db_bits: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    start_qpc: f64,
    source_thread: Option<JoinHandle<()>>,
    output_threads: Vec<JoinHandle<()>>,
}

struct ResolvedOutput {
    id: String,
    name: String,
    spec: OutputSpec,
}

impl Engine {
    /// Opens all endpoints, starts the source, waits for `target_ms` prefill, and starts all outputs.
    pub fn start(cfg: EngineConfig) -> anyhow::Result<Self> {
        Self::start_with_stop(cfg, Arc::new(AtomicBool::new(false)))
    }

    /// Same as [`Engine::start`], using a caller-supplied stop flag (e.g. bound to `Ctrl+C`).
    pub fn start_with_stop(mut cfg: EngineConfig, stop: Arc<AtomicBool>) -> anyhow::Result<Self> {
        if cfg.outputs.is_empty() || cfg.outputs.len() > MAX_OUTPUTS {
            anyhow::bail!(
                "expected 1..={MAX_OUTPUTS} outputs, got {}",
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

        // 1. Resolve source and output endpoints first and run the feedback guard before opening streams.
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
        for spec in &cfg.outputs {
            let dev = find_device(Dir::Render, &spec.query)?;
            let id = dev.get_id()?;
            let name = dev.get_friendlyname().unwrap_or_else(|_| spec.query.clone());
            if is_cable {
                check_feedback_guard(&src_desc, &name)?;
            }
            resolved_outputs.push(ResolvedOutput {
                id,
                name,
                spec: spec.clone(),
            });
        }

        // 2. Query/open the capture format if cable so rings match source sample rate Fs.
        let src_shared = Arc::new(SourceShared::new());
        let src_start_gate = Arc::new(AtomicBool::new(false));
        let out_start_gate = Arc::new(AtomicBool::new(false));
        let master_gain_db_bits = Arc::new(AtomicU32::new(
            cfg.initial_master_gain_db.unwrap_or(f32::NAN).to_bits(),
        ));

        let (src_fmt, src_init_rx, src_worker_kind_template) = if let Some(dev_id) = src_device_id {
            let dev = find_device(Dir::Capture, &dev_id)?;
            let client = dev.get_iaudioclient()?;
            let wf = client.get_mixformat()?;
            let fs = wf.get_samplespersec();
            let ch = wf.get_nchannels();
            let (tx, rx) = mpsc::sync_channel(1);
            (
                MixFormat {
                    sample_rate: fs,
                    channels: ch,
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

        let fs = src_fmt.sample_rate;
        let ring_cap_samples = (fs as usize * 2) * 2;
        let mut producers = Vec::with_capacity(resolved_outputs.len());
        let mut out_shared = Vec::with_capacity(resolved_outputs.len());
        let mut output_threads = Vec::with_capacity(resolved_outputs.len());
        let mut out_init_rxs = Vec::with_capacity(resolved_outputs.len());
        let main_thread = thread::current();

        // 3. Spawn output threads to open all render streams and pre-allocate buffers on their own MTA threads.
        for (idx, rout) in resolved_outputs.iter().enumerate() {
            let rb = HeapRb::<f32>::new(ring_cap_samples);
            let (prod, cons) = rb.split();
            let shared = Arc::new(OutputShared::new(
                rout.spec.offset_ms,
                rout.spec.vol_pct,
                cfg.initial_master_gain,
            ));
            producers.push(OutputProducer {
                prod,
                shared: Arc::clone(&shared),
            });
            out_shared.push(Arc::clone(&shared));

            let (tx, rx) = mpsc::sync_channel(1);
            out_init_rxs.push(rx);

            let worker_args = OutputWorkerArgs {
                device_id: rout.id.clone(),
                buffer_ms: cfg.buffer_ms,
                cons,
                src_fs: fs,
                drift_cfg: cfg.drift,
                no_drift_correction: cfg.no_drift_correction,
                silent: cfg.silent,
                src_shared: Arc::clone(&src_shared),
                shared,
                init_tx: tx,
                start_gate: Arc::clone(&out_start_gate),
                stop: Arc::clone(&stop),
                main_thread: main_thread.clone(),
            };
            let handle = thread::Builder::new()
                .name(format!("ar-out-{}", idx + 1))
                .spawn(move || run_output_worker(worker_args))
                .context("failed to spawn output render thread")?;
            output_threads.push(handle);
        }

        let mut output_infos = Vec::with_capacity(resolved_outputs.len());
        for (idx, (rx, rout)) in out_init_rxs.into_iter().zip(resolved_outputs.iter()).enumerate() {
            match rx.recv() {
                Ok(Ok(opened)) => {
                    output_infos.push(OutputInfo {
                        index: idx,
                        name: rout.name.clone(),
                        format: opened.format,
                        buffer_frames: opened.buffer_frames,
                        initial_offset_ms: rout.spec.offset_ms,
                        initial_vol_pct: rout.spec.vol_pct,
                    });
                }
                Ok(Err(err)) => {
                    stop.store(true, Ordering::Release);
                    for h in &output_threads {
                        h.thread().unpark();
                    }
                    for h in output_threads {
                        let _ = h.join();
                    }
                    anyhow::bail!("output {} ({}) failed to open: {err:#}", idx + 1, rout.name);
                }
                Err(_) => {
                    stop.store(true, Ordering::Release);
                    for h in &output_threads {
                        h.thread().unpark();
                    }
                    for h in output_threads {
                        let _ = h.join();
                    }
                    anyhow::bail!(
                        "output {} ({}) exited unexpectedly during setup",
                        idx + 1,
                        rout.name
                    );
                }
            }
        }

        while !out_shared.iter().all(|s| s.ready.load(Ordering::Acquire)) {
            thread::park_timeout(Duration::from_millis(5));
        }

        // 4. Spawn source thread and wait for its stream to open (if cable), then release it.
        let src_shared_bg = Arc::clone(&src_shared);
        let src_gate_bg = Arc::clone(&src_start_gate);
        let stop_bg = Arc::clone(&stop);
        let source_thread = thread::Builder::new()
            .name("ar-source".to_string())
            .spawn(move || {
                run_source_worker(
                    src_worker_kind_template,
                    producers,
                    src_shared_bg,
                    src_gate_bg,
                    stop_bg,
                );
            })
            .context("failed to spawn source thread")?;

        let actual_src_fmt = if let Some(rx) = src_init_rx {
            match rx.recv() {
                Ok(Ok(fmt)) => fmt,
                Ok(Err(err)) => {
                    stop.store(true, Ordering::Release);
                    source_thread.thread().unpark();
                    for h in &output_threads {
                        h.thread().unpark();
                    }
                    let _ = source_thread.join();
                    for h in output_threads {
                        let _ = h.join();
                    }
                    anyhow::bail!("source \"{src_desc}\" failed to open: {err:#}");
                }
                Err(_) => {
                    stop.store(true, Ordering::Release);
                    source_thread.thread().unpark();
                    for h in &output_threads {
                        h.thread().unpark();
                    }
                    let _ = source_thread.join();
                    for h in output_threads {
                        let _ = h.join();
                    }
                    anyhow::bail!("source \"{src_desc}\" exited unexpectedly during setup");
                }
            }
        } else {
            src_fmt
        };

        // All streams are now open: start the source and wait until each ring holds target_ms.
        src_start_gate.store(true, Ordering::Release);
        source_thread.thread().unpark();

        let target_frames = ((cfg.target_ms / 1000.0) * f64::from(fs)).ceil().max(1.0) as u64;
        let prefill_deadline = qpc_seconds() + 5.0;
        while src_shared.total_pushed() < target_frames {
            if let Some(err) = src_shared.error() {
                stop.store(true, Ordering::Release);
                for h in &output_threads {
                    h.thread().unpark();
                }
                let _ = source_thread.join();
                for h in output_threads {
                    let _ = h.join();
                }
                anyhow::bail!("source failed during prefill: {err}");
            }
            if stop.load(Ordering::Acquire) || qpc_seconds() > prefill_deadline {
                stop.store(true, Ordering::Release);
                for h in &output_threads {
                    h.thread().unpark();
                }
                let _ = source_thread.join();
                for h in output_threads {
                    let _ = h.join();
                }
                anyhow::bail!("timed out waiting for source prefill ({target_frames} frames)");
            }
            thread::sleep(Duration::from_millis(1));
        }

        // 5. Release all output threads simultaneously to prefill WASAPI silence and start streams.
        let start_qpc = qpc_seconds();
        out_start_gate.store(true, Ordering::Release);
        for h in &output_threads {
            h.thread().unpark();
        }

        Ok(Self {
            source_info: SourceInfo {
                description: src_desc,
                sample_rate: actual_src_fmt.sample_rate,
                channels: actual_src_fmt.channels,
                is_cable,
            },
            output_infos,
            src_shared,
            out_shared,
            master_gain_db_bits,
            stop,
            start_qpc,
            source_thread: Some(source_thread),
            output_threads,
        })
    }

    pub fn source_info(&self) -> &SourceInfo {
        &self.source_info
    }

    pub fn output_infos(&self) -> &[OutputInfo] {
        &self.output_infos
    }

    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = &self.source_thread {
            h.thread().unpark();
        }
        for h in &self.output_threads {
            h.thread().unpark();
        }
    }

    pub fn set_master_gain(&self, linear_gain: f32, gain_db: Option<f32>) {
        let clamped = if linear_gain.is_finite() {
            linear_gain.max(0.0)
        } else {
            0.0
        };
        let bits = clamped.to_bits();
        for s in &self.out_shared {
            s.master_gain_bits.store(bits, Ordering::Relaxed);
        }
        let db_val = gain_db.unwrap_or(f32::NAN);
        self.master_gain_db_bits
            .store(db_val.to_bits(), Ordering::Relaxed);
    }

    pub fn set_output_offset_ms(&self, idx: usize, offset_ms: f64) {
        if let Some(s) = self.out_shared.get(idx) {
            let clamped = offset_ms.clamp(0.0, MAX_OFFSET_MS);
            s.offset_ms_bits.store(clamped.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn adjust_output_offset_ms(&self, idx: usize, delta_ms: f64) -> Option<f64> {
        let s = self.out_shared.get(idx)?;
        let cur = f64::from_bits(s.offset_ms_bits.load(Ordering::Relaxed));
        let next = (cur + delta_ms).clamp(0.0, MAX_OFFSET_MS);
        s.offset_ms_bits.store(next.to_bits(), Ordering::Relaxed);
        Some(next)
    }

    pub fn adjust_output_volume_pct(&self, idx: usize, delta_pct: f32) -> Option<f32> {
        let s = self.out_shared.get(idx)?;
        let cur = f32::from_bits(s.vol_pct_bits.load(Ordering::Relaxed));
        let next = (cur + delta_pct).clamp(0.0, 100.0);
        s.vol_pct_bits.store(next.to_bits(), Ordering::Relaxed);
        Some(next)
    }

    pub fn toggle_output_mute(&self, idx: usize) -> Option<bool> {
        let s = self.out_shared.get(idx)?;
        let prev = s.muted.fetch_xor(true, Ordering::Relaxed);
        Some(!prev)
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let elapsed_s = (qpc_seconds() - self.start_qpc).max(0.0);
        let db_raw = f32::from_bits(self.master_gain_db_bits.load(Ordering::Relaxed));
        let master_gain_db = db_raw.is_finite().then_some(db_raw);

        let outputs: Vec<OutputSnapshot> = self
            .out_shared
            .iter()
            .enumerate()
            .map(|(index, s)| {
                let fill_raw = f64::from_bits(s.fill_ms_bits.load(Ordering::Relaxed));
                let filt_raw = f64::from_bits(s.filtered_fill_ms_bits.load(Ordering::Relaxed));
                let clk_raw = f64::from_bits(s.clock_ppm_bits.load(Ordering::Relaxed));
                let failed = s.failed.load(Ordering::Acquire);
                OutputSnapshot {
                    index,
                    offset_ms: f64::from_bits(s.offset_ms_bits.load(Ordering::Relaxed)),
                    vol_pct: f32::from_bits(s.vol_pct_bits.load(Ordering::Relaxed)),
                    muted: s.muted.load(Ordering::Relaxed),
                    fill_ms: (!failed && fill_raw.is_finite()).then_some(fill_raw),
                    filtered_fill_ms: (!failed && filt_raw.is_finite()).then_some(filt_raw),
                    corr_ppm: f64::from_bits(s.corr_ppm_bits.load(Ordering::Relaxed)),
                    clock_ppm: clk_raw.is_finite().then_some(clk_raw),
                    underruns: s.underruns.load(Ordering::Relaxed),
                    overflows: s.overflows.load(Ordering::Relaxed),
                    failed,
                    error: if failed { s.error() } else { None },
                }
            })
            .collect();

        let all_outputs_failed = !outputs.is_empty() && outputs.iter().all(|o| o.failed);

        EngineSnapshot {
            elapsed_s,
            src_clock_ppm: self.src_shared.clock_ppm(),
            src_discontinuities: self.src_shared.discontinuities(),
            master_gain_db,
            source_error: self.src_shared.error(),
            all_outputs_failed,
            outputs,
        }
    }

    /// Signals stop, joins all worker threads, and returns the final snapshot.
    pub fn shutdown(mut self) -> anyhow::Result<EngineSnapshot> {
        self.stop();
        if let Some(h) = self.source_thread.take() {
            let _ = h.join();
        }
        for h in self.output_threads.drain(..) {
            let _ = h.join();
        }
        Ok(self.snapshot())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
        if let Some(h) = self.source_thread.take() {
            let _ = h.join();
        }
        for h in self.output_threads.drain(..) {
            let _ = h.join();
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
    }

    #[test]
    fn parse_output_offset_only() {
        let spec = parse_output_spec("Realtek,offset=120").unwrap();
        assert_eq!(spec.query, "Realtek");
        assert_eq!(spec.offset_ms, 120.0);
        assert_eq!(spec.vol_pct, 100.0);
    }

    #[test]
    fn parse_output_vol_only() {
        let spec = parse_output_spec("Realtek,vol=80").unwrap();
        assert_eq!(spec.query, "Realtek");
        assert_eq!(spec.offset_ms, 0.0);
        assert_eq!(spec.vol_pct, 80.0);
    }

    #[test]
    fn parse_output_both_any_order() {
        let a = parse_output_spec("Realtek,offset=120,vol=80").unwrap();
        let b = parse_output_spec("Realtek,vol=80,offset=120").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.offset_ms, 120.0);
        assert_eq!(a.vol_pct, 80.0);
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
}
