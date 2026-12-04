use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use ar_engine::com;
use ar_engine::devices::{Dir, Role, default_device_id, find_device, list_devices};
use ar_engine::policy::{backup_path, restore_backup, save_backup_if_absent, set_default_endpoint};
use clap::{Args, Subcommand, ValueEnum};

#[derive(Args)]
pub struct DefaultArgs {
    #[command(subcommand)]
    action: DefaultAction,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum CliRole {
    All,
    Console,
    Multimedia,
    Communications,
}

impl CliRole {
    fn to_roles(self) -> Vec<Role> {
        match self {
            CliRole::All => vec![Role::Console, Role::Multimedia, Role::Communications],
            CliRole::Console => vec![Role::Console],
            CliRole::Multimedia => vec![Role::Multimedia],
            CliRole::Communications => vec![Role::Communications],
        }
    }
}

#[derive(Subcommand)]
enum DefaultAction {
    /// Print current default render and capture devices for each role
    Get,
    /// Save a backup (if absent) and set the default render device
    Set {
        /// Target render device (ID, exact name, or unique substring)
        device: String,
        /// Role(s) to update
        #[arg(long, value_enum, default_value_t = CliRole::All)]
        role: CliRole,
    },
    /// Restore default render devices from backup
    Restore,
    /// Backup, switch all render roles to <DEVICE>, hold, then restore and verify
    Test {
        /// Target render device (ID, exact name, or unique substring)
        device: String,
        /// Seconds to hold the switched default before restoring
        #[arg(long, default_value_t = 5)]
        hold_seconds: u64,
    },
}

pub fn run(args: DefaultArgs) -> anyhow::Result<()> {
    com::init_mta()?;
    match args.action {
        DefaultAction::Get => run_get(),
        DefaultAction::Set { device, role } => run_set(&device, role),
        DefaultAction::Restore => run_restore(),
        DefaultAction::Test {
            device,
            hold_seconds,
        } => run_test(&device, hold_seconds),
    }
}

fn run_get() -> anyhow::Result<()> {
    for (label, dir) in [("RENDER", Dir::Render), ("CAPTURE", Dir::Capture)] {
        let devs = list_devices(dir, true)?;
        println!("{label}:");
        for role in [Role::Console, Role::Multimedia, Role::Communications] {
            match default_device_id(dir, role)? {
                Some(id) => {
                    let name = devs
                        .iter()
                        .find(|d| d.id == id)
                        .map(|d| d.name.as_str())
                        .unwrap_or("<unknown>");
                    println!("  {role:?} -> {name} ({id})");
                }
                None => println!("  {role:?} -> <none>"),
            }
        }
    }
    Ok(())
}

fn run_set(query: &str, cli_role: CliRole) -> anyhow::Result<()> {
    let dev = find_device(Dir::Render, query)?;
    let id = dev.get_id()?;
    let name = dev.get_friendlyname()?;

    let created = save_backup_if_absent()?;
    println!(
        "Backup: {} ({})",
        backup_path().display(),
        if created { "created" } else { "already exists" }
    );

    let mut all_ok = true;
    for role in cli_role.to_roles() {
        set_default_endpoint(&id, role)?;
        match verify_default(role, &id, Duration::from_secs(2))? {
            Some(elapsed) => println!(
                "  OK   {role:?} -> {name} ({id}) in {:.0} ms",
                elapsed.as_secs_f64() * 1000.0
            ),
            None => {
                all_ok = false;
                println!("  FAIL {role:?} -> {name} ({id}) verification timed out");
            }
        }
    }

    if !all_ok {
        anyhow::bail!("one or more roles failed verification");
    }
    Ok(())
}

fn run_restore() -> anyhow::Result<()> {
    let path = backup_path();
    if !path.exists() {
        println!("No backup found, nothing to restore");
        return Ok(());
    }
    let results = restore_backup()?;
    for line in results {
        println!("  {line}");
    }
    println!("Backup restored and removed: {}", path.display());
    Ok(())
}

fn run_test(query: &str, hold_seconds: u64) -> anyhow::Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_handler = Arc::clone(&stop);
    ctrlc::set_handler(move || {
        stop_handler.store(true, Ordering::Relaxed);
    })?;

    let dev = find_device(Dir::Render, query)?;
    let target_id = dev.get_id()?;
    let target_name = dev.get_friendlyname()?;

    let created = save_backup_if_absent()?;
    println!(
        "[1/4] Backup: {} ({})",
        backup_path().display(),
        if created { "created" } else { "already exists" }
    );

    println!("[2/4] Setting all render roles to \"{target_name}\"...");
    let mut set_ok = true;
    for role in [Role::Console, Role::Multimedia, Role::Communications] {
        if let Err(err) = set_default_endpoint(&target_id, role) {
            println!("  FAIL set {role:?}: {err:#}");
            set_ok = false;
            continue;
        }
        match verify_default(role, &target_id, Duration::from_secs(2))? {
            Some(elapsed) => println!(
                "  PASS {role:?} verified in {:.0} ms",
                elapsed.as_secs_f64() * 1000.0
            ),
            None => {
                println!("  FAIL {role:?} verification timed out");
                set_ok = false;
            }
        }
    }

    println!("[3/4] Holding for {hold_seconds}s (Ctrl+C will still restore)...");
    let hold_start = Instant::now();
    let hold_dur = Duration::from_secs(hold_seconds);
    while !stop.load(Ordering::Relaxed) && hold_start.elapsed() < hold_dur {
        thread::sleep(Duration::from_millis(50));
    }
    if stop.load(Ordering::Relaxed) {
        println!("  Interrupted by Ctrl+C, restoring now...");
    }

    println!("[4/4] Restoring backup...");
    let restore_res = restore_backup();
    let restore_ok = match restore_res {
        Ok(lines) => {
            for line in lines {
                println!("  {line}");
            }
            true
        }
        Err(err) => {
            eprintln!("  FAIL restore: {err:#}");
            false
        }
    };

    let overall = set_ok && restore_ok && !stop.load(Ordering::Relaxed);
    println!("Summary: {}", if overall { "PASS" } else { "FAIL" });
    if !overall {
        anyhow::bail!("default endpoint test did not pass all steps");
    }
    Ok(())
}

fn verify_default(
    role: Role,
    expected_id: &str,
    timeout: Duration,
) -> anyhow::Result<Option<Duration>> {
    let start = Instant::now();
    loop {
        if default_device_id(Dir::Render, role)?.as_deref() == Some(expected_id) {
            return Ok(Some(start.elapsed()));
        }
        if start.elapsed() >= timeout {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(10));
    }
}
