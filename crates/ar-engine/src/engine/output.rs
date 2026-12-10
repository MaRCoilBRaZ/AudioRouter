//! Per-output render thread: adaptive resampling, smoothed gains, delay line, channel mapping, WASAPI write.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ringbuf::HeapCons;
use ringbuf::traits::{Consumer, Observer};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, FixedAsync, Resampler, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use wasapi::DeviceEnumerator;

use crate::clock::{RateEstimator, qpc_seconds};
use crate::devices::MixFormat;
use crate::engine::OutputState;
use crate::engine::drift::{DriftConfig, DriftController};
use crate::engine::dsp::{DelayLine, SmoothedGain, StereoFifo, map_stereo_to_device};
use crate::engine::sound::{SoundProcessor, SoundSettings};
use crate::engine::source::SourceShared;
use crate::engine::watchdog::StallWatchdog;
use crate::stream::{self, RenderStream};
use crate::{com, rt};

const STATE_STARTING: u8 = 0;
const STATE_RUNNING: u8 = 1;
const STATE_FAILED: u8 = 2;

const PREFILL_TIMEOUT_S: f64 = 5.0;
const RENDER_STALL_TIMEOUT_S: f64 = 3.0;
const STOP_FADEOUT_S: f64 = 0.045;

/// Lock-free parameters and telemetry shared between an output render thread and control/source threads.
pub struct OutputShared {
    pub offset_ms_bits: AtomicU64,
    pub vol_pct_bits: AtomicU32,
    pub muted: AtomicBool,
    pub master_gain_bits: AtomicU32,
    pub fill_ms_bits: AtomicU64,
    pub filtered_fill_ms_bits: AtomicU64,
    pub corr_ppm_bits: AtomicU64,
    pub clock_ppm_bits: AtomicU64,
    pub underruns: AtomicU64,
    pub overflows: AtomicU64,
    state: AtomicU8,
    pub fading_out: AtomicBool,
    pub removed: AtomicBool,
    pub exited: AtomicBool,
    error: Mutex<Option<String>>,
    sound: Mutex<SoundSettings>,
    sound_gen: AtomicU64,
}

impl OutputShared {
    pub fn new(
        initial_offset_ms: f64,
        initial_vol_pct: f32,
        initial_muted: bool,
        initial_master_gain: f32,
        initial_sound: SoundSettings,
    ) -> Self {
        Self {
            offset_ms_bits: AtomicU64::new(initial_offset_ms.to_bits()),
            vol_pct_bits: AtomicU32::new(initial_vol_pct.to_bits()),
            muted: AtomicBool::new(initial_muted),
            master_gain_bits: AtomicU32::new(initial_master_gain.to_bits()),
            fill_ms_bits: AtomicU64::new(f64::NAN.to_bits()),
            filtered_fill_ms_bits: AtomicU64::new(f64::NAN.to_bits()),
            corr_ppm_bits: AtomicU64::new(0.0_f64.to_bits()),
            clock_ppm_bits: AtomicU64::new(f64::NAN.to_bits()),
            underruns: AtomicU64::new(0),
            overflows: AtomicU64::new(0),
            state: AtomicU8::new(STATE_STARTING),
            fading_out: AtomicBool::new(false),
            removed: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            error: Mutex::new(None),
            sound: Mutex::new(initial_sound.sanitized()),
            sound_gen: AtomicU64::new(0),
        }
    }

    pub fn state(&self) -> OutputState {
        match self.state.load(Ordering::Acquire) {
            STATE_RUNNING => OutputState::Running,
            STATE_FAILED => OutputState::Failed,
            _ => OutputState::Starting,
        }
    }

    pub fn set_running(&self) {
        self.state.store(STATE_RUNNING, Ordering::Release);
    }

    pub fn set_error(&self, msg: String) {
        if let Ok(mut guard) = self.error.lock() {
            *guard = Some(msg);
        }
        self.state.store(STATE_FAILED, Ordering::Release);
    }

    pub fn is_failed(&self) -> bool {
        self.state.load(Ordering::Acquire) == STATE_FAILED
    }

    pub fn is_removed(&self) -> bool {
        self.removed.load(Ordering::Acquire)
    }

    pub fn needs_fade_source(&self) -> bool {
        self.state() == OutputState::Running && !self.exited.load(Ordering::Acquire)
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|g| g.clone())
    }

    pub fn set_sound(&self, s: SoundSettings) {
        let clean = s.sanitized();
        if let Ok(mut guard) = self.sound.lock() {
            *guard = clean;
            drop(guard);
            self.sound_gen.fetch_add(1, Ordering::Release);
        }
    }

    pub fn sound(&self) -> SoundSettings {
        self.sound.lock().map(|g| *g).unwrap_or_default()
    }
}

pub struct OutputOpenedInfo {
    pub format: MixFormat,
    pub buffer_frames: u32,
}

pub struct OutputWorkerArgs {
    pub device_id: String,
    pub buffer_ms: u32,
    pub cons: HeapCons<f32>,
    pub src_fs: u32,
    pub drift_cfg: DriftConfig,
    pub no_drift_correction: bool,
    pub silent: bool,
    pub src_shared: Arc<SourceShared>,
    pub shared: Arc<OutputShared>,
    pub init_tx: SyncSender<anyhow::Result<OutputOpenedInfo>>,
    pub out_stop: Arc<AtomicBool>,
    pub stop: Arc<AtomicBool>,
    pub abort_now: Arc<AtomicBool>,
}

struct ExitGuard<'a>(&'a OutputShared);

impl Drop for ExitGuard<'_> {
    fn drop(&mut self) {
        self.0.exited.store(true, Ordering::Release);
    }
}

pub fn run_output_worker(args: OutputWorkerArgs) {
    let shared = Arc::clone(&args.shared);
    let _exit_guard = ExitGuard(&shared);

    let res = run_output_inner(
        &args.device_id,
        args.buffer_ms,
        args.cons,
        args.src_fs,
        args.drift_cfg,
        args.no_drift_correction,
        args.silent,
        &args.src_shared,
        &shared,
        args.init_tx,
        &args.out_stop,
        &args.stop,
        &args.abort_now,
    );

    if let Err(err) = res {
        shared.set_error(format!("{err:#}"));
    }
}

fn open_render_on_thread(device_id: &str, buffer_ms: u32) -> anyhow::Result<RenderStream> {
    com::init_mta()?;
    let enumerator = DeviceEnumerator::new()?;
    let dev = enumerator.get_device(device_id)?;
    stream::open_render_f32(&dev, buffer_ms)
}

#[allow(clippy::too_many_arguments)]
fn run_output_inner(
    device_id: &str,
    buffer_ms: u32,
    mut cons: HeapCons<f32>,
    src_fs: u32,
    drift_cfg: DriftConfig,
    no_drift_correction: bool,
    silent: bool,
    src_shared: &SourceShared,
    shared: &OutputShared,
    init_tx: SyncSender<anyhow::Result<OutputOpenedInfo>>,
    out_stop: &AtomicBool,
    stop: &AtomicBool,
    abort_now: &AtomicBool,
) -> anyhow::Result<()> {
    let stream = match open_render_on_thread(device_id, buffer_ms) {
        Ok(s) => s,
        Err(err) => {
            let msg = format!("{err:#}");
            let _ = init_tx.send(Err(anyhow::anyhow!("{msg}")));
            return Err(anyhow::anyhow!("{msg}"));
        }
    };

    let _mmcss = rt::boost_current_thread();

    let fd = stream.format.sample_rate;
    let cd = stream.format.channels as usize;
    let buffer_frames = stream.buffer_frames as usize;

    let nominal_ratio = fd as f64 / src_fs as f64;
    let chunk_size = ((fd as f64 * 0.0025).round() as usize).clamp(64, 512);
    let sinc_params = SincInterpolationParameters {
        sinc_len: 64,
        f_cutoff: None,
        oversampling_factor: 128,
        interpolation: SincInterpolationType::Cubic,
        window: WindowFunction::Blackman2,
    };
    let mut resampler = match Async::<f32>::new_sinc(
        nominal_ratio,
        1.01,
        &sinc_params,
        chunk_size,
        2,
        FixedAsync::Output,
    ) {
        Ok(r) => r,
        Err(err) => {
            let msg = format!("{err:#}");
            let _ = init_tx.send(Err(anyhow::anyhow!("{msg}")));
            return Err(anyhow::anyhow!("{msg}"));
        }
    };

    // Pre-allocate all buffers before entering the audio loop.
    let max_in = resampler.input_frames_max() + 128;
    let max_out = resampler.output_frames_max() + 64;
    let mut in_scratch = vec![0.0_f32; max_in * 2];
    let mut out_scratch = vec![0.0_f32; max_out * 2];
    let fifo_cap = (chunk_size * 4 + buffer_frames * 2).max(4096);
    let mut device_fifo = StereoFifo::new(fifo_cap);
    let mut wasapi_stereo = vec![0.0_f32; buffer_frames.max(chunk_size) * 2];
    let mut wasapi_out = vec![0.0_f32; buffer_frames * cd];

    let mut last_offset_ms = f64::from_bits(shared.offset_ms_bits.load(Ordering::Relaxed));
    let mut delay_line = DelayLine::new(fd, 1000.0, last_offset_ms);

    let mut last_sound_gen = shared.sound_gen.load(Ordering::Acquire);
    let mut sound_proc = SoundProcessor::new(fd, shared.sound());

    // Start volume gain at 0.0 for click-free fade-in to the requested level.
    let mut vol_smoother = SmoothedGain::new(fd, 0.010, 0.0);
    let initial_master = f32::from_bits(shared.master_gain_bits.load(Ordering::Relaxed));
    let mut master_smoother = SmoothedGain::new(fd, 0.010, initial_master);

    let mut drift_ctrl = DriftController::new(drift_cfg);
    let mut no_drift_filtered_fill: Option<f64> = None;

    let audio_clock = match stream.audio_clock() {
        Ok(c) => c,
        Err(err) => {
            let msg = format!("{err:#}");
            let _ = init_tx.send(Err(anyhow::anyhow!("{msg}")));
            return Err(anyhow::anyhow!("{msg}"));
        }
    };
    let clock_freq = match audio_clock.get_frequency() {
        Ok(f) => f as f64,
        Err(err) => {
            let msg = format!("{err:#}");
            let _ = init_tx.send(Err(anyhow::anyhow!("{msg}")));
            return Err(anyhow::anyhow!("{msg}"));
        }
    };
    let mut rate_est = RateEstimator::new(0.5);

    let _ = init_tx.send(Ok(OutputOpenedInfo {
        format: stream.format,
        buffer_frames: stream.buffer_frames,
    }));

    // Wait in `Starting` state until this output's own ring holds `target_ms` of source audio.
    let target_frames = ((drift_cfg.target_ms / 1000.0) * f64::from(src_fs))
        .ceil()
        .max(1.0) as usize;
    let prefill_deadline = qpc_seconds() + PREFILL_TIMEOUT_S;
    loop {
        if out_stop.load(Ordering::Acquire)
            || stop.load(Ordering::Acquire)
            || abort_now.load(Ordering::Acquire)
        {
            return Ok(());
        }
        if cons.occupied_len() / 2 >= target_frames {
            break;
        }
        if qpc_seconds() > prefill_deadline {
            anyhow::bail!(
                "timed out waiting for ring prefill ({target_frames} frames / {:.1} ms)",
                drift_cfg.target_ms
            );
        }
        thread::park_timeout(Duration::from_millis(2));
    }

    if out_stop.load(Ordering::Acquire)
        || stop.load(Ordering::Acquire)
        || abort_now.load(Ordering::Acquire)
    {
        return Ok(());
    }

    let res = (|| -> anyhow::Result<()> {
        // Pre-fill the WASAPI endpoint buffer with silence before starting playback.
        let initial_avail = stream.available_frames()? as usize;
        if initial_avail > 0 {
            let samples = initial_avail * cd;
            if wasapi_out.len() < samples {
                wasapi_out.resize(samples, 0.0);
            }
            wasapi_out[..samples].fill(0.0);
            stream.write_f32(&wasapi_out[..samples])?;
        }

        stream.start()?;
        shared.set_running();

        let start_qpc = qpc_seconds();
        let mut last_ctrl_qpc = start_qpc;
        let mut last_clock_qpc = start_qpc - 0.100;
        let mut current_corr_ppm = 0.0_f64;
        let mut watchdog = StallWatchdog::new(RENDER_STALL_TIMEOUT_S, start_qpc);
        let mut fade_deadline_qpc: Option<f64> = None;

        loop {
            if out_stop.load(Ordering::Acquire) || abort_now.load(Ordering::Acquire) {
                break;
            }
            if stop.load(Ordering::Acquire) {
                shared.fading_out.store(true, Ordering::Release);
                let now = qpc_seconds();
                let deadline = *fade_deadline_qpc.get_or_insert(now + STOP_FADEOUT_S);
                if now >= deadline {
                    break;
                }
            }

            let _ = stream.wait_event(50)?;

            if out_stop.load(Ordering::Acquire) || abort_now.load(Ordering::Acquire) {
                break;
            }
            if let Some(deadline) = fade_deadline_qpc
                && qpc_seconds() >= deadline
            {
                break;
            }

            let avail = stream.available_frames()? as usize;
            if avail == 0 {
                if fade_deadline_qpc.is_none()
                    && !shared.fading_out.load(Ordering::Acquire)
                    && watchdog.is_stalled(qpc_seconds())
                {
                    anyhow::bail!("render stalled");
                }
                continue;
            }
            let avail = avail.min(buffer_frames);

            // Apply latest runtime controls lock-free.
            let target_offset_ms = f64::from_bits(shared.offset_ms_bits.load(Ordering::Relaxed));
            if (target_offset_ms - last_offset_ms).abs() > 1e-6 {
                delay_line.set_offset_ms(target_offset_ms);
                last_offset_ms = target_offset_ms;
            }
            let fading =
                shared.fading_out.load(Ordering::Acquire) || stop.load(Ordering::Acquire);
            let muted = shared.muted.load(Ordering::Relaxed);
            let vol_pct = f32::from_bits(shared.vol_pct_bits.load(Ordering::Relaxed));
            vol_smoother.set_target(if fading || muted {
                0.0
            } else {
                (vol_pct / 100.0).clamp(0.0, 1.0)
            });
            let master_gain = f32::from_bits(shared.master_gain_bits.load(Ordering::Relaxed));
            master_smoother.set_target(master_gain);

            let sound_gen = shared.sound_gen.load(Ordering::Acquire);
            if sound_gen != last_sound_gen
                && let Ok(guard) = shared.sound.try_lock()
            {
                let settings = *guard;
                drop(guard);
                sound_proc.set_settings(settings);
                last_sound_gen = sound_gen;
            }

            // Run fixed-output resampler chunks until the device FIFO satisfies this WASAPI request.
            while device_fifo.len_frames() < avail {
                if !no_drift_correction {
                    let rel_ratio =
                        (1.0 - current_corr_ppm * 1e-6).clamp(1.0 / 1.01 + 1e-9, 1.01 - 1e-9);
                    if let Some(adj) = resampler.as_adjustable() {
                        let _ = adj.set_resample_ratio_relative(rel_ratio, true);
                    }
                }

                let needed_in = resampler.input_frames_next();
                if cons.occupied_len() / 2 < needed_in {
                    break;
                }
                let out_expected = resampler.output_frames_next();
                if device_fifo.vacant_frames() < out_expected
                    || needed_in * 2 > in_scratch.len()
                    || out_expected * 2 > out_scratch.len()
                {
                    break;
                }

                let in_samples = needed_in * 2;
                let popped = cons.pop_slice(&mut in_scratch[..in_samples]);
                debug_assert_eq!(popped, in_samples);

                let in_adapter = InterleavedSlice::new(&in_scratch[..in_samples], 2, needed_in)?;
                let mut out_adapter = InterleavedSlice::new_mut(
                    &mut out_scratch[..out_expected * 2],
                    2,
                    out_expected,
                )?;
                let (_in_used, out_produced) =
                    resampler.process_into_buffer(&in_adapter, &mut out_adapter, None)?;
                let chunk_stereo = &mut out_scratch[..out_produced * 2];

                // DSP chain order: resampler -> sound (EQ/preamp/balance/limiter) -> per-output volume -> master gain -> delay line.
                sound_proc.process_in_place(chunk_stereo);
                vol_smoother.apply_in_place(chunk_stereo);
                master_smoother.apply_in_place(chunk_stereo);
                delay_line.process_in_place(chunk_stereo);

                device_fifo.push_interleaved(chunk_stereo);
            }

            let stereo_slice = &mut wasapi_stereo[..avail * 2];
            let popped_frames = device_fifo.pop_interleaved(stereo_slice);
            if popped_frames < avail {
                if !fading {
                    shared.underruns.fetch_add(1, Ordering::Relaxed);
                }
                stereo_slice[popped_frames * 2..].fill(0.0);
            }

            let out_slice = &mut wasapi_out[..avail * cd];
            if silent {
                out_slice.fill(0.0);
            } else {
                map_stereo_to_device(stereo_slice, out_slice, cd);
            }
            stream.write_f32(out_slice)?;

            let now = qpc_seconds();
            watchdog.mark_progress(now);

            if let Some(deadline) = fade_deadline_qpc
                && now >= deadline
            {
                break;
            }
            if fading
                && src_shared.is_exited()
                && cons.occupied_len() / 2 < resampler.input_frames_next()
                && device_fifo.len_frames() == 0
            {
                break;
            }

            // Update fill estimate and PI controller once per render event.
            let (ring_frames, pushed_total, push_qpc, pkt_frames) =
                src_shared.snapshot_for_consumer(&cons);
            let extra_frames = if pushed_total > 0 && pkt_frames > 0 {
                ((now - push_qpc).max(0.0) * src_fs as f64).min(pkt_frames as f64)
            } else {
                0.0
            };
            let fill_ms = ((ring_frames as f64 + extra_frames) / src_fs as f64
                + device_fifo.len_frames() as f64 / fd as f64)
                * 1000.0;

            let dt_s = (now - last_ctrl_qpc).max(0.0);
            last_ctrl_qpc = now;

            let filtered_ms = if no_drift_correction {
                let f = match no_drift_filtered_fill {
                    Some(prev) => {
                        if drift_cfg.smoothing_tau_s <= 0.0 {
                            fill_ms
                        } else if dt_s > 0.0 {
                            let alpha = 1.0 - (-dt_s / drift_cfg.smoothing_tau_s).exp();
                            prev + alpha * (fill_ms - prev)
                        } else {
                            prev
                        }
                    }
                    None => fill_ms,
                };
                no_drift_filtered_fill = Some(f);
                current_corr_ppm = 0.0;
                f
            } else {
                current_corr_ppm = drift_ctrl.update(fill_ms, dt_s);
                drift_ctrl.filtered_fill_ms().unwrap_or(fill_ms)
            };

            shared
                .fill_ms_bits
                .store(fill_ms.to_bits(), Ordering::Relaxed);
            shared
                .filtered_fill_ms_bits
                .store(filtered_ms.to_bits(), Ordering::Relaxed);
            shared
                .corr_ppm_bits
                .store(current_corr_ppm.to_bits(), Ordering::Relaxed);

            if now - last_clock_qpc >= 0.100 {
                last_clock_qpc = now;
                if clock_freq > 0.0 {
                    let (pos, qpc_100ns) = audio_clock.get_position()?;
                    if qpc_100ns > 0 {
                        rate_est.add(qpc_100ns as f64 * 1e-7, pos as f64 / clock_freq);
                        if let Some(ppm) = rate_est.ppm() {
                            shared.clock_ppm_bits.store(ppm.to_bits(), Ordering::Relaxed);
                        }
                    }
                }
            }
        }
        Ok(())
    })();

    let _ = stream.stop();
    res
}
