//! Shared-mode event-driven f32 WASAPI stream wrappers.

use std::mem::size_of_val;
use std::slice;

use wasapi::{
    AudioCaptureClient, AudioClient, AudioClock, AudioRenderClient, BufferInfo, Device, Direction,
    Handle, SampleType, StreamMode, WasapiError, WaveFormat,
};

use crate::devices::MixFormat;

/// Shared-mode event-driven 32-bit float render stream.
pub struct RenderStream {
    client: AudioClient,
    render_client: AudioRenderClient,
    event: Handle,
    pub format: MixFormat,
    pub buffer_frames: u32,
}

impl RenderStream {
    /// Starts the render stream.
    pub fn start(&self) -> anyhow::Result<()> {
        self.client.start_stream()?;
        Ok(())
    }

    /// Stops the render stream.
    pub fn stop(&self) -> anyhow::Result<()> {
        self.client.stop_stream()?;
        Ok(())
    }

    /// Resets the render stream.
    pub fn reset(&self) -> anyhow::Result<()> {
        self.client.reset_stream()?;
        Ok(())
    }

    /// Returns the number of frames available to write in the endpoint buffer.
    pub fn available_frames(&self) -> anyhow::Result<u32> {
        Ok(self.client.get_available_space_in_frames()?)
    }

    /// Returns the current buffer padding in frames.
    pub fn current_padding(&self) -> anyhow::Result<u32> {
        Ok(self.client.get_current_padding()?)
    }

    /// Waits for the stream's buffer event up to `timeout_ms`.
    /// Returns `Ok(true)` if signaled, or `Ok(false)` on timeout.
    pub fn wait_event(&self, timeout_ms: u32) -> anyhow::Result<bool> {
        match self.event.wait_for_event(timeout_ms) {
            Ok(()) => Ok(true),
            Err(WasapiError::EventTimeout) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    /// Borrows the underlying event handle (e.g. for `WaitForMultipleObjects`).
    pub fn event_handle(&self) -> &Handle {
        &self.event
    }

    /// Writes interleaved `f32` frames to the render buffer.
    pub fn write_f32(&self, interleaved: &[f32]) -> anyhow::Result<()> {
        // SAFETY: `f32` has no padding or invalid byte representations, and Windows MSVC targets are little-endian.
        let bytes = unsafe {
            slice::from_raw_parts(interleaved.as_ptr().cast::<u8>(), size_of_val(interleaved))
        };
        self.render_client.write_to_device(bytes, None)?;
        Ok(())
    }

    /// Acquires the stream's `IAudioClock` wrapper.
    pub fn audio_clock(&self) -> anyhow::Result<AudioClock> {
        Ok(self.client.get_audioclock()?)
    }
}

/// Shared-mode event-driven 32-bit float capture stream.
pub struct CaptureStream {
    client: AudioClient,
    capture_client: AudioCaptureClient,
    event: Handle,
    pub format: MixFormat,
    pub buffer_frames: u32,
}

impl CaptureStream {
    /// Starts the capture stream.
    pub fn start(&self) -> anyhow::Result<()> {
        self.client.start_stream()?;
        Ok(())
    }

    /// Stops the capture stream.
    pub fn stop(&self) -> anyhow::Result<()> {
        self.client.stop_stream()?;
        Ok(())
    }

    /// Resets the capture stream.
    pub fn reset(&self) -> anyhow::Result<()> {
        self.client.reset_stream()?;
        Ok(())
    }

    /// Returns the number of frames in the next queued capture packet.
    pub fn next_packet_size(&self) -> anyhow::Result<Option<u32>> {
        Ok(self.capture_client.get_next_packet_size()?)
    }

    /// Waits for the stream's buffer event up to `timeout_ms`.
    /// Returns `Ok(true)` if signaled, or `Ok(false)` on timeout.
    pub fn wait_event(&self, timeout_ms: u32) -> anyhow::Result<bool> {
        match self.event.wait_for_event(timeout_ms) {
            Ok(()) => Ok(true),
            Err(WasapiError::EventTimeout) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    /// Borrows the underlying event handle (e.g. for `WaitForMultipleObjects`).
    pub fn event_handle(&self) -> &Handle {
        &self.event
    }

    /// Reads the next capture packet as interleaved `f32` samples into `out`.
    /// Returns `Ok(None)` if no packet is currently queued.
    pub fn read_packet(&self, out: &mut Vec<f32>) -> anyhow::Result<Option<(u32, BufferInfo)>> {
        let next_frames = self.capture_client.get_next_packet_size()?.unwrap_or(0);
        if next_frames == 0 {
            out.clear();
            return Ok(None);
        }

        let channels = self.format.channels as usize;
        out.resize(next_frames as usize * channels, 0.0);

        // SAFETY: `out` is a uniquely borrowed contiguous slice of `f32` (4-byte aligned, any bit pattern valid for writing bytes).
        let bytes = unsafe {
            slice::from_raw_parts_mut(out.as_mut_ptr().cast::<u8>(), size_of_val(out.as_slice()))
        };
        let (frames_read, info) = self.capture_client.read_from_device(bytes)?;
        if frames_read == 0 {
            out.clear();
            return Ok(None);
        }
        out.truncate(frames_read as usize * channels);
        Ok(Some((frames_read, info)))
    }

    /// Acquires the stream's `IAudioClock` wrapper.
    pub fn audio_clock(&self) -> anyhow::Result<AudioClock> {
        Ok(self.client.get_audioclock()?)
    }
}

fn prepare_f32_client(
    dev: &Device,
    stream_dir: Direction,
    buffer_ms: u32,
) -> anyhow::Result<(AudioClient, Handle, MixFormat, u32)> {
    let mut client = dev.get_iaudioclient()?;
    let mix_wf = client.get_mixformat()?;
    let sample_rate = mix_wf.get_samplespersec();
    let channels = mix_wf.get_nchannels();
    let mask = mix_wf.get_dwchannelmask();

    let desired_wf = WaveFormat::new(
        32,
        32,
        SampleType::Float,
        sample_rate as usize,
        channels as usize,
        Some(mask),
    );
    let (def_period_hns, _) = client.get_device_period()?;
    let buffer_duration_hns = if buffer_ms == 0 {
        def_period_hns
    } else {
        i64::from(buffer_ms) * 10_000
    };

    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns,
    };
    client.initialize_client(&desired_wf, stream_dir, mode, None)?;
    let event = client.set_get_eventhandle()?;
    let buffer_frames = client.get_buffer_size()?;

    let format = MixFormat {
        sample_rate,
        channels,
        bits: 32,
        float: true,
    };
    Ok((client, event, format, buffer_frames))
}

/// Opens a shared-mode, event-driven 32-bit float render stream at the device's mix rate and channel count.
pub fn open_render_f32(dev: &Device, buffer_ms: u32) -> anyhow::Result<RenderStream> {
    let (client, event, format, buffer_frames) =
        prepare_f32_client(dev, Direction::Render, buffer_ms)?;
    let render_client = client.get_audiorenderclient()?;
    Ok(RenderStream {
        client,
        render_client,
        event,
        format,
        buffer_frames,
    })
}

/// Opens a shared-mode, event-driven 32-bit float capture stream at the device's mix rate and channel count.
pub fn open_capture_f32(dev: &Device, buffer_ms: u32) -> anyhow::Result<CaptureStream> {
    let (client, event, format, buffer_frames) =
        prepare_f32_client(dev, Direction::Capture, buffer_ms)?;
    let capture_client = client.get_audiocaptureclient()?;
    Ok(CaptureStream {
        client,
        capture_client,
        event,
        format,
        buffer_frames,
    })
}
