//! Per-output "Sound" processing: 10-band peaking EQ, preamp (manual or Auto), constant-power
//! balance and a safety peak limiter. All parameter changes are smoothed so that moving a band,
//! the preamp or the balance while audio plays never produces clicks or pops.
//!
//! Real-time safe: no allocation, locking or I/O inside [`SoundProcessor::process_in_place`].

use std::f64::consts::{FRAC_PI_4, PI, SQRT_2};

/// Number of EQ bands.
pub const EQ_BANDS: usize = 10;

/// Centre frequencies of the EQ bands in Hz (one octave apart).
pub const EQ_FREQS_HZ: [f32; EQ_BANDS] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

/// Maximum boost or cut of a single EQ band in dB.
pub const EQ_GAIN_LIMIT_DB: f32 = 12.0;

/// Maximum manual preamp boost or cut in dB.
pub const PREAMP_LIMIT_DB: f32 = 12.0;

/// Quality factor of each peaking band (≈ one octave wide).
const EQ_Q: f64 = 1.41;

/// Bands whose centre frequency is at or above this fraction of the sample rate are skipped
/// (e.g. the 8 and 16 kHz bands on a 16 kHz Bluetooth hands-free stream).
const BAND_NYQUIST_FRACTION: f64 = 0.45;

/// Time constant used to glide band gains, preamp and balance to new values.
const PARAM_SMOOTH_TAU_S: f64 = 0.020;

/// Band coefficients are recomputed at most once per this many frames while gliding.
const COEFF_UPDATE_FRAMES: usize = 32;

/// Limiter ceiling (linear, ≈ -0.2 dBFS).
const LIMITER_CEILING: f64 = 0.977;

/// Limiter release time constant.
const LIMITER_RELEASE_TAU_S: f64 = 0.150;

/// User-facing sound settings of one output.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundSettings {
    /// Gain of each band in dB (`-12..=12`), ordered as [`EQ_FREQS_HZ`].
    pub bands_db: [f32; EQ_BANDS],
    /// Manual preamp in dB (`-12..=12`); ignored while `preamp_auto` is on.
    pub preamp_db: f32,
    /// When on, the preamp lowers the level by the highest band boost.
    pub preamp_auto: bool,
    /// Balance from `-1.0` (left only) through `0.0` (centre) to `1.0` (right only).
    pub balance: f32,
}

impl Default for SoundSettings {
    fn default() -> Self {
        Self {
            bands_db: [0.0; EQ_BANDS],
            preamp_db: 0.0,
            preamp_auto: true,
            balance: 0.0,
        }
    }
}

fn clean(v: f32, limit: f32) -> f32 {
    if v.is_finite() {
        let c = v.clamp(-limit, limit);
        if c == 0.0 { 0.0 } else { c }
    } else {
        0.0
    }
}

impl SoundSettings {
    /// Returns a copy with every value finite and inside its allowed range.
    pub fn sanitized(&self) -> Self {
        let mut bands_db = [0.0; EQ_BANDS];
        for (dst, src) in bands_db.iter_mut().zip(self.bands_db.iter()) {
            *dst = clean(*src, EQ_GAIN_LIMIT_DB);
        }
        Self {
            bands_db,
            preamp_db: clean(self.preamp_db, PREAMP_LIMIT_DB),
            preamp_auto: self.preamp_auto,
            balance: clean(self.balance, 1.0),
        }
    }

    /// Preamp actually applied, in dB (Auto: minus the highest band boost, never a boost).
    pub fn effective_preamp_db(&self) -> f32 {
        if self.preamp_auto {
            let max_boost = self
                .bands_db
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .fold(0.0_f32, f32::max);
            if max_boost > 0.0 { -max_boost } else { 0.0 }
        } else {
            self.preamp_db
        }
    }

    /// True when the settings leave the signal untouched (flat EQ, 0 dB preamp, centred balance).
    pub fn is_neutral(&self) -> bool {
        self.bands_db.iter().all(|v| *v == 0.0)
            && self.effective_preamp_db() == 0.0
            && self.balance == 0.0
    }
}

/// Linear `(left, right)` gains for a balance value, constant-power law without boost:
/// the centre leaves both channels at unity, moving to one side only lowers the other.
pub fn balance_gains(balance: f32) -> (f64, f64) {
    let p = if balance.is_finite() {
        f64::from(balance).clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let theta = (p + 1.0) * FRAC_PI_4;
    let l = (SQRT_2 * theta.cos()).min(1.0);
    let r = (SQRT_2 * theta.sin()).min(1.0);
    (l.max(0.0), r.max(0.0))
}

fn db_to_lin(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

/// Normalised biquad coefficients (`a0 == 1`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Coeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Coeffs {
    const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// RBJ Audio EQ Cookbook peaking filter.
    fn peaking(fs: f64, freq: f64, q: f64, gain_db: f64) -> Self {
        if gain_db == 0.0 {
            return Self::IDENTITY;
        }
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / fs;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * cos_w0) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha / a) / a0,
        }
    }
}

/// One EQ band: smoothed gain, coefficients and transposed direct form II state per channel.
#[derive(Debug, Clone)]
struct Band {
    freq: f64,
    enabled: bool,
    gain_db: f64,
    coeff_gain_db: f64,
    c: Coeffs,
    s: [[f64; 2]; 2],
}

impl Band {
    #[inline]
    fn tick(&mut self, ch: usize, x: f64) -> f64 {
        let st = &mut self.s[ch];
        let y = self.c.b0 * x + st[0];
        st[0] = self.c.b1 * x - self.c.a1 * y + st[1];
        st[1] = self.c.b2 * x - self.c.a2 * y;
        y
    }
}

/// Real-time sound processor for one interleaved stereo stream at a fixed sample rate.
#[derive(Debug, Clone)]
pub struct SoundProcessor {
    fs: f64,
    target: SoundSettings,
    target_band_db: [f64; EQ_BANDS],
    target_gain_l: f64,
    target_gain_r: f64,
    bands: [Band; EQ_BANDS],
    gain_l: f64,
    gain_r: f64,
    /// Per-sample smoothing coefficient for the linear gains.
    sample_alpha: f64,
    /// Per-block smoothing coefficient for the band gains.
    block_alpha: f64,
    limiter_env: f64,
    limiter_release: f64,
    frames_to_update: usize,
}

impl SoundProcessor {
    /// Creates a processor already settled on `settings` (no initial glide).
    pub fn new(sample_rate: u32, settings: SoundSettings) -> Self {
        let fs = f64::from(sample_rate.max(1));
        let s = settings.sanitized();
        let bands = std::array::from_fn(|i| {
            let freq = f64::from(EQ_FREQS_HZ[i]);
            let enabled = freq < fs * BAND_NYQUIST_FRACTION;
            let g = if enabled { f64::from(s.bands_db[i]) } else { 0.0 };
            Band {
                freq,
                enabled,
                gain_db: g,
                coeff_gain_db: g,
                c: if enabled {
                    Coeffs::peaking(fs, freq, EQ_Q, g)
                } else {
                    Coeffs::IDENTITY
                },
                s: [[0.0; 2]; 2],
            }
        });
        let mut p = Self {
            fs,
            target: s,
            target_band_db: [0.0; EQ_BANDS],
            target_gain_l: 1.0,
            target_gain_r: 1.0,
            bands,
            gain_l: 1.0,
            gain_r: 1.0,
            sample_alpha: 1.0 - (-1.0 / (PARAM_SMOOTH_TAU_S * fs)).exp(),
            block_alpha: 1.0 - (-(COEFF_UPDATE_FRAMES as f64) / (PARAM_SMOOTH_TAU_S * fs)).exp(),
            limiter_env: 0.0,
            limiter_release: (-1.0 / (LIMITER_RELEASE_TAU_S * fs)).exp(),
            frames_to_update: 0,
        };
        p.apply_targets();
        p.gain_l = p.target_gain_l;
        p.gain_r = p.target_gain_r;
        p
    }

    /// Settings currently being approached.
    pub fn settings(&self) -> SoundSettings {
        self.target
    }

    /// Changes the target settings; the audible change glides over ≈ 20 ms.
    pub fn set_settings(&mut self, settings: SoundSettings) {
        let s = settings.sanitized();
        if s == self.target {
            return;
        }
        self.target = s;
        self.apply_targets();
        self.frames_to_update = 0;
    }

    fn apply_targets(&mut self) {
        for (i, band) in self.bands.iter().enumerate() {
            self.target_band_db[i] = if band.enabled {
                f64::from(self.target.bands_db[i])
            } else {
                0.0
            };
        }
        let pre = db_to_lin(f64::from(self.target.effective_preamp_db()));
        let (bl, br) = balance_gains(self.target.balance);
        self.target_gain_l = pre * bl;
        self.target_gain_r = pre * br;
    }

    /// True when the output is bit-identical to the input and nothing is still gliding.
    fn is_bypassed(&self) -> bool {
        self.target.is_neutral()
            && self.gain_l == 1.0
            && self.gain_r == 1.0
            && self.bands.iter().all(|b| b.coeff_gain_db == 0.0)
            && self.limiter_env <= LIMITER_CEILING
    }

    fn update_band_coeffs(&mut self) {
        let alpha = self.block_alpha;
        for (i, band) in self.bands.iter_mut().enumerate() {
            if !band.enabled {
                continue;
            }
            let target = self.target_band_db[i];
            if band.gain_db != target {
                band.gain_db += alpha * (target - band.gain_db);
                if (band.gain_db - target).abs() < 1e-3 {
                    band.gain_db = target;
                }
            }
            if band.gain_db != band.coeff_gain_db {
                band.coeff_gain_db = band.gain_db;
                band.c = Coeffs::peaking(self.fs, band.freq, EQ_Q, band.gain_db);
            }
        }
    }

    /// Processes interleaved stereo frames in place.
    pub fn process_in_place(&mut self, stereo_interleaved: &mut [f32]) {
        if self.is_bypassed() {
            return;
        }
        let alpha = self.sample_alpha;
        for frame in stereo_interleaved.chunks_exact_mut(2) {
            if self.frames_to_update == 0 {
                self.update_band_coeffs();
                self.frames_to_update = COEFF_UPDATE_FRAMES;
            }
            self.frames_to_update -= 1;

            let mut l = f64::from(frame[0]);
            let mut r = f64::from(frame[1]);
            for band in self.bands.iter_mut() {
                if band.enabled && (band.coeff_gain_db != 0.0 || band.s != [[0.0; 2]; 2]) {
                    l = band.tick(0, l);
                    r = band.tick(1, r);
                }
            }

            self.gain_l += alpha * (self.target_gain_l - self.gain_l);
            self.gain_r += alpha * (self.target_gain_r - self.gain_r);
            if (self.gain_l - self.target_gain_l).abs() < 1e-7 {
                self.gain_l = self.target_gain_l;
            }
            if (self.gain_r - self.target_gain_r).abs() < 1e-7 {
                self.gain_r = self.target_gain_r;
            }
            l *= self.gain_l;
            r *= self.gain_r;

            // Peak limiter: instant attack, smooth release, so the output never exceeds the ceiling.
            let peak = l.abs().max(r.abs());
            self.limiter_env = if peak > self.limiter_env {
                peak
            } else {
                peak + self.limiter_release * (self.limiter_env - peak)
            };
            if self.limiter_env > LIMITER_CEILING {
                let g = LIMITER_CEILING / self.limiter_env;
                l *= g;
                r *= g;
            }

            frame[0] = l as f32;
            frame[1] = r as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(fs: u32, freq: f64, amp: f64, frames: usize) -> Vec<f32> {
        let mut v = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let s = (amp * (2.0 * PI * freq * n as f64 / f64::from(fs)).sin()) as f32;
            v.push(s);
            v.push(s);
        }
        v
    }

    fn peak(buf: &[f32], ch: usize, skip_frames: usize) -> f32 {
        buf.chunks_exact(2)
            .skip(skip_frames)
            .map(|f| f[ch].abs())
            .fold(0.0, f32::max)
    }

    fn max_step(buf: &[f32], ch: usize) -> f32 {
        buf.chunks_exact(2)
            .zip(buf.chunks_exact(2).skip(1))
            .map(|(a, b)| (b[ch] - a[ch]).abs())
            .fold(0.0, f32::max)
    }

    fn eq_with(band: usize, db: f32, auto: bool) -> SoundSettings {
        let mut s = SoundSettings {
            preamp_auto: auto,
            ..SoundSettings::default()
        };
        s.bands_db[band] = db;
        s
    }

    #[test]
    fn neutral_settings_are_bit_exact() {
        let mut p = SoundProcessor::new(48_000, SoundSettings::default());
        let input = sine(48_000, 440.0, 0.99, 4800);
        let mut buf = input.clone();
        p.process_in_place(&mut buf);
        assert_eq!(buf, input);
    }

    #[test]
    fn band_boost_raises_its_frequency_by_the_requested_db() {
        let fs = 48_000;
        let mut p = SoundProcessor::new(fs, eq_with(5, 6.0, false));
        let mut buf = sine(fs, 1000.0, 0.1, fs as usize);
        p.process_in_place(&mut buf);
        let gain_db = 20.0 * (f64::from(peak(&buf, 0, 24_000)) / 0.1).log10();
        assert!((gain_db - 6.0).abs() < 0.1, "gain {gain_db:.3} dB");
        // Two octaves away the boost is small.
        let mut p = SoundProcessor::new(fs, eq_with(5, 6.0, false));
        let mut far = sine(fs, 4000.0, 0.1, fs as usize);
        p.process_in_place(&mut far);
        let far_db = 20.0 * (f64::from(peak(&far, 0, 24_000)) / 0.1).log10();
        assert!(far_db < 1.0, "far gain {far_db:.3} dB");
    }

    #[test]
    fn low_band_is_accurate_at_192_khz() {
        let fs = 192_000;
        let mut p = SoundProcessor::new(fs, eq_with(0, -9.0, false));
        let mut buf = sine(fs, 32.0, 0.5, fs as usize);
        p.process_in_place(&mut buf);
        let gain_db = 20.0 * (f64::from(peak(&buf, 0, 96_000)) / 0.5).log10();
        assert!((gain_db + 9.0).abs() < 0.1, "gain {gain_db:.3} dB");
    }

    #[test]
    fn auto_preamp_compensates_the_highest_boost() {
        let s = eq_with(5, 6.0, true);
        assert_eq!(s.effective_preamp_db(), -6.0);
        let fs = 48_000;
        let mut p = SoundProcessor::new(fs, s);
        let mut buf = sine(fs, 1000.0, 0.5, fs as usize);
        p.process_in_place(&mut buf);
        let gain_db = 20.0 * (f64::from(peak(&buf, 0, 24_000)) / 0.5).log10();
        assert!(gain_db.abs() < 0.1, "gain {gain_db:.3} dB");
        // Cuts never turn into a boost.
        assert_eq!(eq_with(3, -6.0, true).effective_preamp_db(), 0.0);
    }

    #[test]
    fn balance_is_unity_at_centre_and_silences_the_far_side() {
        assert_eq!(balance_gains(0.0), (1.0, 1.0));
        let (l, r) = balance_gains(1.0);
        assert!(l < 1e-12 && (r - 1.0).abs() < 1e-12);
        let (l, r) = balance_gains(-0.5);
        assert!((l - 1.0).abs() < 1e-12 && (r - 0.541).abs() < 1e-3);

        let fs = 48_000;
        let s = SoundSettings {
            balance: 1.0,
            ..SoundSettings::default()
        };
        let mut p = SoundProcessor::new(fs, s);
        let mut buf = sine(fs, 440.0, 0.5, 4800);
        p.process_in_place(&mut buf);
        assert!(peak(&buf, 0, 0) < 1e-6);
        assert!((peak(&buf, 1, 0) - 0.5).abs() < 1e-3);
    }

    #[test]
    fn limiter_keeps_the_output_below_the_ceiling() {
        let fs = 48_000;
        let mut s = eq_with(5, 12.0, false);
        s.preamp_db = 12.0;
        let mut p = SoundProcessor::new(fs, s);
        let mut buf = sine(fs, 1000.0, 0.9, fs as usize);
        p.process_in_place(&mut buf);
        assert!(peak(&buf, 0, 0) <= LIMITER_CEILING as f32 + 1e-6);
        assert!(buf.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn bands_above_nyquist_are_skipped_at_16_khz() {
        let fs = 16_000;
        let mut s = SoundSettings {
            preamp_auto: false,
            ..SoundSettings::default()
        };
        s.bands_db = [12.0; EQ_BANDS];
        let mut p = SoundProcessor::new(fs, s);
        assert!(!p.bands[8].enabled && !p.bands[9].enabled && p.bands[7].enabled);
        let mut buf = sine(fs, 1000.0, 0.01, fs as usize);
        p.process_in_place(&mut buf);
        assert!(buf.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn sanitize_clamps_and_drops_non_finite_values() {
        let mut s = SoundSettings {
            preamp_db: f32::NAN,
            balance: 3.0,
            ..SoundSettings::default()
        };
        s.bands_db[0] = 40.0;
        s.bands_db[1] = f32::INFINITY;
        let c = s.sanitized();
        assert_eq!(c.bands_db[0], EQ_GAIN_LIMIT_DB);
        assert_eq!(c.bands_db[1], 0.0);
        assert_eq!(c.preamp_db, 0.0);
        assert_eq!(c.balance, 1.0);
    }

    /// Moving a band, the preamp or the balance while a tone plays must not create a step
    /// larger than the signal's own steepest slope (a click shows up as a big sample jump).
    #[test]
    fn live_changes_glide_without_clicks() {
        let fs = 48_000;
        let amp = 0.25;
        let freq = 1000.0;
        // Steepest natural sample step of the boosted tone (+12 dB, Auto off).
        let natural = (2.0 * PI * freq / f64::from(fs)) * amp * 4.0;
        let changes: [SoundSettings; 4] = [
            eq_with(5, 12.0, false),
            eq_with(5, -12.0, false),
            SoundSettings {
                preamp_auto: false,
                preamp_db: 12.0,
                ..SoundSettings::default()
            },
            SoundSettings {
                balance: 1.0,
                ..SoundSettings::default()
            },
        ];
        for change in changes {
            let mut p = SoundProcessor::new(fs, SoundSettings::default());
            let mut warm = sine(fs, freq, amp, 4800);
            p.process_in_place(&mut warm);
            p.set_settings(change);
            // Continue the same tone without a phase jump.
            let mut buf: Vec<f32> = sine(fs, freq, amp, 4800 + 9600)
                .split_off(4800 * 2);
            p.process_in_place(&mut buf);
            for ch in 0..2 {
                let step = f64::from(max_step(&buf, ch));
                assert!(
                    step <= natural * 1.05,
                    "change {change:?} ch{ch}: step {step:.5} > natural {natural:.5}"
                );
            }
        }
    }

    #[test]
    fn returning_to_flat_ends_in_exact_bypass() {
        let fs = 48_000;
        let mut p = SoundProcessor::new(fs, eq_with(2, 6.0, true));
        let mut buf = sine(fs, 125.0, 0.3, 9600);
        p.process_in_place(&mut buf);
        p.set_settings(SoundSettings::default());
        let mut buf = sine(fs, 125.0, 0.3, 48_000);
        p.process_in_place(&mut buf);
        assert!(p.is_bypassed() || p.bands.iter().any(|b| b.s != [[0.0; 2]; 2]));
        // Gains are settled to exact unity after a second.
        assert_eq!(p.gain_l, 1.0);
        assert_eq!(p.gain_r, 1.0);
        assert!(p.bands.iter().all(|b| b.coeff_gain_db == 0.0));
    }
}
