//! Deterministic test tone generators (sine, click, beep) and standalone device test playback.

use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::devices::{Dir, find_device};
use crate::{com, rt, stream};

/// Supported test tone waveforms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ToneKind {
    Sine { freq_hz: f32 },
    Click,
    Beep,
}

/// Deterministic, sample-index-based test tone generator.
pub struct ToneGen {
    kind: ToneKind,
    sample_rate: u32,
    peak: f64,
    sample_idx: u64,
}

impl ToneGen {
    /// Creates a new tone generator. `level_dbfs` is clamped to at most `-6.0` dBFS for speaker safety.
    pub fn new(kind: ToneKind, sample_rate: u32, level_dbfs: f32) -> Self {
        let clamped_db = level_dbfs.min(-6.0) as f64;
        let peak = 10.0_f64.powf(clamped_db / 20.0);
        Self {
            kind,
            sample_rate: sample_rate.max(1),
            peak,
            sample_idx: 0,
        }
    }

    /// Generates the next mono sample.
    pub fn next_sample(&mut self) -> f32 {
        let idx = self.sample_idx;
        self.sample_idx = self.sample_idx.wrapping_add(1);
        let sr = self.sample_rate as f64;

        let value = match self.kind {
            ToneKind::Sine { freq_hz } => {
                let cycles = (idx as f64) * (freq_hz as f64) / sr;
                let phase = 2.0 * PI * cycles.fract();
                self.peak * phase.sin()
            }
            ToneKind::Click => {
                let period = (0.5 * sr).round().max(1.0) as u64;
                let burst = (0.005 * sr).round().max(1.0) as u64;
                let fade = (0.001 * sr).round() as u64;
                burst_sample(idx, sr, 2000.0, period, burst, fade, self.peak)
            }
            ToneKind::Beep => {
                let period = self.sample_rate.max(1) as u64;
                let burst = (0.100 * sr).round().max(1.0) as u64;
                let fade = (0.005 * sr).round() as u64;
                burst_sample(idx, sr, 1000.0, period, burst, fade, self.peak)
            }
        };

        value as f32
    }

    /// Fills an interleaved buffer with identical mono samples on every channel.
    pub fn fill_interleaved(&mut self, out: &mut [f32], channels: usize) {
        if channels == 0 {
            out.fill(0.0);
            return;
        }
        for frame in out.chunks_mut(channels) {
            let s = self.next_sample();
            frame.fill(s);
        }
    }
}

/// Initializes COM MTA, opens a shared-mode render stream on `device_query`, plays the
/// test tone for `duration` (or until `stop` becomes `true`) with a ~10 ms fade-out,
/// and closes the stream cleanly.
pub fn play_on_device(
    device_query: &str,
    kind: ToneKind,
    level_db: f32,
    duration: Duration,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    if !level_db.is_finite() {
        anyhow::bail!("test tone level_db must be finite, got {level_db}");
    }
    if let ToneKind::Sine { freq_hz } = kind
        && (!freq_hz.is_finite() || freq_hz <= 0.0)
    {
        anyhow::bail!("sine frequency must be finite and > 0 Hz, got {freq_hz}");
    }

    com::init_mta()?;
    let dev = find_device(Dir::Render, device_query)?;
    let stream = stream::open_render_f32(&dev, 20)?;

    if duration.is_zero() || stop.load(Ordering::Acquire) {
        return Ok(());
    }

    let sr = stream.format.sample_rate;
    let channels = stream.format.channels as usize;
    let _mmcss = rt::boost_current_thread();

    let target_frames = (duration.as_secs_f64() * f64::from(sr)).round().max(1.0) as u64;
    let fade_frames = ((0.010 * f64::from(sr)).round() as usize)
        .max(1)
        .min(target_frames as usize);
    let fade_start_frame = target_frames - fade_frames as u64;
    let drain_silence_target = (stream.buffer_frames as usize).max(1);

    let mut state = DeviceToneState {
        tone: ToneGen::new(kind, sr, level_db),
        channels,
        fade_frames,
        fade_start_frame,
        tone_frames_written: 0,
        fading: false,
        fade_pos: 0,
        silence_written_after_fade: 0,
    };
    let mut buf = vec![0.0_f32; (stream.buffer_frames as usize).max(1) * channels];

    let initial = stream.available_frames()? as usize;
    if initial > 0 {
        let len = initial * channels;
        if buf.len() < len {
            buf.resize(len, 0.0);
        }
        state.fill_chunk(&mut buf[..len], initial, stop.load(Ordering::Acquire));
        stream.write_f32(&buf[..len])?;
    }

    stream.start()?;

    let mut drain_deadline: Option<Instant> = None;
    let res = (|| -> anyhow::Result<()> {
        while state.silence_written_after_fade < drain_silence_target {
            if let Some(deadline) = drain_deadline
                && Instant::now() >= deadline
            {
                break;
            }
            let _ = stream.wait_event(50)?;
            let avail = stream.available_frames()? as usize;
            if avail == 0 {
                if state.fade_done() && drain_deadline.is_none() {
                    drain_deadline = Some(Instant::now() + Duration::from_millis(120));
                }
                continue;
            }
            let len = avail * channels;
            if buf.len() < len {
                buf.resize(len, 0.0);
            }
            state.fill_chunk(&mut buf[..len], avail, stop.load(Ordering::Acquire));
            stream.write_f32(&buf[..len])?;
            if state.fade_done() && drain_deadline.is_none() {
                drain_deadline = Some(Instant::now() + Duration::from_millis(120));
            }
        }
        Ok(())
    })();

    let _ = stream.stop();
    res
}

struct DeviceToneState {
    tone: ToneGen,
    channels: usize,
    fade_frames: usize,
    fade_start_frame: u64,
    tone_frames_written: u64,
    fading: bool,
    fade_pos: usize,
    silence_written_after_fade: usize,
}

impl DeviceToneState {
    fn fade_done(&self) -> bool {
        self.fading && self.fade_pos >= self.fade_frames
    }

    fn fill_chunk(&mut self, out: &mut [f32], frames: usize, stop_now: bool) {
        if !self.fading && stop_now {
            self.fading = true;
            self.fade_pos = if self.tone_frames_written >= self.fade_start_frame {
                (self.tone_frames_written - self.fade_start_frame) as usize
            } else {
                0
            };
        }

        for frame_idx in 0..frames {
            if !self.fading && self.tone_frames_written >= self.fade_start_frame {
                self.fading = true;
                self.fade_pos = 0;
            }

            let sample = if !self.fading {
                self.tone_frames_written += 1;
                self.tone.next_sample()
            } else if self.fade_pos < self.fade_frames {
                let gain = (self.fade_frames - 1 - self.fade_pos) as f32 / (self.fade_frames as f32);
                self.fade_pos += 1;
                self.tone_frames_written += 1;
                self.tone.next_sample() * gain
            } else {
                self.silence_written_after_fade += 1;
                0.0
            };

            let start = frame_idx * self.channels;
            out[start..start + self.channels].fill(sample);
        }
    }
}

fn burst_sample(
    idx: u64,
    sr: f64,
    freq_hz: f64,
    period_samples: u64,
    burst_samples: u64,
    fade_samples: u64,
    peak: f64,
) -> f64 {
    let pos = idx % period_samples;
    if pos >= burst_samples {
        return 0.0;
    }

    let env = if fade_samples > 0 && pos < fade_samples {
        0.5 * (1.0 - (PI * (pos as f64) / (fade_samples as f64)).cos())
    } else if fade_samples > 0 && pos >= burst_samples.saturating_sub(fade_samples) {
        let rem = burst_samples - 1 - pos;
        0.5 * (1.0 - (PI * (rem as f64) / (fade_samples as f64)).cos())
    } else {
        1.0
    };

    let phase = 2.0 * PI * freq_hz * (pos as f64) / sr;
    peak * env * phase.sin()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_click_period(sr: u32) {
        let expected_period = (0.5 * sr as f64).round() as usize;
        let burst_len = (0.005 * sr as f64).round() as usize;
        let mut tone = ToneGen::new(ToneKind::Click, sr, -20.0);
        let samples: Vec<f32> = (0..expected_period * 3).map(|_| tone.next_sample()).collect();

        // First burst starts at sample 0 and has non-zero energy.
        let peak0 = samples[..burst_len]
            .iter()
            .fold(0.0_f32, |m, &s| m.max(s.abs()));
        let expected_peak = 10.0_f32.powf(-20.0 / 20.0);
        assert!(
            (peak0 - expected_peak).abs() < 1e-3,
            "sr={sr}: peak0={peak0}, expected={expected_peak}"
        );

        // Silence between burst 0 and burst 1.
        assert!(
            samples[burst_len..expected_period]
                .iter()
                .all(|&s| s == 0.0),
            "sr={sr}: expected exact silence between clicks"
        );

        // Second burst starts at exact period sample index (sample 0 of burst is sin(0)=0, sample 1 > 0).
        assert_eq!(samples[expected_period], 0.0);
        assert!(samples[expected_period + 1].abs() > 0.0);

        // Third burst starts at 2 * expected_period.
        assert_eq!(samples[expected_period * 2 - 1], 0.0);
        assert!(samples[expected_period * 2 + 1].abs() > 0.0);
    }

    #[test]
    fn click_period_44100() {
        assert_click_period(44_100);
    }

    #[test]
    fn click_period_48000() {
        assert_click_period(48_000);
    }

    #[test]
    fn click_peak_matches_level() {
        let mut tone = ToneGen::new(ToneKind::Click, 48_000, -12.0);
        let burst_len = (0.005 * 48_000.0_f64).round() as usize;
        let peak = (0..burst_len)
            .map(|_| tone.next_sample().abs())
            .fold(0.0_f32, f32::max);
        let expected = 10.0_f32.powf(-12.0 / 20.0);
        assert!((peak - expected).abs() < 1e-3, "peak={peak}, expected={expected}");
    }

    #[test]
    fn level_clamped_at_minus_6_dbfs() {
        let mut tone = ToneGen::new(ToneKind::Sine { freq_hz: 1000.0 }, 48_000, 0.0);
        let peak = (0..480)
            .map(|_| tone.next_sample().abs())
            .fold(0.0_f32, f32::max);
        let max_allowed = 10.0_f32.powf(-6.0 / 20.0);
        assert!(
            (peak - max_allowed).abs() < 1e-4,
            "peak={peak}, max_allowed={max_allowed}"
        );
    }

    #[test]
    fn silence_between_clicks() {
        let sr = 48_000;
        let period = (0.5 * sr as f64).round() as usize;
        let burst = (0.005 * sr as f64).round() as usize;
        let mut tone = ToneGen::new(ToneKind::Click, sr, -20.0);
        for i in 0..period * 2 {
            let s = tone.next_sample();
            if i % period >= burst {
                assert_eq!(s, 0.0, "non-zero sample at index {i}: {s}");
            }
        }
    }
}
