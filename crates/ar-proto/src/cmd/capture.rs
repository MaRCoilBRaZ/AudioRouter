use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ar_engine::clock::{RateEstimator, qpc_seconds};
use ar_engine::devices::{Dir, find_device};
use ar_engine::meter::Meter;
use ar_engine::volume::EndpointVolume;
use ar_engine::{com, rt, stream};
use clap::Args;
use hound::{SampleFormat, WavSpec, WavWriter};

use super::format_mix;

#[derive(Args)]
pub struct CaptureArgs {
    /// Target capture device (ID, exact name, or unique substring)
    #[arg(long, default_value = "CABLE Output")]
    device: String,
    /// Capture duration in seconds
    #[arg(long, default_value_t = 10.0)]
    seconds: f64,
    /// Reporting interval in milliseconds
    #[arg(long, default_value_t = 500)]
    interval_ms: u64,
    /// Optional path to write a 32-bit float WAV file
    #[arg(long)]
    wav: Option<PathBuf>,
    /// Optional render device whose volume/mute is printed each interval
    #[arg(long)]
    show_volume: Option<String>,
}

pub fn run(args: CaptureArgs) -> anyhow::Result<()> {
    com::init_mta()?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_handler = Arc::clone(&stop);
    ctrlc::set_handler(move || {
        stop_handler.store(true, Ordering::Relaxed);
    })?;

    let dev = find_device(Dir::Capture, &args.device)?;
    let dev_name = dev.get_friendlyname()?;
    let stream = stream::open_capture_f32(&dev, 20)?;
    let fmt = stream.format;
    let buf_ms = (stream.buffer_frames as f64 / fmt.sample_rate as f64) * 1000.0;

    let vol_monitor = match &args.show_volume {
        Some(q) => {
            let rdev = find_device(Dir::Render, q)?;
            let rname = rdev.get_friendlyname()?;
            let ep = EndpointVolume::for_device(&rdev)?;
            Some((rname, ep))
        }
        None => None,
    };

    let mut wav_writer: Option<WavWriter<BufWriter<File>>> = match &args.wav {
        Some(path) => {
            let spec = WavSpec {
                channels: fmt.channels,
                sample_rate: fmt.sample_rate,
                bits_per_sample: 32,
                sample_format: SampleFormat::Float,
            };
            Some(WavWriter::create(path, spec)?)
        }
        None => None,
    };

    println!("Device : {dev_name}");
    println!("Format : {}", format_mix(Some(fmt)));
    println!("Buffer : {} frames ({buf_ms:.2} ms)", stream.buffer_frames);
    if let Some((rname, _)) = &vol_monitor {
        println!("Volume : monitoring \"{rname}\"");
    }
    if let Some(path) = &args.wav {
        println!("WAV    : {}", path.display());
    }

    let _mmcss = rt::boost_current_thread();
    let mut meter = Meter::new(fmt.channels as usize);
    let mut rate_est = RateEstimator::new(0.5);
    let mut packet_buf = Vec::new();

    let mut total_frames: u64 = 0;
    let mut total_silent: u64 = 0;
    let mut total_disc: u64 = 0;
    let mut interval_silent: u64 = 0;
    let mut interval_disc: u64 = 0;

    stream.start()?;
    let t0 = qpc_seconds();
    let mut last_print = t0;
    let interval_s = (args.interval_ms.max(1) as f64) / 1000.0;
    let target_s = args.seconds.max(0.0);

    while !stop.load(Ordering::Relaxed) && (qpc_seconds() - t0) < target_s {
        let _ = stream.wait_event(100)?;

        while let Some((frames, info)) = stream.read_packet(&mut packet_buf)? {
            total_frames += frames as u64;
            if info.flags.silent {
                total_silent += 1;
                interval_silent += 1;
            }
            if info.flags.data_discontinuity {
                total_disc += 1;
                interval_disc += 1;
            }
            if !info.flags.timestamp_error && info.timestamp > 0 && frames > 0 {
                let ref_s = info.timestamp as f64 * 1e-7;
                let dev_s = info.index as f64 / fmt.sample_rate as f64;
                rate_est.add(ref_s, dev_s);
            }

            meter.push_interleaved(&packet_buf);
            if let Some(writer) = wav_writer.as_mut() {
                for &sample in &packet_buf {
                    writer.write_sample(sample)?;
                }
            }
        }

        let now = qpc_seconds();
        if now - last_print >= interval_s {
            let reading = meter.take();
            let ch0_p = reading.peak_dbfs.first().copied().unwrap_or(-120.0);
            let ch0_r = reading.rms_dbfs.first().copied().unwrap_or(-120.0);
            let ch1_p = reading.peak_dbfs.get(1).copied().unwrap_or(-120.0);
            let ch1_r = reading.rms_dbfs.get(1).copied().unwrap_or(-120.0);

            let vol_str = match &vol_monitor {
                Some((_, ep)) => {
                    let pct = ep.scalar().unwrap_or(0.0) * 100.0;
                    let muted = ep.mute().unwrap_or(false);
                    format!(" | vol={pct:.0}% mute={muted}")
                }
                None => String::new(),
            };

            println!(
                "  t={:5.2}s | ch0={ch0_p:6.1}/{ch0_r:6.1} ch1={ch1_p:6.1}/{ch1_r:6.1} dBFS | frames={} silent={} disc={}{vol_str}",
                now - t0,
                reading.frames,
                interval_silent,
                interval_disc,
            );
            interval_silent = 0;
            interval_disc = 0;
            last_print = now;
        }
    }

    stream.stop()?;
    let elapsed_s = (qpc_seconds() - t0).max(1e-9);
    if let Some(writer) = wav_writer {
        writer.finalize()?;
    }

    let measured_hz = total_frames as f64 / elapsed_s;
    let ppm_str = match rate_est.ppm() {
        Some(ppm) => format!("{ppm:+.2} ppm (span {:.2}s)", rate_est.span_s()),
        None => format!("n/a (span {:.2}s)", rate_est.span_s()),
    };

    println!("\nCapture summary:");
    println!("  total frames   : {total_frames}");
    println!("  elapsed QPC    : {elapsed_s:.3} s");
    println!("  effective rate : {measured_hz:.2} Hz (nominal {} Hz)", fmt.sample_rate);
    println!("  clock offset   : {ppm_str}");
    println!("  silent packets : {total_silent}");
    println!("  discontinuities: {total_disc}");
    Ok(())
}
