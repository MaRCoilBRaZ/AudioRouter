use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use ar_engine::com;
use ar_engine::devices::{Dir, find_device};
use ar_router::{Phase, Router, RouterOptions, RouterState};
use clap::Args;

#[derive(Args)]
pub struct RouterArgs {
    /// Directory for config.json, default-backup.json, and logs (default: %APPDATA%\AudioRouter)
    #[arg(long)]
    config_dir: Option<PathBuf>,
    /// Render device query to add if not already saved (repeatable)
    #[arg(long = "add", value_name = "QUERY")]
    add: Vec<String>,
    /// Enable Listen Together immediately after startup
    #[arg(long)]
    on: bool,
    /// Run for N seconds then shut down cleanly (omit to run until Ctrl+C)
    #[arg(long)]
    seconds: Option<u64>,
    /// Do not touch Windows default audio endpoints
    #[arg(long)]
    no_default: bool,
    /// Write silence at the final WASAPI output stage (DSP still runs)
    #[arg(long)]
    silent: bool,
    /// Print full RouterState JSON on every state change
    #[arg(long)]
    json: bool,
    /// Print per-output engine sound settings on every state change
    #[arg(long)]
    engine_sound: bool,
}

pub fn run(args: RouterArgs) -> anyhow::Result<()> {
    com::init_mta()?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_ctrlc = Arc::clone(&stop);
    ctrlc::set_handler(move || {
        stop_ctrlc.store(true, Ordering::Release);
    })?;

    let mut opts = RouterOptions::default();
    if let Some(dir) = args.config_dir {
        opts.config_dir = dir;
    }
    opts.manage_default_device = !args.no_default;
    opts.silent = args.silent;

    let (state_tx, state_rx) = mpsc::channel::<RouterState>();
    let router = Router::start(
        opts,
        Box::new(move |st| {
            let _ = state_tx.send(st.clone());
        }),
    )?;

    let mut seen_notices: HashSet<u64> = HashSet::new();
    let init_state = router.state();
    emit_state(
        &init_state,
        &router,
        args.json,
        args.engine_sound,
        &mut seen_notices,
    )?;

    let mut setup_err: Option<anyhow::Error> = None;
    for query in &args.add {
        match find_device(Dir::Render, query).and_then(|dev| dev.get_id().map_err(Into::into)) {
            Ok(id) => {
                if !router.state().devices.iter().any(|d| d.id == id)
                    && let Err(err) = router.add_device(&id)
                {
                    setup_err = Some(err);
                    break;
                }
            }
            Err(err) => {
                setup_err = Some(err);
                break;
            }
        }
    }

    if setup_err.is_none() && args.on {
        if let Err(err) = router.set_enabled(true) {
            setup_err = Some(err);
        }
    }

    drain_state_changes(
        &state_rx,
        &router,
        args.json,
        args.engine_sound,
        &mut seen_notices,
    )?;

    if let Some(err) = setup_err {
        let _ = router.shutdown();
        let _ = drain_state_changes(
            &state_rx,
            &router,
            args.json,
            args.engine_sound,
            &mut seen_notices,
        );
        return Err(err);
    }

    let start = Instant::now();
    let deadline = args.seconds.map(|s| start + Duration::from_secs(s));
    let mut next_tick = Instant::now() + Duration::from_secs(1);

    while !stop.load(Ordering::Acquire) {
        if let Some(dl) = deadline
            && Instant::now() >= dl
        {
            break;
        }

        let now = Instant::now();
        let mut wait = Duration::from_millis(50);
        if !args.json {
            wait = wait.min(next_tick.saturating_duration_since(now));
        }
        if let Some(dl) = deadline {
            wait = wait.min(dl.saturating_duration_since(now));
        }

        match state_rx.recv_timeout(wait) {
            Ok(st) => {
                emit_state(&st, &router, args.json, args.engine_sound, &mut seen_notices)?;
                drain_state_changes(
                    &state_rx,
                    &router,
                    args.json,
                    args.engine_sound,
                    &mut seen_notices,
                )?;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        let now = Instant::now();
        if !args.json && now >= next_tick {
            while next_tick <= now {
                next_tick += Duration::from_secs(1);
            }
            let cur = router.state();
            if cur.phase == Phase::On {
                let ur_map = build_underrun_map(&router);
                print_status_line(start.elapsed().as_secs_f64(), &cur, &ur_map);
            }
        }
    }

    let shutdown_res = router.shutdown();
    drain_state_changes(
        &state_rx,
        &router,
        args.json,
        args.engine_sound,
        &mut seen_notices,
    )?;
    shutdown_res
}

fn drain_state_changes(
    rx: &mpsc::Receiver<RouterState>,
    router: &Router,
    json: bool,
    engine_sound: bool,
    seen_notices: &mut HashSet<u64>,
) -> anyhow::Result<()> {
    while let Ok(st) = rx.try_recv() {
        emit_state(&st, router, json, engine_sound, seen_notices)?;
    }
    Ok(())
}

fn emit_state(
    st: &RouterState,
    router: &Router,
    json: bool,
    engine_sound: bool,
    seen_notices: &mut HashSet<u64>,
) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string(st)?);
        return Ok(());
    }

    let master_str = format_master(st);
    let mut devs = String::new();
    for d in &st.devices {
        if !devs.is_empty() {
            devs.push_str(", ");
        }
        devs.push_str(&format!("{}: {:?}", d.name, d.status));
        if let Some(err) = &d.error {
            devs.push_str(&format!(" ({err})"));
        }
    }
    if devs.is_empty() {
        devs.push_str("(no saved devices)");
    }

    println!(
        "[state] Phase {:?} | cable {:?} | streaming {} of {} | master {master_str} | {devs}",
        st.phase, st.cable, st.streaming, st.included
    );

    if engine_sound {
        print_engine_sound(router);
    }

    for n in &st.notices {
        if seen_notices.insert(n.id) {
            println!("  [notice {:?}] {}", n.kind, n.message);
        }
    }
    Ok(())
}

fn format_bands(bands: &[f32; 10]) -> String {
    bands
        .iter()
        .map(|v| {
            let s = format!("{v:.1}");
            s.strip_suffix(".0").unwrap_or(&s).to_string()
        })
        .collect::<Vec<_>>()
        .join(":")
}

fn print_engine_sound(router: &Router) {
    let Some(snap) = router.engine_snapshot() else {
        return;
    };
    for out in &snap.outputs {
        let mode = if out.sound.preamp_auto { " auto" } else { "" };
        println!(
            "  [sound o{}] {} ({}) | eq=[{}] | preamp={:.1}dB{mode} | bal={:+.2}",
            out.id.0 + 1,
            out.name,
            out.device_id,
            format_bands(&out.sound.bands_db),
            out.sound.effective_preamp_db(),
            out.sound.balance,
        );
    }
}

fn print_status_line(elapsed_s: f64, st: &RouterState, ur_map: &HashMap<String, u64>) {
    let master_str = format_master(st);
    let mut devs = String::new();
    for d in &st.devices {
        if !devs.is_empty() {
            devs.push_str(", ");
        }
        let ur = ur_map
            .get(&d.id)
            .map(|u| format!(" ur={u}"))
            .unwrap_or_default();
        devs.push_str(&format!("{}: {:?}{ur}", d.name, d.status));
    }
    if devs.is_empty() {
        devs.push_str("(no saved devices)");
    }

    println!(
        "  t={elapsed_s:5.1}s | Phase {:?} | streaming {} of {} | master {master_str} | {devs}",
        st.phase, st.streaming, st.included
    );
}

fn format_master(st: &RouterState) -> String {
    if !st.master.available {
        return "n/a".to_string();
    }
    let db = st
        .master
        .db
        .map(|v| format!("{v:.1}dB"))
        .unwrap_or_else(|| "n/a".to_string());
    if st.master.muted {
        format!("{:.0}% ({db}, MUTED)", st.master.volume_pct)
    } else {
        format!("{:.0}% ({db})", st.master.volume_pct)
    }
}

fn build_underrun_map(router: &Router) -> HashMap<String, u64> {
    router
        .engine_snapshot()
        .map(|snap| {
            snap.outputs
                .into_iter()
                .map(|o| (o.device_id, o.underruns))
                .collect()
        })
        .unwrap_or_default()
}
