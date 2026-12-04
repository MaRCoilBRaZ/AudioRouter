//! Per-output render thread: adaptive resampling, smoothed gains, delay line, channel mapping, WASAPI write.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::thread::{self, Thread};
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
use crate::engine::drift::{DriftConfig, DriftController};
use crate::engine::dsp::{DelayLine, SmoothedGain, StereoFifo, map_stereo_to_device};
use crate::engine::source::SourceShared;
use crate::stream::{self, RenderStream};
use crate::{com, rt};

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
    pub ready: AtomicBool,
    pub failed: AtomicBool,
    pub error: Mutex<Option<String>>,
}

impl OutputShared {
    pub fn new(initial_offset_ms: f64, initial_vol_pct: f32, initial_master_gain: f32) -> Self {
        Self {
            offset_ms_bits: AtomicU64::new(initial_offset_ms.to_bits()),
            vol_pct_bits: AtomicU32::new(initial_vol_pct.to_bits()),
            muted: AtomicBool::new(false),
            master_gain_bits: AtomicU32::new(initial_master_gain.to_bits()),
            fill_ms_bits: AtomicU64::new(f64::NAN.to_bits()),
            filtered_fill_ms_bits: AtomicU64::new(f64::NAN.to_bits()),
            corr_ppm_bits: AtomicU64::new(0.0_f64.to_bits()),
            clock_ppm_bits: AtomicU64::new(f64::NAN.to_bits()),
            underruns: AtomicU64::new(0),
            overflows: AtomicU64::new(0),
            ready: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            error: Mutex::new(None),
        }
    }

    pub fn set_error(&self, msg: String) {
        if let Ok(mut guard) = self.error.lock() {
            *guard = Some(msg);
        }
        self.failed.store(true, Ordering::Release);
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|g| g.clone())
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
    pub start_gate: Arc<AtomicBool>,
    pub stop: Arc<AtomicBool>,
    pub main_thread: Thread,
}

pub fn run_output_worker(args: OutputWorkerArgs) {
    let main_thread = args.main_thread.clone();
    let shared = Arc::clone(&args.shared);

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
        &args.start_gate,
        &args.stop,
        &main_thread,
    );

    if let Err(err) = res {
        shared.set_error(format!("{err:#}"));
        shared.ready.store(true, Ordering::Release);
        main_thread.unpark();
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
    start_gate: &AtomicBool,
    stop: &AtomicBool,
    main_thread: &Thread,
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

    let initial_vol = if shared.muted.load(Ordering::Relaxed) {
        0.0
    } else {
        (f32::from_bits(shared.vol_pct_bits.load(Ordering::Relaxed)) / 100.0).clamp(0.0, 1.0)
    };
    let mut vol_smoother = SmoothedGain::new(fd, 0.010, initial_vol);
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
    shared.ready.store(true, Ordering::Release);
    main_thread.unpark();

    while !start_gate.load(Ordering::Acquire) {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        thread::park_timeout(Duration::from_millis(5));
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
        let mut last_ctrl_qpc = qpc_seconds();
        let mut last_clock_qpc = last_ctrl_qpc - 0.100;
        let mut current_corr_ppm = 0.0_f64;

        while !stop.load(Ordering::Relaxed) {
            let _ = stream.wait_event(50)?;
            if stop.load(Ordering::Relaxed) {
                break;
            }

            let avail = stream.available_frames()? as usize;
            if avail == 0 {
                continue;
            }
            let avail = avail.min(buffer_frames);

            // Apply latest runtime controls lock-free.
            let target_offset_ms = f64::from_bits(shared.offset_ms_bits.load(Ordering::Relaxed));
            if (target_offset_ms - last_offset_ms).abs() > 1e-6 {
                delay_line.set_offset_ms(target_offset_ms);
                last_offset_ms = target_offset_ms;
            }
            let muted = shared.muted.load(Ordering::Relaxed);
            let vol_pct = f32::from_bits(shared.vol_pct_bits.load(Ordering::Relaxed));
            vol_smoother.set_target(if muted {
                0.0
            } else {
                (vol_pct / 100.0).clamp(0.0, 1.0)
            });
            let master_gain = f32::from_bits(shared.master_gain_bits.load(Ordering::Relaxed));
            master_smoother.set_target(master_gain);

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

                // DSP chain order: resampler -> per-output volume -> master gain -> delay line.
                vol_smoother.apply_in_place(chunk_stereo);
                master_smoother.apply_in_place(chunk_stereo);
                delay_line.process_in_place(chunk_stereo);

                device_fifo.push_interleaved(chunk_stereo);
            }

            let stereo_slice = &mut wasapi_stereo[..avail * 2];
            let popped_frames = device_fifo.pop_interleaved(stereo_slice);
            if popped_frames < avail {
                shared.underruns.fetch_add(1, Ordering::Relaxed);
                stereo_slice[popped_frames * 2..].fill(0.0);
            }

            let out_slice = &mut wasapi_out[..avail * cd];
            if silent {
                out_slice.fill(0.0);
            } else {
                map_stereo_to_device(stereo_slice, out_slice, cd);
            }
            stream.write_f32(out_slice)?;

            // Update fill estimate and PI controller once per render event.
            let now = qpc_seconds();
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
