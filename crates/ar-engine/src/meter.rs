//! Per-channel peak and RMS audio level metering.

const FLOOR_DBFS: f32 = -120.0;

/// Snapshot of peak and RMS levels returned by [`Meter::take`].
#[derive(Debug, Clone, PartialEq)]
pub struct MeterReading {
    pub peak_dbfs: Vec<f32>,
    pub rms_dbfs: Vec<f32>,
    pub frames: u64,
}

/// Accumulates peak and RMS levels per channel over interleaved `f32` audio.
pub struct Meter {
    channels: usize,
    peaks: Vec<f32>,
    sum_sq: Vec<f64>,
    frames: u64,
}

impl Meter {
    /// Creates a new meter for `channels` channels.
    pub fn new(channels: usize) -> Self {
        Self {
            channels,
            peaks: vec![0.0; channels],
            sum_sq: vec![0.0; channels],
            frames: 0,
        }
    }

    /// Pushes interleaved `f32` frames into the meter.
    pub fn push_interleaved(&mut self, data: &[f32]) {
        if self.channels == 0 {
            return;
        }
        for frame in data.chunks_exact(self.channels) {
            self.frames += 1;
            for (ch, &sample) in frame.iter().enumerate() {
                let abs = sample.abs();
                if abs > self.peaks[ch] {
                    self.peaks[ch] = abs;
                }
                let s = sample as f64;
                self.sum_sq[ch] += s * s;
            }
        }
    }

    /// Returns the accumulated peak/RMS readings in dBFS (floored at -120 dBFS) and resets state.
    pub fn take(&mut self) -> MeterReading {
        let mut peak_dbfs = Vec::with_capacity(self.channels);
        let mut rms_dbfs = Vec::with_capacity(self.channels);

        if self.frames == 0 {
            peak_dbfs.resize(self.channels, FLOOR_DBFS);
            rms_dbfs.resize(self.channels, FLOOR_DBFS);
        } else {
            let inv_frames = 1.0 / (self.frames as f64);
            for ch in 0..self.channels {
                peak_dbfs.push(amp_to_dbfs(self.peaks[ch] as f64));
                let rms = (self.sum_sq[ch] * inv_frames).sqrt();
                rms_dbfs.push(amp_to_dbfs(rms));
            }
        }

        let frames = self.frames;
        self.peaks.fill(0.0);
        self.sum_sq.fill(0.0);
        self.frames = 0;

        MeterReading {
            peak_dbfs,
            rms_dbfs,
            frames,
        }
    }
}

fn amp_to_dbfs(amp: f64) -> f32 {
    if amp <= 1e-6 {
        FLOOR_DBFS
    } else {
        (20.0 * amp.log10()).max(FLOOR_DBFS as f64) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn sine_minus_20_dbfs_peak_and_rms() {
        let mut meter = Meter::new(2);
        let amp = 10.0_f64.powf(-20.0 / 20.0);
        let mut buf = Vec::with_capacity(4800 * 2);
        for i in 0..4800 {
            let s = (amp * (2.0 * PI * 1000.0 * (i as f64) / 48_000.0).sin()) as f32;
            buf.push(s);
            buf.push(s);
        }
        meter.push_interleaved(&buf);
        let reading = meter.take();
        assert_eq!(reading.frames, 4800);
        for ch in 0..2 {
            assert!(
                (reading.peak_dbfs[ch] - (-20.0)).abs() <= 0.1,
                "ch{ch} peak={}",
                reading.peak_dbfs[ch]
            );
            assert!(
                (reading.rms_dbfs[ch] - (-23.01)).abs() <= 0.1,
                "ch{ch} rms={}",
                reading.rms_dbfs[ch]
            );
        }

        // take() resets the meter
        let after = meter.take();
        assert_eq!(after.frames, 0);
        assert_eq!(after.peak_dbfs, vec![-120.0, -120.0]);
    }

    #[test]
    fn silence_is_minus_120_dbfs() {
        let mut meter = Meter::new(2);
        meter.push_interleaved(&[0.0; 1024]);
        let reading = meter.take();
        assert_eq!(reading.frames, 512);
        assert_eq!(reading.peak_dbfs, vec![-120.0, -120.0]);
        assert_eq!(reading.rms_dbfs, vec![-120.0, -120.0]);
    }
}
