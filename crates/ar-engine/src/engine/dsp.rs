//! Pre-allocated real-time DSP building blocks: delay line, smoothed gain, channel mapping, stereo FIFO.

/// Pre-allocated interleaved stereo delay line operating at the output device sample rate.
#[derive(Debug, Clone)]
pub struct DelayLine {
    sample_rate: u32,
    max_frames: usize,
    cap_frames: usize,
    buf: Vec<f32>,
    head: usize,
    len: usize,
}

impl DelayLine {
    /// Creates a pre-allocated stereo delay line with maximum capacity `max_offset_ms`.
    pub fn new(sample_rate: u32, max_offset_ms: f64, initial_offset_ms: f64) -> Self {
        let sr = sample_rate.max(1);
        let max_frames = ((max_offset_ms.max(0.0) / 1000.0) * sr as f64).round() as usize;
        let cap_frames = max_frames + 1;
        let mut dl = Self {
            sample_rate: sr,
            max_frames,
            cap_frames,
            buf: vec![0.0; cap_frames * 2],
            head: 0,
            len: 0,
        };
        dl.set_offset_ms(initial_offset_ms);
        dl
    }

    /// Returns the current configured delay in device-rate frames.
    pub fn delay_frames(&self) -> usize {
        self.len
    }

    /// Returns the current configured delay in milliseconds.
    pub fn offset_ms(&self) -> f64 {
        (self.len as f64 / self.sample_rate as f64) * 1000.0
    }

    /// Changes the delay offset in milliseconds (`0..=max`), applying immediately.
    ///
    /// Increases insert silence at the read side; decreases discard the oldest queued frames.
    pub fn set_offset_ms(&mut self, offset_ms: f64) {
        if !offset_ms.is_finite() {
            return;
        }
        let target = ((offset_ms.max(0.0) / 1000.0) * self.sample_rate as f64).round() as usize;
        self.set_delay_frames(target);
    }

    /// Changes the delay in device-rate frames (`0..=max_frames`), applying immediately.
    pub fn set_delay_frames(&mut self, new_delay_frames: usize) {
        let target = new_delay_frames.min(self.max_frames);
        if target > self.len {
            let delta = target - self.len;
            for _ in 0..delta {
                self.head = if self.head == 0 {
                    self.cap_frames - 1
                } else {
                    self.head - 1
                };
                let idx = self.head * 2;
                self.buf[idx] = 0.0;
                self.buf[idx + 1] = 0.0;
            }
            self.len = target;
        } else if target < self.len {
            let delta = self.len - target;
            self.head = (self.head + delta) % self.cap_frames;
            self.len = target;
        }
    }

    /// Processes interleaved stereo frames in place (`samples.len()` must be even).
    pub fn process_in_place(&mut self, stereo_interleaved: &mut [f32]) {
        if self.len == 0 {
            return;
        }
        for frame in stereo_interleaved.chunks_exact_mut(2) {
            let tail = (self.head + self.len) % self.cap_frames;
            let tail_idx = tail * 2;
            self.buf[tail_idx] = frame[0];
            self.buf[tail_idx + 1] = frame[1];

            let head_idx = self.head * 2;
            frame[0] = self.buf[head_idx];
            frame[1] = self.buf[head_idx + 1];
            self.head = (self.head + 1) % self.cap_frames;
        }
    }
}

/// First-order exponential gain smoother to avoid zipper noise on volume/mute changes.
#[derive(Debug, Clone)]
pub struct SmoothedGain {
    current: f32,
    target: f32,
    coeff: f32,
}

impl SmoothedGain {
    /// Creates a gain smoother with the specified time constant `tau_s` (e.g. `0.010` for ~10 ms).
    pub fn new(sample_rate: u32, tau_s: f64, initial_gain: f32) -> Self {
        let sr = sample_rate.max(1) as f64;
        let coeff = if tau_s > 0.0 {
            (1.0 - (-1.0 / (tau_s * sr)).exp()) as f32
        } else {
            1.0
        };
        let g = initial_gain.max(0.0);
        Self {
            current: g,
            target: g,
            coeff,
        }
    }

    /// Sets the new target linear amplitude gain.
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target.max(0.0);
        }
    }

    /// Applies the smoothed gain in place to interleaved stereo frames.
    pub fn apply_in_place(&mut self, stereo_interleaved: &mut [f32]) {
        if (self.current - self.target).abs() < 1e-6 {
            self.current = self.target;
            if (self.current - 1.0).abs() < 1e-6 {
                return;
            }
            for sample in stereo_interleaved.iter_mut() {
                *sample *= self.current;
            }
            return;
        }

        let target = self.target;
        let coeff = self.coeff;
        let mut cur = self.current;
        for frame in stereo_interleaved.chunks_exact_mut(2) {
            cur += coeff * (target - cur);
            frame[0] *= cur;
            frame[1] *= cur;
        }
        if (cur - target).abs() < 1e-6 {
            cur = target;
        }
        self.current = cur;
    }
}

/// Pre-allocated circular buffer holding interleaved stereo `f32` frames at device rate.
#[derive(Debug)]
pub struct StereoFifo {
    cap_frames: usize,
    buf: Vec<f32>,
    head: usize,
    len: usize,
}

impl StereoFifo {
    /// Allocates a FIFO capable of holding `capacity_frames` stereo frames.
    pub fn new(capacity_frames: usize) -> Self {
        let cap = capacity_frames.max(1);
        Self {
            cap_frames: cap,
            buf: vec![0.0; cap * 2],
            head: 0,
            len: 0,
        }
    }

    /// Number of stereo frames currently stored in the FIFO.
    pub fn len_frames(&self) -> usize {
        self.len
    }

    /// Remaining stereo frame capacity.
    pub fn vacant_frames(&self) -> usize {
        self.cap_frames - self.len
    }

    /// Pushes interleaved stereo frames into the FIFO.
    ///
    /// Returns the number of frames pushed (clamped to `vacant_frames()`).
    pub fn push_interleaved(&mut self, src_stereo: &[f32]) -> usize {
        let frames = (src_stereo.len() / 2).min(self.vacant_frames());
        if frames == 0 {
            return 0;
        }
        let tail = (self.head + self.len) % self.cap_frames;
        let first = frames.min(self.cap_frames - tail);
        let first_samples = first * 2;
        self.buf[tail * 2..tail * 2 + first_samples].copy_from_slice(&src_stereo[..first_samples]);
        let rem = frames - first;
        if rem > 0 {
            self.buf[..rem * 2]
                .copy_from_slice(&src_stereo[first_samples..first_samples + rem * 2]);
        }
        self.len += frames;
        frames
    }

    /// Pops up to `dst_stereo.len() / 2` interleaved stereo frames into `dst_stereo`.
    ///
    /// Returns the number of frames popped.
    pub fn pop_interleaved(&mut self, dst_stereo: &mut [f32]) -> usize {
        let frames = (dst_stereo.len() / 2).min(self.len);
        if frames == 0 {
            return 0;
        }
        let first = frames.min(self.cap_frames - self.head);
        let first_samples = first * 2;
        dst_stereo[..first_samples]
            .copy_from_slice(&self.buf[self.head * 2..self.head * 2 + first_samples]);
        let rem = frames - first;
        if rem > 0 {
            dst_stereo[first_samples..first_samples + rem * 2].copy_from_slice(&self.buf[..rem * 2]);
        }
        self.head = (self.head + frames) % self.cap_frames;
        self.len -= frames;
        frames
    }
}

/// Converts interleaved `in_channels` audio into interleaved stereo `dst_stereo`.
///
/// - 1ch (mono): duplicated to L and R
/// - 2ch: copied directly
/// - >2ch: first two channels copied
///
/// Returns the number of stereo frames written.
pub fn convert_to_stereo(src: &[f32], in_channels: usize, dst_stereo: &mut [f32]) -> usize {
    if in_channels == 0 {
        return 0;
    }
    let frames = (src.len() / in_channels).min(dst_stereo.len() / 2);
    match in_channels {
        1 => {
            for (s, out) in src[..frames].iter().zip(dst_stereo[..frames * 2].chunks_exact_mut(2)) {
                out[0] = *s;
                out[1] = *s;
            }
        }
        2 => {
            dst_stereo[..frames * 2].copy_from_slice(&src[..frames * 2]);
        }
        n => {
            for (frame_in, out) in src[..frames * n]
                .chunks_exact(n)
                .zip(dst_stereo[..frames * 2].chunks_exact_mut(2))
            {
                out[0] = frame_in[0];
                out[1] = frame_in[1];
            }
        }
    }
    frames
}

/// Maps interleaved stereo frames to `out_channels` interleaved device frames.
///
/// - 1ch (mono): `(L + R) * 0.5`
/// - 2ch: `(L, R)`
/// - >2ch: `(L, R, 0.0, ...)`
pub fn map_stereo_to_device(src_stereo: &[f32], dst: &mut [f32], out_channels: usize) {
    if out_channels == 0 {
        return;
    }
    let frames = (src_stereo.len() / 2).min(dst.len() / out_channels);
    match out_channels {
        1 => {
            for (lr, out) in src_stereo[..frames * 2]
                .chunks_exact(2)
                .zip(dst[..frames].iter_mut())
            {
                *out = 0.5 * (lr[0] + lr[1]);
            }
        }
        2 => {
            dst[..frames * 2].copy_from_slice(&src_stereo[..frames * 2]);
        }
        n => {
            for (lr, out) in src_stereo[..frames * 2]
                .chunks_exact(2)
                .zip(dst[..frames * n].chunks_exact_mut(n))
            {
                out[0] = lr[0];
                out[1] = lr[1];
                out[2..].fill(0.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_line_increase_inserts_exact_silence_and_keeps_order() {
        let mut dl = DelayLine::new(1000, 1000.0, 2.0); // 2 frames delay at 1000 Hz
        assert_eq!(dl.delay_frames(), 2);

        let mut block1 = vec![1.0, 1.0, 2.0, 2.0];
        dl.process_in_place(&mut block1);
        // Initial 2 frames of silence come out; [1, 2] stay in delay line.
        assert_eq!(block1, vec![0.0, 0.0, 0.0, 0.0]);

        // Increase delay from 2 to 5 frames -> inserts 3 frames of silence at the read side.
        dl.set_offset_ms(5.0);
        assert_eq!(dl.delay_frames(), 5);

        let mut block2 = vec![3.0, 3.0, 4.0, 4.0, 5.0, 5.0, 6.0, 6.0, 7.0, 7.0];
        dl.process_in_place(&mut block2);
        assert_eq!(
            block2,
            vec![0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 2.0]
        );

        let mut block3 = vec![8.0, 8.0, 9.0, 9.0, 10.0, 10.0, 11.0, 11.0, 12.0, 12.0];
        dl.process_in_place(&mut block3);
        assert_eq!(
            block3,
            vec![3.0, 3.0, 4.0, 4.0, 5.0, 5.0, 6.0, 6.0, 7.0, 7.0]
        );
    }

    #[test]
    fn delay_line_decrease_drops_oldest_and_keeps_order() {
        let mut dl = DelayLine::new(1000, 1000.0, 5.0); // 5 frames delay
        let mut warmup = vec![1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 4.0, -4.0, 5.0, -5.0];
        dl.process_in_place(&mut warmup);
        assert_eq!(warmup, vec![0.0; 10]);

        // Decrease from 5 to 2 -> drops oldest 3 frames (1, 2, 3), leaving (4, 5).
        dl.set_offset_ms(2.0);
        assert_eq!(dl.delay_frames(), 2);

        let mut block = vec![6.0, -6.0, 7.0, -7.0, 8.0, -8.0];
        dl.process_in_place(&mut block);
        assert_eq!(block, vec![4.0, -4.0, 5.0, -5.0, 6.0, -6.0]);
    }

    #[test]
    fn channel_mapping_mono_2ch_6ch_8ch() {
        let src = vec![0.4, -0.2, 0.8, 0.2]; // 2 stereo frames

        let mut out_1ch = vec![0.0; 2];
        map_stereo_to_device(&src, &mut out_1ch, 1);
        assert!((out_1ch[0] - 0.1).abs() < 1e-6);
        assert!((out_1ch[1] - 0.5).abs() < 1e-6);

        let mut out_2ch = vec![0.0; 4];
        map_stereo_to_device(&src, &mut out_2ch, 2);
        assert_eq!(out_2ch, src);

        let mut out_6ch = vec![99.0; 12];
        map_stereo_to_device(&src, &mut out_6ch, 6);
        assert_eq!(
            out_6ch,
            vec![
                0.4, -0.2, 0.0, 0.0, 0.0, 0.0,
                0.8, 0.2, 0.0, 0.0, 0.0, 0.0,
            ]
        );

        let mut out_8ch = vec![99.0; 16];
        map_stereo_to_device(&src, &mut out_8ch, 8);
        assert_eq!(
            out_8ch,
            vec![
                0.4, -0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                0.8, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
            ]
        );
    }

    #[test]
    fn smoothed_gain_converges_smoothly_without_overshoot() {
        let mut gain = SmoothedGain::new(48_000, 0.010, 1.0);
        gain.set_target(0.25);
        let mut buf = vec![1.0; 4800 * 2]; // 100 ms
        gain.apply_in_place(&mut buf);
        assert!(buf[0] < 1.0 && buf[0] > 0.99);
        assert!((buf[buf.len() - 1] - 0.25).abs() < 1e-4);
    }
}
