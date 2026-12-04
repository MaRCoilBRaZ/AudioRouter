//! Pure pre-allocated source-side test tone mixing with ±1.0 limiting and per-output targeting.

use std::time::Duration;

use crate::engine::{OutputId, TestToneTarget};
use crate::tone::{ToneGen, ToneKind};

struct ActiveTone {
    target: TestToneTarget,
    tone_gen: ToneGen,
    remaining_frames: Option<u64>,
}

/// View of the stereo packet to push into each output ring after test tone injection.
pub enum ToneDispatch<'a> {
    Uniform(&'a [f32]),
    Targeted {
        target: OutputId,
        base: &'a [f32],
        targeted: &'a [f32],
    },
}

impl<'a> ToneDispatch<'a> {
    /// Returns the stereo sample slice intended for `id`.
    pub fn slice_for(&self, id: OutputId) -> &[f32] {
        match self {
            Self::Uniform(s) => s,
            Self::Targeted {
                target,
                base,
                targeted,
            } => {
                if *target == id {
                    targeted
                } else {
                    base
                }
            }
        }
    }
}

/// Pure, pre-allocated test tone mixer injected on the source thread prior to ring pushes.
pub struct ToneMixer {
    sample_rate: u32,
    active: Option<ActiveTone>,
    tone_buf: Vec<f32>,
    mixed_buf: Vec<f32>,
}

impl ToneMixer {
    /// Creates a mixer for `sample_rate` with pre-allocated scratch buffers for `capacity_frames`.
    pub fn new(sample_rate: u32, capacity_frames: usize) -> Self {
        let cap_samples = capacity_frames.max(1) * 2;
        Self {
            sample_rate: sample_rate.max(1),
            active: None,
            tone_buf: vec![0.0; cap_samples],
            mixed_buf: vec![0.0; cap_samples],
        }
    }

    /// Starts or replaces the active test tone.
    pub fn start(
        &mut self,
        target: TestToneTarget,
        kind: ToneKind,
        level_db: f32,
        duration: Option<Duration>,
    ) {
        let remaining_frames = duration
            .map(|d| (d.as_secs_f64() * f64::from(self.sample_rate)).round().max(0.0) as u64);
        if remaining_frames == Some(0) {
            self.active = None;
            return;
        }
        self.active = Some(ActiveTone {
            target,
            tone_gen: ToneGen::new(kind, self.sample_rate, level_db),
            remaining_frames,
        });
    }

    /// Stops any active test tone immediately.
    pub fn stop(&mut self) {
        self.active = None;
    }

    /// Returns the currently active test tone target, if any.
    #[cfg(test)]
    pub fn active_target(&self) -> Option<TestToneTarget> {
        self.active.as_ref().map(|t| t.target)
    }

    /// Mixes the active test tone onto `stereo` (interleaved L/R) with `[-1.0, 1.0]` clamping.
    ///
    /// - For [`TestToneTarget::All`], modifies `stereo` in place and returns [`ToneDispatch::Uniform`].
    /// - For [`TestToneTarget::Output`], leaves `stereo` untouched and writes the mixed signal into
    ///   a pre-allocated buffer returned via [`ToneDispatch::Targeted`].
    pub fn mix_packet<'a>(&'a mut self, stereo: &'a mut [f32]) -> ToneDispatch<'a> {
        let frames = stereo.len() / 2;
        let len = frames * 2;
        if frames == 0 {
            return ToneDispatch::Uniform(&stereo[..0]);
        }

        let Some(active) = self.active.as_mut() else {
            return ToneDispatch::Uniform(&stereo[..len]);
        };

        let tone_frames = match active.remaining_frames {
            Some(rem) => frames.min(rem as usize),
            None => frames,
        };

        let target = active.target;
        let dispatch = match target {
            TestToneTarget::All => {
                for f in 0..tone_frames {
                    let s = active.tone_gen.next_sample();
                    let l_idx = f * 2;
                    let r_idx = l_idx + 1;
                    stereo[l_idx] = (stereo[l_idx] + s).clamp(-1.0, 1.0);
                    stereo[r_idx] = (stereo[r_idx] + s).clamp(-1.0, 1.0);
                }
                ToneDispatch::Uniform(&stereo[..len])
            }
            TestToneTarget::Output(id) => {
                if self.tone_buf.len() < tone_frames * 2 {
                    self.tone_buf.resize(tone_frames * 2, 0.0);
                }
                if self.mixed_buf.len() < len {
                    self.mixed_buf.resize(len, 0.0);
                }

                for f in 0..tone_frames {
                    let s = active.tone_gen.next_sample();
                    let l_idx = f * 2;
                    self.tone_buf[l_idx] = s;
                    self.tone_buf[l_idx + 1] = s;
                }

                self.mixed_buf[..len].copy_from_slice(&stereo[..len]);
                for i in 0..(tone_frames * 2) {
                    self.mixed_buf[i] = (self.mixed_buf[i] + self.tone_buf[i]).clamp(-1.0, 1.0);
                }

                ToneDispatch::Targeted {
                    target: id,
                    base: &stereo[..len],
                    targeted: &self.mixed_buf[..len],
                }
            }
        };

        if let Some(rem) = active.remaining_frames.as_mut() {
            *rem = rem.saturating_sub(tone_frames as u64);
            if *rem == 0 {
                self.active = None;
            }
        }

        dispatch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_mix_clamps_to_plus_minus_one() {
        let mut mixer = ToneMixer::new(48_000, 512);
        // 1000 Hz sine at -6 dBFS (~0.5012 peak).
        mixer.start(
            TestToneTarget::All,
            ToneKind::Sine { freq_hz: 1000.0 },
            -6.0,
            None,
        );

        // Construct 48 frames (1 full 1 kHz cycle at 48 kHz) alternating +0.9 and -0.9.
        let mut stereo = vec![0.0_f32; 48 * 2];
        for f in 0..48 {
            let base = if f < 24 { 0.9 } else { -0.9 };
            stereo[f * 2] = base;
            stereo[f * 2 + 1] = base;
        }

        let dispatch = mixer.mix_packet(&mut stereo);
        let mixed = dispatch.slice_for(OutputId(0));

        assert!(mixed.iter().all(|&s| (-1.0..=1.0).contains(&s)));
        // At frame 12 (sin(pi/2) = +1.0): 0.9 + 0.5012 -> clamped to +1.0.
        assert!((mixed[12 * 2] - 1.0).abs() < 1e-6);
        // At frame 36 (sin(3*pi/2) = -1.0): -0.9 - 0.5012 -> clamped to -1.0.
        assert!((mixed[36 * 2] + 1.0).abs() < 1e-6);
    }

    #[test]
    fn tone_only_applied_to_targeted_output_copy() {
        let mut mixer = ToneMixer::new(48_000, 512);
        mixer.start(
            TestToneTarget::Output(OutputId(2)),
            ToneKind::Sine { freq_hz: 1000.0 },
            -6.0,
            None,
        );

        let original = vec![0.25_f32; 48 * 2];
        let mut stereo = original.clone();
        let dispatch = mixer.mix_packet(&mut stereo);

        // Non-targeted outputs must receive the exact untouched signal.
        assert_eq!(dispatch.slice_for(OutputId(0)), original.as_slice());
        assert_eq!(dispatch.slice_for(OutputId(1)), original.as_slice());

        // Targeted output must differ from the original signal (sine peak at frame 12).
        let targeted = dispatch.slice_for(OutputId(2));
        assert!((targeted[12 * 2] - 0.25).abs() > 0.4);
    }

    #[test]
    fn tone_duration_expires_after_exact_sample_count() {
        let mut mixer = ToneMixer::new(1000, 256);
        // 10 ms at 1000 Hz = 10 frames; use 250 Hz sine so frame 1 is sin(pi/2) = +1.0.
        mixer.start(
            TestToneTarget::All,
            ToneKind::Sine { freq_hz: 250.0 },
            -6.0,
            Some(Duration::from_millis(10)),
        );
        assert_eq!(mixer.active_target(), Some(TestToneTarget::All));

        // First packet of 6 frames: all 6 frames receive the tone, 4 frames remain.
        let mut p1 = vec![0.0_f32; 6 * 2];
        let d1 = mixer.mix_packet(&mut p1);
        assert!(d1.slice_for(OutputId(0))[1 * 2].abs() > 0.4);
        assert_eq!(mixer.active_target(), Some(TestToneTarget::All));

        // Second packet of 8 frames: first 4 frames receive the tone, last 4 stay 0.0, tone expires.
        let mut p2 = vec![0.0_f32; 8 * 2];
        let d2 = mixer.mix_packet(&mut p2);
        let s2 = d2.slice_for(OutputId(0));
        // Frame 3 of p2 (sample index 9 total) has sin(2*pi*250*9/1000) = sin(4.5*pi) = +1.0.
        assert!(s2[3 * 2].abs() > 0.4);
        // Frames 4..8 must be untouched silence.
        assert!(s2[4 * 2..].iter().all(|&x| x == 0.0));
        assert_eq!(mixer.active_target(), None);

        // Subsequent packet receives zero tone.
        let mut p3 = vec![0.125_f32; 4 * 2];
        let d3 = mixer.mix_packet(&mut p3);
        assert!(d3.slice_for(OutputId(0)).iter().all(|&x| x == 0.125));
    }

    #[test]
    fn tone_start_replaces_existing_tone() {
        let mut mixer = ToneMixer::new(48_000, 256);
        mixer.start(TestToneTarget::All, ToneKind::Beep, -18.0, None);
        assert_eq!(mixer.active_target(), Some(TestToneTarget::All));

        mixer.start(
            TestToneTarget::Output(OutputId(5)),
            ToneKind::Sine { freq_hz: 1000.0 },
            -12.0,
            Some(Duration::from_secs(1)),
        );
        assert_eq!(mixer.active_target(), Some(TestToneTarget::Output(OutputId(5))));

        let original = vec![0.0_f32; 48 * 2];
        let mut stereo = original.clone();
        let dispatch = mixer.mix_packet(&mut stereo);
        assert_eq!(dispatch.slice_for(OutputId(0)), original.as_slice());
        assert!(dispatch.slice_for(OutputId(5))[12 * 2].abs() > 0.2);
    }
}
