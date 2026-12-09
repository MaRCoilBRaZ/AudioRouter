use std::time::Duration;

use ar_engine::devices::{DevState, Dir, list_devices, select, wait_for_state};
use ar_engine::policy::set_endpoint_visibility;
use clap::{Args, ValueEnum};

const WAIT: Duration = Duration::from_secs(5);

#[derive(Args)]
pub struct VisibilityArgs {
    /// Endpoint direction
    #[arg(value_enum)]
    dir: CliDir,
    /// Endpoint (ID, exact name, or unique substring); disabled endpoints are included
    device: String,
    /// What to do with the endpoint
    #[arg(value_enum)]
    action: Action,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliDir {
    Render,
    Capture,
}

#[derive(Clone, Copy, ValueEnum)]
enum Action {
    /// Print the current state
    Get,
    /// Enable the endpoint (like "Enable" in the Sound control panel)
    Show,
    /// Disable the endpoint (like "Disable" in the Sound control panel)
    Hide,
    /// Disable, wait, then enable again, timing both steps
    Test,
}

pub fn run(args: VisibilityArgs) -> anyhow::Result<()> {
    let dir = match args.dir {
        CliDir::Render => Dir::Render,
        CliDir::Capture => Dir::Capture,
    };
    let devices: Vec<_> = list_devices(dir, true)?
        .into_iter()
        .filter(|d| matches!(d.state, DevState::Active | DevState::Disabled))
        .collect();
    let candidates: Vec<(String, String)> =
        devices.iter().map(|d| (d.id.clone(), d.name.clone())).collect();
    let idx = select(&args.device, &candidates).map_err(|msg| anyhow::anyhow!("{msg}"))?;
    let dev = &devices[idx];
    println!("{} ({}) state={:?}", dev.name, dev.id, dev.state);

    match args.action {
        Action::Get => Ok(()),
        Action::Show => apply(&dev.id, true),
        Action::Hide => apply(&dev.id, false),
        Action::Test => {
            let hidden = apply(&dev.id, false);
            // Always try to enable it again, even if the hide step looked wrong.
            let shown = apply(&dev.id, true);
            hidden.and(shown)
        }
    }
}

fn apply(id: &str, visible: bool) -> anyhow::Result<()> {
    let want = if visible {
        DevState::Active
    } else {
        DevState::Disabled
    };
    set_endpoint_visibility(id, visible)?;
    match wait_for_state(id, want, WAIT)? {
        Some(elapsed) => {
            println!(
                "{} -> {want:?} in {:.0} ms",
                if visible { "show" } else { "hide" },
                elapsed.as_secs_f64() * 1000.0
            );
            Ok(())
        }
        None => anyhow::bail!(
            "call returned OK but the state did not become {want:?} within {} s",
            WAIT.as_secs()
        ),
    }
}
