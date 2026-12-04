use ar_engine::devices::{DevState, Dir, Role, default_device_id, list_devices};
use clap::Args;

use super::format_mix;

#[derive(Args)]
pub struct DevicesArgs {
    /// Include disabled, not-present, and unplugged devices
    #[arg(long)]
    all: bool,
}

pub fn run(args: DevicesArgs) -> anyhow::Result<()> {
    print_section("RENDER", Dir::Render, args.all)?;
    println!();
    print_section("CAPTURE", Dir::Capture, args.all)?;
    Ok(())
}

fn print_section(title: &str, dir: Dir, include_inactive: bool) -> anyhow::Result<()> {
    let console = default_device_id(dir, Role::Console)?;
    let multimedia = default_device_id(dir, Role::Multimedia)?;
    let comms = default_device_id(dir, Role::Communications)?;

    let list = list_devices(dir, include_inactive)?;
    println!("{title} ({}):", list.len());
    for (idx, dev) in list.iter().enumerate() {
        let mut roles = String::new();
        roles.push(if console.as_deref() == Some(&dev.id) { 'C' } else { '-' });
        roles.push(if multimedia.as_deref() == Some(&dev.id) { 'M' } else { '-' });
        roles.push(if comms.as_deref() == Some(&dev.id) { 'X' } else { '-' });

        let period = match (dev.default_period_ms, dev.min_period_ms) {
            (Some(def_ms), Some(min_ms)) => format!("period {def_ms:.2}/{min_ms:.2} ms"),
            _ => "period -/- ms".to_string(),
        };

        let state = match dev.state {
            DevState::Active => "Active",
            DevState::Disabled => "Disabled",
            DevState::NotPresent => "NotPresent",
            DevState::Unplugged => "Unplugged",
        };

        println!(
            "  [{idx}] {} | {} | {} | {} | [{}]",
            dev.name,
            format_mix(dev.mix_format),
            period,
            state,
            roles
        );
        println!("      id: {}", dev.id);
    }
    Ok(())
}
