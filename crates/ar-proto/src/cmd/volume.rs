use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use ar_engine::com;
use ar_engine::devices::{Dir, find_device};
use ar_engine::volume::{
    EndpointVolume, HARDWARE_SUPPORT_METER, HARDWARE_SUPPORT_MUTE, HARDWARE_SUPPORT_VOLUME,
    VolumeKey, press_volume_key,
};
use clap::{Args, Subcommand, ValueEnum};

#[derive(Args)]
pub struct VolumeArgs {
    #[command(subcommand)]
    action: VolumeAction,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliKey {
    Up,
    Down,
    Mute,
}

#[derive(Clone, Copy, ValueEnum)]
enum MuteState {
    On,
    Off,
}

#[derive(Subcommand)]
enum VolumeAction {
    /// Get scalar %, dB, mute, range, and hardware support flags
    Get {
        /// Target device (ID, exact name, or unique substring)
        device: String,
    },
    /// Set endpoint master volume percentage (0..100)
    Set {
        /// Target device (ID, exact name, or unique substring)
        device: String,
        /// Volume percentage in 0..=100
        percent: f32,
    },
    /// Mute or unmute an endpoint
    Mute {
        /// Target device (ID, exact name, or unique substring)
        device: String,
        /// Target mute state
        #[arg(value_enum)]
        state: MuteState,
    },
    /// Send Windows volume media key(s) via SendInput
    Key {
        /// Media key to press
        #[arg(value_enum)]
        key: CliKey,
        /// Number of key presses
        #[arg(long, default_value_t = 1)]
        times: u32,
        /// Interval between presses in milliseconds
        #[arg(long, default_value_t = 150)]
        interval_ms: u64,
    },
    /// Watch an endpoint and print whenever volume or mute changes
    Watch {
        /// Target device (ID, exact name, or unique substring)
        device: String,
        /// Total watch duration in seconds
        #[arg(long, default_value_t = 30.0)]
        seconds: f64,
        /// Poll interval in milliseconds
        #[arg(long, default_value_t = 100)]
        interval_ms: u64,
    },
}

pub fn run(args: VolumeArgs) -> anyhow::Result<()> {
    com::init_mta()?;
    match args.action {
        VolumeAction::Get { device } => run_get(&device),
        VolumeAction::Set { device, percent } => run_set(&device, percent),
        VolumeAction::Mute { device, state } => run_mute(&device, state),
        VolumeAction::Key {
            key,
            times,
            interval_ms,
        } => run_key(key, times, interval_ms),
        VolumeAction::Watch {
            device,
            seconds,
            interval_ms,
        } => run_watch(&device, seconds, interval_ms),
    }
}

fn with_endpoint_volume<T>(
    query: &str,
    f: impl FnOnce(&str, EndpointVolume) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let dev = match find_device(Dir::Render, query) {
        Ok(dev) => dev,
        Err(render_err) => {
            if render_err.to_string().contains("no match") {
                find_device(Dir::Capture, query).map_err(|_| render_err)?
            } else {
                return Err(render_err);
            }
        }
    };
    let name = dev.get_friendlyname()?;
    let ep = EndpointVolume::for_device(&dev)?;
    f(&name, ep)
}

fn format_hw_flags(mask: u32) -> String {
    let mut flags = Vec::new();
    if mask & HARDWARE_SUPPORT_VOLUME != 0 {
        flags.push("VOLUME");
    }
    if mask & HARDWARE_SUPPORT_MUTE != 0 {
        flags.push("MUTE");
    }
    if mask & HARDWARE_SUPPORT_METER != 0 {
        flags.push("METER");
    }
    if flags.is_empty() {
        format!("none (0x{mask:x})")
    } else {
        format!("{} (0x{mask:x})", flags.join(" | "))
    }
}

fn run_get(query: &str) -> anyhow::Result<()> {
    with_endpoint_volume(query, |name, ep| {
        let scalar = ep.scalar()?;
        let db = ep.db()?;
        let mute = ep.mute()?;
        let (min_db, max_db, step_db) = ep.range_db()?;
        let hw = ep.hardware_support()?;

        println!("Device  : {name}");
        println!("Volume  : {:.1}% ({db:.2} dB)", scalar * 100.0);
        println!("Mute    : {mute}");
        println!("Range   : {min_db:.2} .. {max_db:.2} dB (step {step_db:.2} dB)");
        println!("Hardware: {}", format_hw_flags(hw));
        Ok(())
    })
}

fn run_set(query: &str, percent: f32) -> anyhow::Result<()> {
    if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
        anyhow::bail!("percent {percent} must be within 0..=100");
    }
    with_endpoint_volume(query, |name, ep| {
        ep.set_scalar(percent / 100.0)?;
        let actual = ep.scalar()? * 100.0;
        let db = ep.db()?;
        println!("Set \"{name}\" volume -> {actual:.1}% ({db:.2} dB)");
        Ok(())
    })
}

fn run_mute(query: &str, state: MuteState) -> anyhow::Result<()> {
    with_endpoint_volume(query, |name, ep| {
        let target = matches!(state, MuteState::On);
        ep.set_mute(target)?;
        let actual = ep.mute()?;
        println!("Set \"{name}\" mute -> {actual}");
        Ok(())
    })
}

fn run_key(key: CliKey, times: u32, interval_ms: u64) -> anyhow::Result<()> {
    let vk = match key {
        CliKey::Up => VolumeKey::Up,
        CliKey::Down => VolumeKey::Down,
        CliKey::Mute => VolumeKey::Mute,
    };
    for i in 0..times {
        press_volume_key(vk)?;
        if i + 1 < times && interval_ms > 0 {
            thread::sleep(Duration::from_millis(interval_ms));
        }
    }
    println!("Sent {vk:?} x{times}");
    Ok(())
}

fn run_watch(query: &str, seconds: f64, interval_ms: u64) -> anyhow::Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_handler = Arc::clone(&stop);
    ctrlc::set_handler(move || {
        stop_handler.store(true, Ordering::Relaxed);
    })?;

    with_endpoint_volume(query, |name, ep| {
        println!("Watching \"{name}\" for {seconds:.1}s (poll {interval_ms} ms)...");

        let start = Instant::now();
        let total = Duration::from_secs_f64(seconds.max(0.0));
        let step = Duration::from_millis(interval_ms.max(10));

        let mut last: Option<(i32, bool)> = None;
        while !stop.load(Ordering::Relaxed) && start.elapsed() < total {
            let scalar = ep.scalar()?;
            let db = ep.db()?;
            let mute = ep.mute()?;
            let key = ((scalar * 1000.0).round() as i32, mute);
            if last != Some(key) {
                println!(
                    "  t={:5.2}s | vol={:5.1}% ({db:6.2} dB) | mute={mute}",
                    start.elapsed().as_secs_f64(),
                    scalar * 100.0
                );
                last = Some(key);
            }
            thread::sleep(step);
        }
        Ok(())
    })
}
