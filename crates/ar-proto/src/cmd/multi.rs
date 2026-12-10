use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::thread;
use std::time::Duration;

use ar_engine::clock::qpc_seconds;
use ar_engine::com;
use ar_engine::devices::{Dir, find_device};
use ar_engine::engine::drift::DriftConfig;
use ar_engine::engine::{
    Engine, EngineConfig, EngineSnapshot, MAX_OUTPUTS, OutputInfo, OutputState, SoundSettings,
    SourceConfig, TestToneTarget, parse_output_spec,
};
use ar_engine::tone::ToneKind;
use ar_engine::volume::EndpointVolume;
use clap::{Args, ValueEnum};
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode,
};

use super::format_mix;

static RAW_MODE_ACTIVE: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK_ONCE: Once = Once::new();

#[derive(Clone, Copy, ValueEnum)]
pub enum CliSourceKind {
    Cable,
    Tone,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum CliToneKind {
    Click,
    Beep,
    Sine,
}

#[derive(Args)]
pub struct MultiArgs {
    /// Audio source type
    #[arg(long, value_enum, default_value_t = CliSourceKind::Cable)]
    source: CliSourceKind,
    /// Source capture device (cable source only)
    #[arg(long, default_value = "CABLE Output")]
    source_device: String,
    /// Waveform for tone source
    #[arg(long, value_enum, default_value_t = CliToneKind::Click)]
    tone_kind: CliToneKind,
    /// Sine frequency in Hz (only used with --tone-kind sine)
    #[arg(long, default_value_t = 1000.0)]
    tone_freq: f32,
    /// Tone output level in dBFS (ToneGen clamps at <= -6 dBFS)
    #[arg(long, default_value_t = -20.0, allow_hyphen_values = true)]
    tone_level_db: f32,
    /// Simulated source clock drift in ppm (tone source only)
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    tone_rate_ppm: f64,
    /// Output specification "<Q>[,offset=<ms>][,vol=<pct>][,eq=<b0>:...:<b9>][,preamp=auto|<dB>][,balance=<-1..1>]" (repeatable, 1..10)
    #[arg(long = "out", required = true, value_name = "SPEC")]
    out: Vec<String>,
    /// Target source ring buffer fill in milliseconds
    #[arg(long, default_value_t = 40.0)]
    target_ms: f64,
    /// Render endpoint WASAPI buffer size in milliseconds
    #[arg(long, default_value_t = 20)]
    buffer_ms: u32,
    /// Keep resampling ratio fixed at nominal (still measure and log)
    #[arg(long)]
    no_drift_correction: bool,
    /// Write silence at final WASAPI output stage (DSP chain still runs)
    #[arg(long)]
    silent: bool,
    /// Poll this render endpoint's Windows volume/mute every 50 ms as master gain
    #[arg(long, value_name = "RENDER_Q")]
    follow_volume: Option<String>,
    /// Inject a 3s -18 dBFS beep test tone onto all outputs after this many seconds
    #[arg(long, value_name = "SECONDS")]
    test_tone_after: Option<f64>,
    /// Alternate each output's sound settings between its --out spec and flat every SECONDS
    #[arg(long, value_name = "SECONDS")]
    eq_toggle: Option<f64>,
    /// Run duration in seconds (0 = until q or Ctrl+C)
    #[arg(long, default_value_t = 0)]
    seconds: u64,
    /// Optional CSV telemetry log output path
    #[arg(long)]
    log: Option<PathBuf>,
    /// Status and CSV logging interval in milliseconds
    #[arg(long, default_value_t = 1000)]
    log_interval_ms: u64,
    /// Enable interactive crossterm raw-mode control UI
    #[arg(long)]
    interactive: bool,
}

struct RawModeGuard;

impl RawModeGuard {
    fn enter() -> anyhow::Result<Self> {
        PANIC_HOOK_ONCE.call_once(|| {
            let prev = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                restore_terminal_best_effort();
                prev(info);
            }));
        });

        enable_raw_mode()?;
        RAW_MODE_ACTIVE.store(true, Ordering::SeqCst);
        if let Err(err) = execute!(io::stdout(), EnterAlternateScreen, Hide) {
            restore_terminal_best_effort();
            return Err(err.into());
        }
        Ok(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        restore_terminal_best_effort();
    }
}

fn restore_terminal_best_effort() {
    if RAW_MODE_ACTIVE.swap(false, Ordering::SeqCst) {
        let mut out = io::stdout();
        let _ = execute!(out, Show, LeaveAlternateScreen);
        let _ = out.flush();
        let _ = disable_raw_mode();
    }
}

struct SamplePoint {
    t_s: f64,
    outputs: Vec<OutputSamplePoint>,
}

struct OutputSamplePoint {
    corr_ppm: f64,
    filtered_fill_ms: Option<f64>,
    failed: bool,
}

struct FollowVolume {
    name: String,
    ep: EndpointVolume,
}

impl FollowVolume {
    fn read_gain(&self) -> anyhow::Result<(f32, f32)> {
        let db = self.ep.db()?;
        let mute = self.ep.mute()?;
        if mute {
            Ok((0.0, -120.0))
        } else {
            let linear = 10.0_f32.powf(db / 20.0);
            Ok((linear, db))
        }
    }
}

pub fn run(args: MultiArgs) -> anyhow::Result<()> {
    com::init_mta()?;

    if args.out.is_empty() || args.out.len() > MAX_OUTPUTS {
        anyhow::bail!("--out must be specified 1..={MAX_OUTPUTS} times");
    }
    if !args.tone_freq.is_finite() || args.tone_freq <= 0.0 {
        anyhow::bail!("--tone-freq must be > 0, got {}", args.tone_freq);
    }
    if !args.tone_level_db.is_finite() {
        anyhow::bail!("--tone-level-db must be finite");
    }
    if !args.tone_rate_ppm.is_finite() || args.tone_rate_ppm.abs() > 9000.0 {
        anyhow::bail!(
            "--tone-rate-ppm must be within -9000..=9000, got {}",
            args.tone_rate_ppm
        );
    }
    if let Some(after_s) = args.test_tone_after
        && (!after_s.is_finite() || after_s < 0.0)
    {
        anyhow::bail!("--test-tone-after must be finite and >= 0, got {after_s}");
    }
    if let Some(interval_s) = args.eq_toggle
        && (!interval_s.is_finite() || interval_s <= 0.0)
    {
        anyhow::bail!("--eq-toggle must be finite and > 0, got {interval_s}");
    }
    if args.log_interval_ms == 0 {
        anyhow::bail!("--log-interval-ms must be >= 1");
    }

    let mut outputs = Vec::with_capacity(args.out.len());
    for raw in &args.out {
        outputs.push(parse_output_spec(raw)?);
    }
    let spec_sounds: Vec<SoundSettings> = outputs.iter().map(|o| o.sound).collect();

    let source_cfg = match args.source {
        CliSourceKind::Cable => SourceConfig::Cable {
            device_query: args.source_device.clone(),
        },
        CliSourceKind::Tone => {
            let kind = match args.tone_kind {
                CliToneKind::Click => ToneKind::Click,
                CliToneKind::Beep => ToneKind::Beep,
                CliToneKind::Sine => ToneKind::Sine {
                    freq_hz: args.tone_freq,
                },
            };
            SourceConfig::Tone {
                kind,
                level_db: args.tone_level_db,
                rate_ppm: args.tone_rate_ppm,
            }
        }
    };

    let follow = match &args.follow_volume {
        Some(q) => {
            let dev = find_device(Dir::Render, q)?;
            let name = dev.get_friendlyname().unwrap_or_else(|_| q.clone());
            let ep = EndpointVolume::for_device(&dev)?;
            Some(FollowVolume { name, ep })
        }
        None => None,
    };
    let (init_master, init_master_db) = match &follow {
        Some(fv) => {
            let (g, db) = fv.read_gain()?;
            (g, Some(db))
        }
        None => (1.0, None),
    };

    let stop = Arc::new(AtomicBool::new(false));
    let stop_ctrlc = Arc::clone(&stop);
    ctrlc::set_handler(move || {
        stop_ctrlc.store(true, Ordering::Release);
    })?;

    let mut drift_cfg = DriftConfig::default();
    drift_cfg.target_ms = args.target_ms;

    let engine = Engine::start_with_stop(
        EngineConfig {
            source: source_cfg,
            outputs,
            target_ms: args.target_ms,
            buffer_ms: args.buffer_ms,
            no_drift_correction: args.no_drift_correction,
            silent: args.silent,
            initial_master_gain: init_master,
            initial_master_gain_db: init_master_db,
            drift: drift_cfg,
        },
        Arc::clone(&stop),
    )?;

    let initial_infos = engine.output_infos();
    let mut csv_writer = match &args.log {
        Some(path) => Some(create_csv_writer(
            path,
            &engine.source_info().description,
            engine.source_info().sample_rate,
            &initial_infos,
        )?),
        None => None,
    };

    if !args.interactive {
        print_startup_banner(&engine, &initial_infos, &spec_sounds, follow.as_ref(), &args);
    }

    let raw_guard = if args.interactive {
        Some(RawModeGuard::enter()?)
    } else {
        None
    };

    let n_out = initial_infos.len();
    let mut selected_idx = 0usize;
    let mut reported_failed = vec![false; n_out];
    let mut failure_notices: Vec<String> = Vec::new();
    let mut samples: Vec<SamplePoint> = Vec::new();

    let log_interval_s = (args.log_interval_ms as f64) / 1000.0;
    let ui_interval_s = log_interval_s.min(0.200);
    let mut next_log_s = log_interval_s;
    let mut next_ui_s = 0.0;
    let mut last_vol_qpc = qpc_seconds();
    let mut last_sample_s = -0.1;
    let mut follow_warned = false;
    let mut test_tone_triggered = false;
    let mut next_eq_toggle_s = args.eq_toggle.unwrap_or(0.0);
    let mut eq_is_flat = false;

    while !stop.load(Ordering::Acquire) {
        let mut force_ui_redraw = false;

        if args.interactive {
            if event::poll(Duration::from_millis(25))? {
                if let Event::Key(key) = event::read()? {
                    if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
                        let selected_id = initial_infos[selected_idx].id;
                        match (key.code, key.modifiers) {
                            (KeyCode::Char('q' | 'Q'), _) => {
                                stop.store(true, Ordering::Release);
                                break;
                            }
                            (KeyCode::Char('c' | 'C'), m) if m.contains(KeyModifiers::CONTROL) => {
                                stop.store(true, Ordering::Release);
                                break;
                            }
                            (KeyCode::Char(c @ '1'..='9'), _) => {
                                let idx = (c as usize) - ('1' as usize);
                                if idx < n_out {
                                    selected_idx = idx;
                                    force_ui_redraw = true;
                                }
                            }
                            (KeyCode::Left, m) => {
                                let delta = if m.contains(KeyModifiers::SHIFT) {
                                    -1.0
                                } else {
                                    -5.0
                                };
                                engine.adjust_output_offset_ms(selected_id, delta);
                                force_ui_redraw = true;
                            }
                            (KeyCode::Right, m) => {
                                let delta = if m.contains(KeyModifiers::SHIFT) {
                                    1.0
                                } else {
                                    5.0
                                };
                                engine.adjust_output_offset_ms(selected_id, delta);
                                force_ui_redraw = true;
                            }
                            (KeyCode::Up, _) => {
                                engine.adjust_output_volume_pct(selected_id, 5.0);
                                force_ui_redraw = true;
                            }
                            (KeyCode::Down, _) => {
                                engine.adjust_output_volume_pct(selected_id, -5.0);
                                force_ui_redraw = true;
                            }
                            (KeyCode::Char('m' | 'M'), _) => {
                                engine.toggle_output_mute(selected_id);
                                force_ui_redraw = true;
                            }
                            _ => {}
                        }
                    }
                }
            }
        } else {
            thread::sleep(Duration::from_millis(25));
        }

        let now = qpc_seconds();
        if let Some(fv) = &follow {
            if now - last_vol_qpc >= 0.050 {
                last_vol_qpc = now;
                match fv.read_gain() {
                    Ok((linear, db)) => engine.set_master_gain(linear, Some(db)),
                    Err(err) if !follow_warned => {
                        follow_warned = true;
                        let msg = format!("follow-volume poll error: {err:#}");
                        if args.interactive {
                            failure_notices.push(msg);
                        } else {
                            eprintln!("Warning: {msg}");
                        }
                    }
                    Err(_) => {}
                }
            }
        }

        let snap = engine.snapshot();

        if let Some(after_s) = args.test_tone_after
            && !test_tone_triggered
            && snap.elapsed_s >= after_s
        {
            test_tone_triggered = true;
            engine.play_test_tone(
                TestToneTarget::All,
                ToneKind::Beep,
                -18.0,
                Some(Duration::from_secs(3)),
            )?;
            let notice = "Test tone started (All, Beep, -18 dBFS, 3s)".to_string();
            if args.interactive {
                failure_notices.push(notice);
                force_ui_redraw = true;
            } else {
                println!("  t={:6.1}s | {notice}", snap.elapsed_s);
            }
        }

        if let Some(interval_s) = args.eq_toggle
            && snap.elapsed_s >= next_eq_toggle_s
        {
            eq_is_flat = !eq_is_flat;
            for (info, &spec_sound) in initial_infos.iter().zip(spec_sounds.iter()) {
                let next_sound = if eq_is_flat {
                    SoundSettings::default()
                } else {
                    spec_sound
                };
                engine.set_output_sound(info.id, next_sound);
            }
            let target_label = if eq_is_flat { "flat" } else { "spec" };
            let notice = format!("eq-toggle t={:.2}s -> {target_label}", snap.elapsed_s);
            if args.interactive {
                failure_notices.push(notice);
                force_ui_redraw = true;
            } else {
                println!("  {notice}");
            }
            while next_eq_toggle_s <= snap.elapsed_s {
                next_eq_toggle_s += interval_s;
            }
        }

        for (i, out) in snap.outputs.iter().enumerate() {
            if out.failed && !reported_failed[i] {
                reported_failed[i] = true;
                let msg = format!(
                    "Output o{} ({}) stopped: {}",
                    out.id.0 + 1,
                    out.name,
                    out.error.as_deref().unwrap_or("unknown error")
                );
                if args.interactive {
                    failure_notices.push(msg);
                    force_ui_redraw = true;
                } else {
                    eprintln!("Warning: {msg}");
                }
            }
        }

        if snap.elapsed_s - last_sample_s >= 0.100 {
            last_sample_s = snap.elapsed_s;
            samples.push(SamplePoint {
                t_s: snap.elapsed_s,
                outputs: snap
                    .outputs
                    .iter()
                    .map(|o| OutputSamplePoint {
                        corr_ppm: o.corr_ppm,
                        filtered_fill_ms: o.filtered_fill_ms,
                        failed: o.failed,
                    })
                    .collect(),
            });
        }

        if snap.elapsed_s >= next_log_s {
            if let Some(writer) = csv_writer.as_mut() {
                write_csv_row(writer, &snap)?;
            }
            if !args.interactive {
                print_status_line(&snap);
            }
            while next_log_s <= snap.elapsed_s {
                next_log_s += log_interval_s;
            }
        }

        if args.interactive && (force_ui_redraw || snap.elapsed_s >= next_ui_s) {
            render_interactive_table(
                &engine,
                &snap,
                selected_idx,
                follow.as_ref().map(|f| f.name.as_str()),
                &failure_notices,
            )?;
            next_ui_s = snap.elapsed_s + ui_interval_s;
        }

        if snap.source_error.is_some() || snap.all_outputs_failed || snap.stopped {
            break;
        }
        if args.seconds > 0 && snap.elapsed_s >= args.seconds as f64 {
            break;
        }
    }

    // Restore terminal before printing final summary or errors.
    drop(raw_guard);

    let source_info = engine.source_info().clone();
    let output_infos = engine.output_infos();
    let final_snap = engine.shutdown()?;

    if let Some(writer) = csv_writer.as_mut() {
        writer.flush()?;
    }

    if args.interactive && !failure_notices.is_empty() {
        for msg in &failure_notices {
            eprintln!("Warning: {msg}");
        }
    }

    print_summary(
        &source_info,
        &output_infos,
        &final_snap,
        &samples,
        args.target_ms,
    );

    if let Some(err) = final_snap.source_error {
        anyhow::bail!("source stream failed: {err}");
    }
    if final_snap.all_outputs_failed {
        anyhow::bail!("all output streams failed");
    }

    Ok(())
}

fn format_sound_compact(s: &SoundSettings) -> String {
    if s.is_neutral() && s.preamp_auto {
        return "flat".to_string();
    }
    let mut parts = Vec::new();
    if s.bands_db.iter().any(|v| *v != 0.0) {
        let eq: Vec<String> = s
            .bands_db
            .iter()
            .map(|v| {
                let formatted = format!("{v:.1}");
                formatted.trim_end_matches(".0").to_string()
            })
            .collect();
        parts.push(format!("eq={}", eq.join(":")));
    }
    if !s.preamp_auto {
        parts.push(format!("preamp={:.1}dB", s.preamp_db));
    } else if s.effective_preamp_db() != 0.0 {
        parts.push(format!("preamp=auto({:.1}dB)", s.effective_preamp_db()));
    }
    if s.balance != 0.0 {
        parts.push(format!("bal={:+.2}", s.balance));
    }
    parts.join(" ")
}

fn print_startup_banner(
    engine: &Engine,
    output_infos: &[OutputInfo],
    spec_sounds: &[SoundSettings],
    follow: Option<&FollowVolume>,
    args: &MultiArgs,
) {
    let src = engine.source_info();
    println!(
        "Source : {} | {} Hz {}ch",
        src.description, src.sample_rate, src.channels
    );
    for (idx, out) in output_infos.iter().enumerate() {
        let buf_ms = (out.buffer_frames as f64 / out.format.sample_rate as f64) * 1000.0;
        let sound_str = format_sound_compact(&spec_sounds[idx]);
        println!(
            "Out o{}: {} | {} | buf {}f ({buf_ms:.1} ms) | offset {:.1} ms | vol {:.0}% | sound {}",
            out.id.0 + 1,
            out.name,
            format_mix(Some(out.format)),
            out.buffer_frames,
            out.initial_offset_ms,
            out.initial_vol_pct,
            sound_str,
        );
    }
    if let Some(fv) = follow {
        println!("Master : following \"{}\"", fv.name);
    }
    if args.no_drift_correction {
        println!("Drift  : disabled (nominal ratio, measuring only)");
    } else {
        println!("Drift  : active (target {:.1} ms)", args.target_ms);
    }
    if args.silent {
        println!("Output : --silent (DSP active, zeroing final WASAPI buffer)");
    }
    if let Some(after_s) = args.test_tone_after {
        println!("Tone   : injecting All/Beep -18.0 dBFS for 3s at t={after_s:.1}s");
    }
    if let Some(interval_s) = args.eq_toggle {
        println!("Sound  : --eq-toggle every {interval_s:.2}s (spec <-> flat)");
    }
    if let Some(path) = &args.log {
        println!("CSV log: {}", path.display());
    }
}

fn create_csv_writer(
    path: &PathBuf,
    source_desc: &str,
    src_fs: u32,
    outputs: &[OutputInfo],
) -> anyhow::Result<BufWriter<File>> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let file = File::create(path)?;
    let mut w = BufWriter::new(file);
    for out in outputs {
        writeln!(
            w,
            "# o{} = {} | {} Hz {}ch | offset {:.1} ms",
            out.id.0 + 1,
            out.name,
            out.format.sample_rate,
            out.format.channels,
            out.initial_offset_ms
        )?;
    }
    writeln!(w, "# source = {source_desc} | {src_fs} Hz")?;

    let mut header = String::from("t_s,src_clock_ppm,master_gain_db");
    for out in outputs {
        let n = out.id.0 + 1;
        header.push_str(&format!(
            ",o{n}_fill_ms,o{n}_corr_ppm,o{n}_clock_ppm,o{n}_underruns,o{n}_overflows,o{n}_offset_ms"
        ));
    }
    writeln!(w, "{header}")?;
    w.flush()?;
    Ok(w)
}

fn write_csv_row(w: &mut BufWriter<File>, snap: &EngineSnapshot) -> anyhow::Result<()> {
    write!(w, "{:.3},", snap.elapsed_s)?;
    if let Some(ppm) = snap.src_clock_ppm {
        write!(w, "{ppm:.2},")?;
    } else {
        write!(w, ",")?;
    }
    if let Some(db) = snap.master_gain_db {
        write!(w, "{db:.2}")?;
    }

    for out in &snap.outputs {
        write!(w, ",")?;
        if let Some(fill) = out.fill_ms {
            write!(w, "{fill:.2}")?;
        }
        write!(w, ",")?;
        if !out.failed {
            write!(w, "{:.2}", out.corr_ppm)?;
        }
        write!(w, ",")?;
        if let Some(clk) = out.clock_ppm {
            write!(w, "{clk:.2}")?;
        }
        write!(
            w,
            ",{},{},{:.1}",
            out.underruns, out.overflows, out.offset_ms
        )?;
    }
    writeln!(w)?;
    w.flush()?;
    Ok(())
}

fn print_status_line(snap: &EngineSnapshot) {
    let mut line = format!("  t={:6.1}s", snap.elapsed_s);
    for out in &snap.outputs {
        let n = out.id.0 + 1;
        match out.state {
            OutputState::Failed => {
                line.push_str(&format!(" | o{n}: Failed"));
            }
            OutputState::Starting => {
                line.push_str(&format!(" | o{n}: Starting"));
            }
            OutputState::Running => {
                let fill = out
                    .fill_ms
                    .map(|v| format!("{v:.1}ms"))
                    .unwrap_or_else(|| "n/a".to_string());
                line.push_str(&format!(
                    " | o{n}: Running fill={fill} corr={:+.1}ppm ur={}",
                    out.corr_ppm, out.underruns
                ));
            }
        }
    }
    if let Some(target) = snap.test_tone {
        line.push_str(&format!(" | tone={target:?}"));
    }
    println!("{line}");
}

fn render_interactive_table(
    engine: &Engine,
    snap: &EngineSnapshot,
    selected_idx: usize,
    follow_name: Option<&str>,
    notices: &[String],
) -> anyhow::Result<()> {
    let mut out = io::stdout();
    execute!(out, MoveTo(0, 0), Clear(ClearType::All))?;

    let src = engine.source_info();
    let src_ppm = snap
        .src_clock_ppm
        .map(|v| format!("{v:+.2} ppm"))
        .unwrap_or_else(|| "n/a".to_string());
    let master_str = match (follow_name, snap.master_gain_db) {
        (Some(name), Some(db)) if db <= -119.5 => format!(" | master \"{name}\": MUTED"),
        (Some(name), Some(db)) => format!(" | master \"{name}\": {db:.1} dB"),
        _ => String::new(),
    };
    let tone_str = match snap.test_tone {
        Some(t) => format!(" | tone: {t:?}"),
        None => String::new(),
    };

    write!(
        out,
        "ar-proto multi  t={:.1}s | source: {} ({} Hz, clk {src_ppm}, disc {}){master_str}{tone_str}\r\n",
        snap.elapsed_s, src.description, src.sample_rate, snap.src_discontinuities
    )?;
    write!(
        out,
        "Keys: [1..9] select | Left/Right offset -/+5ms (Shift -/+1ms) | Up/Down vol +/-5% | m mute | q quit\r\n\r\n"
    )?;
    write!(
        out,
        "Sel  Out  Device                               Format               Offset   Vol    Mute   Fill     Corr      Clk       UR    OF    State\r\n"
    )?;
    write!(
        out,
        "---  ---  -----------------------------------  -------------------  -------  -----  ----  -------  --------  --------  ----  ----  -----\r\n"
    )?;

    let output_infos = engine.output_infos();
    for (i, (info, st)) in output_infos.iter().zip(snap.outputs.iter()).enumerate() {
        let sel = if i == selected_idx { ">" } else { " " };
        let name = truncate_ascii(&info.name, 35);
        let fmt = format!("{}Hz {}ch", info.format.sample_rate, info.format.channels);
        let fill = st
            .fill_ms
            .map(|v| format!("{v:5.1}ms"))
            .unwrap_or_else(|| "    n/a".to_string());
        let corr = if st.failed {
            "     n/a".to_string()
        } else {
            format!("{:+7.1}", st.corr_ppm)
        };
        let clk = st
            .clock_ppm
            .map(|v| format!("{v:+7.1}"))
            .unwrap_or_else(|| "     n/a".to_string());
        let state = match st.state {
            OutputState::Starting => "START",
            OutputState::Running => "RUN",
            OutputState::Failed => "FAIL",
        };
        let mute_str = if st.muted { "YES" } else { "no" };

        write!(
            out,
            " {sel}   o{:<2}  {:<35}  {:<19}  {:5.0}ms  {:4.0}%  {:<4}  {fill}  {corr}  {clk}  {:>4}  {:>4}  {state}\r\n",
            st.id.0 + 1,
            name,
            fmt,
            st.offset_ms,
            st.vol_pct,
            mute_str,
            st.underruns,
            st.overflows
        )?;
    }

    if !notices.is_empty() {
        write!(out, "\r\nNotices:\r\n")?;
        for msg in notices.iter().rev().take(4).rev() {
            write!(out, "  {msg}\r\n")?;
        }
    }

    out.flush()?;
    Ok(())
}

fn truncate_ascii(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars >= 3 {
        let head: String = taken.chars().take(max_chars - 3).collect();
        format!("{head}...")
    } else {
        taken
    }
}

fn print_summary(
    source_info: &ar_engine::engine::SourceInfo,
    output_infos: &[OutputInfo],
    snap: &EngineSnapshot,
    samples: &[SamplePoint],
    target_ms: f64,
) {
    let total_s = snap.elapsed_s;
    let half_s = total_s * 0.5;

    println!("\nMulti-output summary:");
    println!("  run time       : {total_s:.2} s");
    let src_clk_str = snap
        .src_clock_ppm
        .map(|v| format!("{v:+.2} ppm vs QPC"))
        .unwrap_or_else(|| "n/a".to_string());
    println!(
        "  source         : {} ({} Hz {}ch)",
        source_info.description, source_info.sample_rate, source_info.channels
    );
    println!(
        "  source clock   : {src_clk_str} | discontinuities: {}",
        snap.src_discontinuities
    );

    for (i, (info, out)) in output_infos.iter().zip(snap.outputs.iter()).enumerate() {
        let (mean_corr, max_err) = second_half_stats(samples, i, half_s, target_ms, out.corr_ppm);

        let dev_clk_str = out
            .clock_ppm
            .map(|v| format!("{v:+.2} ppm vs QPC"))
            .unwrap_or_else(|| "n/a".to_string());

        let drift_str = match (out.clock_ppm, snap.src_clock_ppm) {
            (Some(dev_ppm), Some(src_ppm)) => {
                let rel = dev_ppm - src_ppm;
                let ms_per_30m = rel.abs() * 1.8;
                format!(
                    "{rel:+.2} ppm (uncorrected this would drift {ms_per_30m:.2} ms per 30 min)"
                )
            }
            _ => "n/a".to_string(),
        };

        let max_err_str = max_err
            .map(|v| format!("{v:.2} ms"))
            .unwrap_or_else(|| "n/a".to_string());

        println!(
            "\n  [o{}] {} | {}",
            info.id.0 + 1,
            info.name,
            format_mix(Some(info.format))
        );
        if out.failed {
            println!(
                "    status                 : FAILED ({})",
                out.error.as_deref().unwrap_or("unknown error")
            );
        } else {
            println!("    status                 : {:?}", out.state);
        }
        println!("    mean corr (2nd half)   : {mean_corr:+.2} ppm");
        println!("    device clock vs QPC    : {dev_clk_str}");
        println!("    device vs source drift : {drift_str}");
        println!(
            "    underruns / overflows  : {} / {}",
            out.underruns, out.overflows
        );
        println!("    max |filt - target| 2nd: {max_err_str}");
    }
}

fn second_half_stats(
    samples: &[SamplePoint],
    out_idx: usize,
    half_s: f64,
    target_ms: f64,
    fallback_corr: f64,
) -> (f64, Option<f64>) {
    let mut sum_corr = 0.0;
    let mut count_corr = 0usize;
    let mut max_err: Option<f64> = None;

    for sp in samples.iter().filter(|s| s.t_s >= half_s) {
        if let Some(o) = sp.outputs.get(out_idx) {
            if !o.failed {
                sum_corr += o.corr_ppm;
                count_corr += 1;
                if let Some(ff) = o.filtered_fill_ms {
                    let err = (ff - target_ms).abs();
                    max_err = Some(max_err.map_or(err, |m| m.max(err)));
                }
            }
        }
    }

    if count_corr == 0 {
        for sp in samples {
            if let Some(o) = sp.outputs.get(out_idx) {
                if !o.failed {
                    sum_corr += o.corr_ppm;
                    count_corr += 1;
                    if let Some(ff) = o.filtered_fill_ms {
                        let err = (ff - target_ms).abs();
                        max_err = Some(max_err.map_or(err, |m| m.max(err)));
                    }
                }
            }
        }
    }

    let mean_corr = if count_corr > 0 {
        sum_corr / count_corr as f64
    } else {
        fallback_corr
    };
    (mean_corr, max_err)
}
