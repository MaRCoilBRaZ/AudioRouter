//! Audio source thread (`cable` capture or QPC-paced `tone`), dynamic output routing, and test tone mixing.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
use std::sync::mpsc::{Receiver, SyncSender};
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
use crate::engine::tone_mix::{ToneDispatch, ToneMixer};
use crate::engine::watchdog::StallWatchdog;
use crate::engine::{MAX_OUTPUTS, OutputId, TestToneTarget};
use crate::stream::{self, CaptureStream};
use crate::tone::{ToneGen, ToneKind};
use crate::{com, rt};

const CAPTURE_STALL_TIMEOUT_S: f64 = 5.0;
const STOP_GRACE_TIMEOUT_S: f64 = 0.055;

/// Control messages sent from [`Engine`](crate::engine::Engine) to the source worker thread.
pub enum SourceCmd {
    AddOutput(OutputProducer),
    RemoveOutput(OutputId),
    PlayTestTone {
        target: TestToneTarget,
        kind: ToneKind,
        level_db: f32,
        duration: Option<Duration>,
    },
    StopTestTone,
}

/// Lock-free state published by the source thread for consumer fill estimation and telemetry.
pub struct SourceShared {
    seq: AtomicU64,
    total_pushed: AtomicU64,
    push_qpc_bits: AtomicU64,
    last_packet_frames: AtomicU64,
    clock_ppm_bits: AtomicU64,
    discontinuities: AtomicU64,
    exited: AtomicBool,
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
            exited: AtomicBool::new(false),
            error: Mutex::new(None),
        }
    }

    pub fn clock_ppm(&self) -> Option<f64> {
        let v = f64::from_bits(self.clock_ppm_bits.load(Ordering::Relaxed));
        v.is_finite().then_some(v)
    }

    pub fn discontinuities(&self) -> u64 {
        self.discontinuities.load(Ordering::Relaxed)
    }

    pub fn set_exited(&self) {
        self.exited.store(true, Ordering::Release);
    }

    pub fn is_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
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

    /// Pushes interleaved stereo frames to every active non-failed output ring and publishes metadata atomically.
    fn push_and_publish(
        &self,
        dispatch: &ToneDispatch<'_>,
        frames: usize,
        outputs: &mut [OutputProducer],
    ) {
        // Odd sequence number marks an in-progress push across all output rings.
        self.seq.fetch_add(1, Ordering::AcqRel);
        for out in outputs.iter_mut() {
            if out.shared.is_failed() || out.shared.is_removed() {
                continue;
            }
            let stereo = dispatch.slice_for(out.id);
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
    pub id: OutputId,
    pub prod: HeapProd<f32>,
    pub shared: Arc<OutputShared>,
}

struct SourceRouter<'a> {
    outputs: Vec<OutputProducer>,
    tone_mixer: ToneMixer,
    shared: &'a SourceShared,
}

impl<'a> SourceRouter<'a> {
    fn new(fs: u32, prealloc_frames: usize, shared: &'a SourceShared) -> Self {
        Self {
            outputs: Vec::with_capacity(MAX_OUTPUTS),
            tone_mixer: ToneMixer::new(fs, prealloc_frames),
            shared,
        }
    }

    fn drain_commands(&mut self, cmd_rx: &Receiver<SourceCmd>) {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                SourceCmd::AddOutput(prod) => {
                    self.outputs.push(prod);
                }
                SourceCmd::RemoveOutput(id) => {
                    if let Some(pos) = self.outputs.iter().position(|o| o.id == id) {
                        self.outputs.swap_remove(pos);
                    }
                }
                SourceCmd::PlayTestTone {
                    target,
                    kind,
                    level_db,
                    duration,
                } => {
                    self.tone_mixer.start(target, kind, level_db, duration);
                }
                SourceCmd::StopTestTone => {
                    self.tone_mixer.stop();
                }
            }
        }
    }

    fn any_output_needs_fade(&self) -> bool {
        self.outputs.iter().any(|o| o.shared.needs_fade_source())
    }

    fn push_packet(&mut self, stereo: &mut [f32], frames: usize) {
        let dispatch = self.tone_mixer.mix_packet(stereo);
        self.shared
            .push_and_publish(&dispatch, frames, &mut self.outputs);
    }
}

fn should_stop_source(
    router: &SourceRouter<'_>,
    stop: &AtomicBool,
    abort_now: &AtomicBool,
    stop_grace_deadline: &mut Option<f64>,
) -> bool {
    if abort_now.load(Ordering::Acquire) {
        return true;
    }
    if !stop.load(Ordering::Acquire) {
        return false;
    }
    if !router.any_output_needs_fade() {
        return true;
    }
    let now = qpc_seconds();
    let deadline = *stop_grace_deadline.get_or_insert(now + STOP_GRACE_TIMEOUT_S);
    now >= deadline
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

struct SourceExitGuard<'a>(&'a SourceShared);

impl Drop for SourceExitGuard<'_> {
    fn drop(&mut self) {
        self.0.set_exited();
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
    cmd_rx: Receiver<SourceCmd>,
    shared: Arc<SourceShared>,
    stop: Arc<AtomicBool>,
    abort_now: Arc<AtomicBool>,
) {
    let _exit_guard = SourceExitGuard(&shared);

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
                &cmd_rx,
                &shared,
                &stop,
                &abort_now,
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
                &cmd_rx,
                &shared,
                &stop,
                &abort_now,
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
    cmd_rx: &Receiver<SourceCmd>,
    shared: &SourceShared,
    stop: &AtomicBool,
    abort_now: &AtomicBool,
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

    if abort_now.load(Ordering::Acquire) || stop.load(Ordering::Acquire) {
        return Ok(());
    }

    let _mmcss = rt::boost_current_thread();

    let fs = stream.format.sample_rate;
    let in_ch = stream.format.channels as usize;
    let prealloc_frames = (stream.buffer_frames as usize).max(4096);
    let mut packet_buf = Vec::with_capacity(prealloc_frames * in_ch);
    let mut stereo_buf = vec![0.0_f32; prealloc_frames * 2];
    let mut rate_est = RateEstimator::new(0.5);
    let mut router = SourceRouter::new(fs, prealloc_frames, shared);

    stream.start()?;

    let mut watchdog = StallWatchdog::new(CAPTURE_STALL_TIMEOUT_S, qpc_seconds());
    let mut stop_grace_deadline: Option<f64> = None;

    let res = (|| -> anyhow::Result<()> {
        loop {
            router.drain_commands(cmd_rx);
            if should_stop_source(&router, stop, abort_now, &mut stop_grace_deadline) {
                break;
            }

            let _ = stream.wait_event(50)?;

            router.drain_commands(cmd_rx);
            if should_stop_source(&router, stop, abort_now, &mut stop_grace_deadline) {
                break;
            }

            let mut got_packet = false;
            while let Some((frames_u32, info)) = stream.read_packet(&mut packet_buf)? {
                let frames = frames_u32 as usize;
                if frames == 0 {
                    continue;
                }
                got_packet = true;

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

                router.push_packet(stereo, frames);
            }

            if !stop.load(Ordering::Acquire) {
                let now = qpc_seconds();
                if got_packet {
                    watchdog.mark_progress(now);
                } else if watchdog.is_stalled(now) {
                    anyhow::bail!("capture stalled");
                }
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
    cmd_rx: &Receiver<SourceCmd>,
    shared: &SourceShared,
    stop: &AtomicBool,
    abort_now: &AtomicBool,
) -> anyhow::Result<()> {
    com::init_mta()?;
    let _mmcss = rt::boost_current_thread();

    const MAX_CHUNK_FRAMES: usize = 8192;
    let mut tone = ToneGen::new(kind, fs, level_db);
    let mut rate_est = RateEstimator::new(0.5);
    let timer = HighResTimer::new();
    let mut stereo_buf = vec![0.0_f32; MAX_CHUNK_FRAMES * 2];
    let mut router = SourceRouter::new(fs, MAX_CHUNK_FRAMES, shared);

    let t0 = qpc_seconds();
    let rate_scale = fs as f64 * (1.0 + tone_rate_ppm * 1e-6);
    let mut produced: u64 = 0;
    let mut stop_grace_deadline: Option<f64> = None;

    loop {
        router.drain_commands(cmd_rx);
        if should_stop_source(&router, stop, abort_now, &mut stop_grace_deadline) {
            break;
        }

        timer.sleep_ms(5);

        router.drain_commands(cmd_rx);
        if should_stop_source(&router, stop, abort_now, &mut stop_grace_deadline) {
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
            router.push_packet(stereo, chunk);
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
