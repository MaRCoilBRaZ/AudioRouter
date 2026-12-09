use clap::{Parser, Subcommand};

mod cmd;

#[derive(Parser)]
#[command(
    name = "ar-proto",
    about = "Audio Router Phase 0 WASAPI & endpoint validation CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// List audio render and capture endpoints
    Devices(cmd::devices::DevicesArgs),
    /// Generate and play a test tone on a render endpoint
    Tone(cmd::tone::ToneArgs),
    /// Capture audio from an input endpoint with metering and clock drift estimation
    Capture(cmd::capture::CaptureArgs),
    /// Inspect, switch, backup, restore, or test default Windows render endpoints
    Default(cmd::default::DefaultArgs),
    /// Inspect, set, mute, watch, or simulate key presses for endpoint volume
    Volume(cmd::volume::VolumeArgs),
    /// Route one source simultaneously to 1..10 output devices with drift correction
    Multi(cmd::multi::MultiArgs),
    /// Run the high-level Audio Router service with hotplug, default switching, and volume follow
    Router(cmd::router::RouterArgs),
    /// Enable, disable, or test-toggle an audio endpoint (Sound control panel Enable/Disable)
    Visibility(cmd::visibility::VisibilityArgs),
}

fn main() {
    let cli = Cli::parse();
    let res = match cli.command {
        Commands::Devices(args) => cmd::devices::run(args),
        Commands::Tone(args) => cmd::tone::run(args),
        Commands::Capture(args) => cmd::capture::run(args),
        Commands::Default(args) => cmd::default::run(args),
        Commands::Volume(args) => cmd::volume::run(args),
        Commands::Multi(args) => cmd::multi::run(args),
        Commands::Router(args) => cmd::router::run(args),
        Commands::Visibility(args) => cmd::visibility::run(args),
    };

    if let Err(err) = res {
        eprintln!("Error: {err:#}");
        std::process::exit(1);
    }
}
