use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ar_engine::com;
use ar_engine::devices::{Dir, find_device, list_devices};
use ar_engine::tone::{ToneKind, play_on_device};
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
    if !args.seconds.is_finite() || args.seconds < 0.0 {
        anyhow::bail!("--seconds must be finite and >= 0, got {}", args.seconds);
    }

    com::init_mta()?;
    let dev = find_device(Dir::Render, &args.device)?;
    let dev_id = dev.get_id()?;
    let dev_name = dev.get_friendlyname().unwrap_or_else(|_| args.device.clone());
    let mix_fmt = list_devices(Dir::Render, false)
        .ok()
        .and_then(|list| list.into_iter().find(|d| d.id == dev_id))
        .and_then(|d| d.mix_format);

    println!("Device : {dev_name}");
    println!("Format : {}", format_mix(mix_fmt));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_handler = Arc::clone(&stop);
    ctrlc::set_handler(move || {
        stop_handler.store(true, Ordering::Release);
    })?;

    let kind = match args.kind {
        CliToneKind::Sine => ToneKind::Sine { freq_hz: args.freq },
        CliToneKind::Click => ToneKind::Click,
        CliToneKind::Beep => ToneKind::Beep,
    };

    let start = Instant::now();
    play_on_device(
        &dev_id,
        kind,
        args.level_db,
        Duration::from_secs_f64(args.seconds),
        &stop,
    )?;

    println!("Stopped after {:.2}s", start.elapsed().as_secs_f64());
    Ok(())
}
