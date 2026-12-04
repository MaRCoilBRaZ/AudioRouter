use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ar_engine::devices::{Dir, find_device};
use ar_engine::tone::{ToneGen, ToneKind};
use ar_engine::{com, rt, stream};
use clap::{Args, ValueEnum};

use super::format_mix;

#[derive(Clone, Copy, ValueEnum)]
pub enum CliToneKind {
    Sine,
    Click,
    Beep,
}

#[derive(Args)]
pub struct ToneArgs {
    /// Target render device (ID, exact name, or unique substring)
    #[arg(long)]
    device: String,
    /// Waveform type
    #[arg(long, value_enum, default_value_t = CliToneKind::Sine)]
    kind: CliToneKind,
    /// Sine frequency in Hz (only used with --kind sine)
    #[arg(long, default_value_t = 1000.0)]
    freq: f32,
    /// Output level in dBFS (clamped to <= -6 dBFS)
    #[arg(long, default_value_t = -20.0, allow_hyphen_values = true)]
    level_db: f32,
    /// Playback duration in seconds
    #[arg(long, default_value_t = 10.0)]
    seconds: f64,
}

pub fn run(args: ToneArgs) -> anyhow::Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_handler = Arc::clone(&stop);
    ctrlc::set_handler(move || {
        stop_handler.store(true, Ordering::Relaxed);
    })?;

    let (tx_info, rx_info) = std::sync::mpsc::channel::<(String, String, u32, f64)>();
    let total_frames = Arc::new(AtomicU64::new(0));
    let total_frames_audio = Arc::clone(&total_frames);
    let stop_audio = Arc::clone(&stop);
    let seconds = args.seconds.max(0.0);

    let handle = std::thread::Builder::new()
        .name("ar-tone".to_string())
        .spawn(move || -> anyhow::Result<()> {
            com::init_mta()?;
            let dev = find_device(Dir::Render, &args.device)?;
            let dev_name = dev.get_friendlyname()?;
            let stream = stream::open_render_f32(&dev, 40)?;
            let fmt = stream.format;
            let buf_ms = (stream.buffer_frames as f64 / fmt.sample_rate as f64) * 1000.0;
            let _ = tx_info.send((dev_name, format_mix(Some(fmt)), stream.buffer_frames, buf_ms));

            let kind = match args.kind {
                CliToneKind::Sine => ToneKind::Sine { freq_hz: args.freq },
                CliToneKind::Click => ToneKind::Click,
                CliToneKind::Beep => ToneKind::Beep,
            };
            let mut tone = ToneGen::new(kind, fmt.sample_rate, args.level_db);

            let _mmcss = rt::boost_current_thread();
            let channels = fmt.channels as usize;
            let mut buf = Vec::new();

            let initial = stream.available_frames()? as usize;
            if initial > 0 {
                buf.resize(initial * channels, 0.0);
                tone.fill_interleaved(&mut buf, channels);
                stream.write_f32(&buf)?;
                total_frames_audio.fetch_add(initial as u64, Ordering::Relaxed);
            }

            stream.start()?;
            let start = Instant::now();
            let target = Duration::from_secs_f64(seconds);

            while !stop_audio.load(Ordering::Relaxed) && start.elapsed() < target {
                let _ = stream.wait_event(100)?;
                let avail = stream.available_frames()? as usize;
                if avail > 0 {
                    buf.resize(avail * channels, 0.0);
                    tone.fill_interleaved(&mut buf, channels);
                    stream.write_f32(&buf)?;
                    total_frames_audio.fetch_add(avail as u64, Ordering::Relaxed);
                }
            }

            stream.stop()?;
            Ok(())
        })?;

    if let Ok((dev_name, fmt_str, buf_frames, buf_ms)) = rx_info.recv() {
        println!("Device : {dev_name}");
        println!("Format : {fmt_str}");
        println!("Buffer : {buf_frames} frames ({buf_ms:.2} ms)");
    }

    let start = Instant::now();
    let target = Duration::from_secs_f64(seconds);
    let mut next_report_sec = 1u64;
    while !stop.load(Ordering::Relaxed) && start.elapsed() < target && !handle.is_finished() {
        std::thread::sleep(Duration::from_millis(50));
        let elapsed_s = start.elapsed().as_secs();
        if elapsed_s >= next_report_sec {
            println!(
                "  t={elapsed_s}s/{:.1}s written_frames={}",
                args.seconds,
                total_frames.load(Ordering::Relaxed)
            );
            next_report_sec = elapsed_s + 1;
        }
    }

    handle
        .join()
        .map_err(|_| anyhow::anyhow!("tone playback thread panicked"))??;

    println!(
        "Stopped after {:.2}s (total frames written: {})",
        start.elapsed().as_secs_f64(),
        total_frames.load(Ordering::Relaxed)
    );
    Ok(())
}
