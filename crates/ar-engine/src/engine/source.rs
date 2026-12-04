//! Audio source thread (`cable` capture or QPC-paced `tone`) and lock-free fill publication.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ringbuf::HeapProd;
use ringbuf::traits::{Consumer, Observer, Producer};
use wasapi::DeviceEnumerator;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer,
    TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows_core::PCWSTR;

use crate::clock::{RateEstimator, qpc_seconds};
use crate::devices::MixFormat;
use crate::engine::dsp::convert_to_stereo;
use crate::engine::output::OutputShared;
use crate::stream::{self, CaptureStream};
use crate::tone::{ToneGen, ToneKind};
use crate::{com, rt};

/// Lock-free state published by the source thread for consumer fill estimation and telemetry.
pub struct SourceShared {
    seq: AtomicU64,
    total_pushed: AtomicU64,
    push_qpc_bits: AtomicU64,
    last_packet_frames: AtomicU64,
    clock_ppm_bits: AtomicU64,
    discontinuities: AtomicU64,
    error: Mutex<Option<String>>,
}

impl SourceShared {
    pub fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            total_pushed: AtomicU64::new(0),
            push_qpc_bits: AtomicU64::new(0.0_f64.to_bits()),
            last_packet_frames: AtomicU64::new(0),
            clock_ppm_bits: AtomicU64::new(f64::NAN.to_bits()),
            discontinuities: AtomicU64::new(0),
            error: Mutex::new(None),
        }
    }

    pub fn total_pushed(&self) -> u64 {
        self.total_pushed.load(Ordering::Acquire)
    }

    pub fn clock_ppm(&self) -> Option<f64> {
        let v = f64::from_bits(self.clock_ppm_bits.load(Ordering::Relaxed));
        v.is_finite().then_some(v)
    }

    pub fn discontinuities(&self) -> u64 {
        self.discontinuities.load(Ordering::Relaxed)
    }

    pub fn set_error(&self, msg: String) {
        if let Ok(mut guard) = self.error.lock() {
            *guard = Some(msg);
        }
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|g| g.clone())
    }

    /// Reads `(ring_frames, total_pushed, push_qpc_s, last_packet_frames)` consistently without blocking.
    pub fn snapshot_for_consumer<C: Consumer<Item = f32>>(&self, cons: &C) -> (usize, u64, f64, u64) {
        for _ in 0..256 {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let ring_frames = cons.occupied_len() / 2;
            let total_pushed = self.total_pushed.load(Ordering::Relaxed);
            let push_qpc = f64::from_bits(self.push_qpc_bits.load(Ordering::Relaxed));
            let pkt_frames = self.last_packet_frames.load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            let s2 = self.seq.load(Ordering::Relaxed);
            if s1 == s2 {
                return (ring_frames, total_pushed, push_qpc, pkt_frames);
            }
        }
        (cons.occupied_len() / 2, 0, 0.0, 0)
    }

    /// Pushes interleaved stereo frames to every output ring and publishes `(total_pushed, qpc_s)` atomically.
    fn push_and_publish(&self, stereo: &[f32], frames: usize, outputs: &mut [OutputProducer]) {
        // Odd sequence number marks an in-progress push across all output rings.
        self.seq.fetch_add(1, Ordering::AcqRel);
        for out in outputs.iter_mut() {
            if out.prod.vacant_len() >= stereo.len() {
                let pushed = out.prod.push_slice(stereo);
                debug_assert_eq!(pushed, stereo.len());
            } else {
                out.shared.overflows.fetch_add(1, Ordering::Relaxed);
            }
        }
        let new_total = self.total_pushed.load(Ordering::Relaxed) + frames as u64;
        let qpc_now = qpc_seconds();
        self.total_pushed.store(new_total, Ordering::Relaxed);
        self.push_qpc_bits.store(qpc_now.to_bits(), Ordering::Relaxed);
        self.last_packet_frames
            .store(frames as u64, Ordering::Relaxed);
        fence(Ordering::Release);
        self.seq.fetch_add(1, Ordering::Release);
    }
}

pub struct OutputProducer {
    pub prod: HeapProd<f32>,
    pub shared: Arc<OutputShared>,
}

struct HighResTimer {
    handle: Option<HANDLE>,
}

impl HighResTimer {
    fn new() -> Self {
        // SAFETY: Passing null security attributes and null name to create an anonymous high-res waitable timer.
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .ok();
        Self { handle }
    }

    fn sleep_ms(&self, ms: u32) {
        if let Some(h) = self.handle {
            let due_100ns = -(i64::from(ms) * 10_000);
            // SAFETY: `h` is a valid waitable timer handle and `due_100ns` points to a valid `i64`.
            let set_ok = unsafe { SetWaitableTimer(h, &due_100ns, 0, None, None, false) }.is_ok();
            if set_ok {
                // SAFETY: `h` is a valid waitable timer handle.
                unsafe {
                    let _ = WaitForSingleObject(h, ms.saturating_add(50));
                }
                return;
            }
        }
        thread::sleep(Duration::from_millis(u64::from(ms)));
    }
}

impl Drop for HighResTimer {
    fn drop(&mut self) {
        if let Some(h) = self.handle {
            // SAFETY: `h` was created by `CreateWaitableTimerExW` and is closed once on drop.
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

pub enum SourceWorkerKind {
    Cable {
        device_id: String,
        buffer_ms: u32,
        init_tx: SyncSender<anyhow::Result<MixFormat>>,
    },
    Tone {
        kind: ToneKind,
        fs: u32,
        level_db: f32,
        rate_ppm: f64,
    },
}

pub fn run_source_worker(
    kind: SourceWorkerKind,
    mut outputs: Vec<OutputProducer>,
    shared: Arc<SourceShared>,
    start_gate: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    match kind {
        SourceWorkerKind::Cable {
            device_id,
            buffer_ms,
            init_tx,
        } => {
            if let Err(err) = run_cable_inner(
                &device_id,
                buffer_ms,
                init_tx,
                &mut outputs,
                &shared,
                &start_gate,
                &stop,
            ) {
                shared.set_error(format!("{err:#}"));
                stop.store(true, Ordering::Release);
            }
        }
        SourceWorkerKind::Tone {
            kind,
            fs,
            level_db,
            rate_ppm,
        } => {
            if let Err(err) = run_tone_inner(
                kind,
                fs,
                level_db,
                rate_ppm,
                &mut outputs,
                &shared,
                &start_gate,
                &stop,
            ) {
                shared.set_error(format!("{err:#}"));
                stop.store(true, Ordering::Release);
            }
        }
    }
}

fn open_capture_on_thread(device_id: &str, buffer_ms: u32) -> anyhow::Result<CaptureStream> {
    com::init_mta()?;
    let enumerator = DeviceEnumerator::new()?;
    let dev = enumerator.get_device(device_id)?;
    stream::open_capture_f32(&dev, buffer_ms)
}

fn run_cable_inner(
    device_id: &str,
    buffer_ms: u32,
    init_tx: SyncSender<anyhow::Result<MixFormat>>,
    outputs: &mut [OutputProducer],
    shared: &SourceShared,
    start_gate: &AtomicBool,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let stream = match open_capture_on_thread(device_id, buffer_ms) {
        Ok(s) => {
            let fmt = s.format;
            let _ = init_tx.send(Ok(fmt));
            s
        }
        Err(err) => {
            let msg = format!("{err:#}");
            let _ = init_tx.send(Err(anyhow::anyhow!("{msg}")));
            return Err(anyhow::anyhow!("{msg}"));
        }
    };

    let _mmcss = rt::boost_current_thread();

    let fs = stream.format.sample_rate;
    let in_ch = stream.format.channels as usize;
    let prealloc_frames = (stream.buffer_frames as usize).max(4096);
    let mut packet_buf = Vec::with_capacity(prealloc_frames * in_ch);
    let mut stereo_buf = vec![0.0_f32; prealloc_frames * 2];
    let mut rate_est = RateEstimator::new(0.5);

    while !start_gate.load(Ordering::Acquire) {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        thread::park_timeout(Duration::from_millis(5));
    }

    stream.start()?;

    let res = (|| -> anyhow::Result<()> {
        while !stop.load(Ordering::Relaxed) {
            let _ = stream.wait_event(50)?;
            if stop.load(Ordering::Relaxed) {
                break;
            }

            while let Some((frames_u32, info)) = stream.read_packet(&mut packet_buf)? {
                let frames = frames_u32 as usize;
                if frames == 0 {
                    continue;
                }

                if info.flags.data_discontinuity {
                    shared.discontinuities.fetch_add(1, Ordering::Relaxed);
                }
                if !info.flags.timestamp_error && info.timestamp > 0 {
                    let ref_s = info.timestamp as f64 * 1e-7;
                    let dev_s = info.index as f64 / fs as f64;
                    rate_est.add(ref_s, dev_s);
                    if let Some(ppm) = rate_est.ppm() {
                        shared.clock_ppm_bits.store(ppm.to_bits(), Ordering::Relaxed);
                    }
                }

                if stereo_buf.len() < frames * 2 {
                    stereo_buf.resize(frames * 2, 0.0);
                }
                let stereo = &mut stereo_buf[..frames * 2];
                if info.flags.silent {
                    stereo.fill(0.0);
                } else {
                    convert_to_stereo(&packet_buf, in_ch, stereo);
                }

                shared.push_and_publish(stereo, frames, outputs);
            }
        }
        Ok(())
    })();

    let _ = stream.stop();
    res
}

#[allow(clippy::too_many_arguments)]
fn run_tone_inner(
    kind: ToneKind,
    fs: u32,
    level_db: f32,
    tone_rate_ppm: f64,
    outputs: &mut [OutputProducer],
    shared: &SourceShared,
    start_gate: &AtomicBool,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    com::init_mta()?;
    let _mmcss = rt::boost_current_thread();

    let mut tone = ToneGen::new(kind, fs, level_db);
    let mut rate_est = RateEstimator::new(0.5);
    let timer = HighResTimer::new();

    const MAX_CHUNK_FRAMES: usize = 8192;
    let mut stereo_buf = vec![0.0_f32; MAX_CHUNK_FRAMES * 2];

    while !start_gate.load(Ordering::Acquire) {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        thread::park_timeout(Duration::from_millis(5));
    }

    let t0 = qpc_seconds();
    let rate_scale = fs as f64 * (1.0 + tone_rate_ppm * 1e-6);
    let mut produced: u64 = 0;

    while !stop.load(Ordering::Relaxed) {
        timer.sleep_ms(5);
        if stop.load(Ordering::Relaxed) {
            break;
        }

        let now = qpc_seconds();
        let elapsed_s = (now - t0).max(0.0);
        let target_frames = (elapsed_s * rate_scale).floor().max(0.0) as u64;
        let mut due = target_frames.saturating_sub(produced) as usize;

        while due > 0 {
            let chunk = due.min(MAX_CHUNK_FRAMES);
            let stereo = &mut stereo_buf[..chunk * 2];
            tone.fill_interleaved(stereo, 2);
            shared.push_and_publish(stereo, chunk, outputs);
            produced += chunk as u64;
            due -= chunk;
        }

        if produced > 0 {
            rate_est.add(now, produced as f64 / fs as f64);
            if let Some(ppm) = rate_est.ppm() {
                shared.clock_ppm_bits.store(ppm.to_bits(), Ordering::Relaxed);
            }
        }
    }

    Ok(())
}
