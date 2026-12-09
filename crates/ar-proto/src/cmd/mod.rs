pub mod capture;
pub mod default;
pub mod devices;
pub mod multi;
pub mod router;
pub mod tone;
pub mod visibility;
pub mod volume;

use ar_engine::devices::MixFormat;

pub fn format_mix(fmt: Option<MixFormat>) -> String {
    match fmt {
        Some(f) => {
            let kind = if f.float { "float" } else { "int" };
            format!("{} Hz {}ch {}-bit {}", f.sample_rate, f.channels, f.bits, kind)
        }
        None => "unknown format".to_string(),
    }
}
