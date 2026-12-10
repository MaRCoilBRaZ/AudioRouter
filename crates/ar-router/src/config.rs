use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Context;
use ar_engine::devices::Role;
use ar_engine::engine::SoundSettings;
use serde::{Deserialize, Serialize};

pub const CONFIG_VERSION: u32 = 1;
pub const CONFIG_FILE_NAME: &str = "config.json";
pub const BACKUP_FILE_NAME: &str = "default-backup.json";

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Persisted router configuration stored in `config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouterConfig {
    pub version: u32,
    pub devices: Vec<SavedDevice>,
    /// Switch the communications microphone back when a Bluetooth device takes it on connect.
    #[serde(default = "default_true")]
    pub guard_comms_mic: bool,
    /// Disable the VB-CABLE endpoints while Listen Together is off, so Windows and apps
    /// do not list them and Windows cannot pick them as the default output.
    #[serde(default = "default_true")]
    pub hide_cable_when_off: bool,
    /// Last CABLE Input volume read before the endpoints were hidden (shown while hidden).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cable_volume_hint: Option<CableVolumeHint>,
    /// User-defined sound profiles.
    #[serde(default)]
    pub profiles: Vec<SoundProfile>,
}

/// CABLE Input volume remembered while the endpoint is disabled and cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CableVolumeHint {
    pub volume_pct: f32,
    pub muted: bool,
}

fn default_true() -> bool {
    true
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            devices: Vec::new(),
            guard_comms_mic: true,
            hide_cable_when_off: true,
            cable_volume_hint: None,
            profiles: Vec::new(),
        }
    }
}

/// Per-device sound selection: an optional profile link plus optional custom overrides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSound {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<SoundSettings>,
}

impl Default for DeviceSound {
    fn default() -> Self {
        Self {
            profile_id: Some(crate::profiles::PRESET_FLAT.to_string()),
            custom: None,
        }
    }
}

/// User-defined or built-in sound profile (10-band EQ, preamp, balance).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundProfile {
    pub id: String,
    pub name: String,
    pub settings: SoundSettings,
}

/// Persisted settings for a single saved render output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedDevice {
    pub id: String,
    pub name: String,
    pub included: bool,
    pub volume_pct: f32,
    pub offset_ms: f64,
    pub muted: bool,
    #[serde(default)]
    pub sound: DeviceSound,
}

/// Persisted backup of Windows default render endpoints across roles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultsBackup {
    pub saved_unix_s: u64,
    pub entries: Vec<BackupEntry>,
}

/// One saved `(role, id, name)` entry inside [`DefaultsBackup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    pub role: Role,
    pub id: String,
    pub name: String,
}

/// Result of loading `config.json` from disk.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigLoadResult {
    pub config: RouterConfig,
    /// Set to `Some("config.json.bad-<unix>")` when a corrupt file was quarantined.
    pub damaged_backup_name: Option<String>,
}

pub fn config_path(config_dir: &Path) -> PathBuf {
    config_dir.join(CONFIG_FILE_NAME)
}

pub fn backup_path(config_dir: &Path) -> PathBuf {
    config_dir.join(BACKUP_FILE_NAME)
}

/// Atomically writes `bytes` to `target` via a same-directory temporary file and rename.
pub fn atomic_write(target: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create directory {}", parent.display()))?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = parent.join(format!(".{file_name}.tmp-{pid}-{seq}"));

    let write_res = (|| -> anyhow::Result<()> {
        let mut file = fs::File::create(&tmp_path)
            .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "failed to atomically replace {} from {}",
                target.display(),
                tmp_path.display()
            )
        });
    }

    Ok(())
}

/// Loads `config.json`, returning an empty config if missing, or quarantining corrupt files.
pub fn load_config(config_dir: &Path, unix_s: u64) -> anyhow::Result<ConfigLoadResult> {
    let path = config_path(config_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Ok(ConfigLoadResult {
                config: RouterConfig::default(),
                damaged_backup_name: None,
            });
        }
        Err(_) => {
            let bad_name = quarantine_corrupt_file(&path, config_dir, CONFIG_FILE_NAME, unix_s)?;
            return Ok(ConfigLoadResult {
                config: RouterConfig::default(),
                damaged_backup_name: Some(bad_name),
            });
        }
    };

    match parse_and_sanitize_config(&raw) {
        Ok(config) => Ok(ConfigLoadResult {
            config,
            damaged_backup_name: None,
        }),
        Err(_) => {
            let bad_name = quarantine_corrupt_file(&path, config_dir, CONFIG_FILE_NAME, unix_s)?;
            Ok(ConfigLoadResult {
                config: RouterConfig::default(),
                damaged_backup_name: Some(bad_name),
            })
        }
    }
}

fn parse_and_sanitize_config(raw: &str) -> anyhow::Result<RouterConfig> {
    let parsed: RouterConfig = serde_json::from_str(raw)?;
    if parsed.version != CONFIG_VERSION {
        anyhow::bail!("unsupported config version {}", parsed.version);
    }

    let mut seen = HashSet::new();
    let mut devices = Vec::with_capacity(parsed.devices.len());
    for dev in parsed.devices {
        if dev.id.trim().is_empty() || !seen.insert(dev.id.clone()) {
            continue;
        }
        let volume_pct = if dev.volume_pct.is_finite() {
            dev.volume_pct.clamp(0.0, 100.0)
        } else {
            100.0
        };
        let offset_ms = if dev.offset_ms.is_finite() {
            dev.offset_ms.clamp(0.0, 1000.0)
        } else {
            0.0
        };
        devices.push(SavedDevice {
            id: dev.id,
            name: dev.name,
            included: dev.included,
            volume_pct,
            offset_ms,
            muted: dev.muted,
            sound: dev.sound,
        });
    }

    let mut cfg = RouterConfig {
        version: CONFIG_VERSION,
        devices,
        guard_comms_mic: parsed.guard_comms_mic,
        hide_cable_when_off: parsed.hide_cable_when_off,
        cable_volume_hint: parsed
            .cable_volume_hint
            .filter(|h| h.volume_pct.is_finite())
            .map(|h| CableVolumeHint {
                volume_pct: h.volume_pct.clamp(0.0, 100.0),
                muted: h.muted,
            }),
        profiles: parsed.profiles,
    };
    crate::profiles::normalize(&mut cfg);
    Ok(cfg)
}

fn quarantine_corrupt_file(
    src_path: &Path,
    config_dir: &Path,
    base_name: &str,
    unix_s: u64,
) -> anyhow::Result<String> {
    let mut candidate = format!("{base_name}.bad-{unix_s}");
    let mut dst = config_dir.join(&candidate);
    let mut suffix = 1u32;
    while dst.exists() {
        candidate = format!("{base_name}.bad-{unix_s}-{suffix}");
        dst = config_dir.join(&candidate);
        suffix += 1;
    }
    fs::rename(src_path, &dst).with_context(|| {
        format!(
            "failed to rename damaged file {} to {}",
            src_path.display(),
            dst.display()
        )
    })?;
    Ok(candidate)
}

/// Persists `config.json` atomically.
pub fn save_config(config_dir: &Path, cfg: &RouterConfig) -> anyhow::Result<()> {
    let json = serde_json::to_string_pretty(cfg)?;
    atomic_write(&config_path(config_dir), json.as_bytes())
}

/// Loads `default-backup.json` if present (`Ok(None)` when absent).
pub fn load_backup(config_dir: &Path) -> anyhow::Result<Option<DefaultsBackup>> {
    let path = backup_path(config_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    let parsed: DefaultsBackup = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    Ok(Some(parsed))
}

/// Quarantines a corrupt `default-backup.json` so crash recovery does not loop on it.
pub fn quarantine_corrupt_backup(config_dir: &Path, unix_s: u64) -> anyhow::Result<String> {
    let path = backup_path(config_dir);
    quarantine_corrupt_file(&path, config_dir, BACKUP_FILE_NAME, unix_s)
}

/// Saves `default-backup.json` atomically.
pub fn save_backup_atomic(config_dir: &Path, backup: &DefaultsBackup) -> anyhow::Result<()> {
    let json = serde_json::to_string_pretty(backup)?;
    atomic_write(&backup_path(config_dir), json.as_bytes())
}

/// Removes `default-backup.json` if it exists.
pub fn remove_backup(config_dir: &Path) -> anyhow::Result<()> {
    let path = backup_path(config_dir);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("failed to remove {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ar-router-cfg-test-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_config_returns_empty() {
        let dir = temp_dir("missing");
        let res = load_config(&dir, 1_700_000_000).unwrap();
        assert_eq!(res.config, RouterConfig::default());
        assert_eq!(res.damaged_backup_name, None);
        assert!(!config_path(&dir).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_config_is_quarantined_and_returns_empty() {
        let dir = temp_dir("corrupt");
        fs::write(config_path(&dir), b"{ not valid json !!!").unwrap();

        let res = load_config(&dir, 1_700_000_123).unwrap();
        assert_eq!(res.config, RouterConfig::default());
        assert_eq!(
            res.damaged_backup_name.as_deref(),
            Some("config.json.bad-1700000123")
        );
        assert!(!config_path(&dir).exists());
        assert!(dir.join("config.json.bad-1700000123").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsupported_version_config_is_treated_as_corrupt() {
        let dir = temp_dir("bad-ver");
        fs::write(config_path(&dir), br#"{"version":99,"devices":[]}"#).unwrap();

        let res = load_config(&dir, 1_700_000_456).unwrap();
        assert_eq!(res.config, RouterConfig::default());
        assert_eq!(
            res.damaged_backup_name.as_deref(),
            Some("config.json.bad-1700000456")
        );
        assert!(dir.join("config.json.bad-1700000456").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_round_trip_uses_expected_camel_case_keys() {
        let dir = temp_dir("roundtrip");
        let cfg = RouterConfig {
            version: 1,
            devices: vec![
                SavedDevice {
                    id: "dev-1".to_string(),
                    name: "Speakers".to_string(),
                    included: true,
                    volume_pct: 82.5,
                    offset_ms: 45.0,
                    muted: false,
                    sound: DeviceSound::default(),
                },
                SavedDevice {
                    id: "dev-2".to_string(),
                    name: "Headphones".to_string(),
                    included: false,
                    volume_pct: 100.0,
                    offset_ms: 120.0,
                    muted: true,
                    sound: DeviceSound {
                        profile_id: Some("p1".to_string()),
                        custom: None,
                    },
                },
            ],
            guard_comms_mic: false,
            hide_cable_when_off: false,
            cable_volume_hint: Some(CableVolumeHint {
                volume_pct: 64.0,
                muted: true,
            }),
            profiles: vec![SoundProfile {
                id: "p1".to_string(),
                name: "Warm".to_string(),
                settings: SoundSettings {
                    bands_db: [3.0, 2.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                    preamp_db: 0.0,
                    preamp_auto: true,
                    balance: 0.0,
                },
            }],
        };

        save_config(&dir, &cfg).unwrap();
        let raw = fs::read_to_string(config_path(&dir)).unwrap();
        assert!(raw.contains("\"volumePct\""));
        assert!(raw.contains("\"offsetMs\""));
        assert!(raw.contains("\"guardCommsMic\": false"));
        assert!(raw.contains("\"hideCableWhenOff\": false"));
        assert!(raw.contains("\"cableVolumeHint\""));

        let loaded = load_config(&dir, 1_700_000_789).unwrap();
        assert_eq!(loaded.damaged_backup_name, None);
        assert_eq!(loaded.config, cfg);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn v010_config_without_sound_or_profiles_defaults_to_flat_preset() {
        let dir = temp_dir("v010");
        fs::write(
            config_path(&dir),
            br#"{"version":1,"devices":[{"id":"dev-1","name":"Speakers","included":true,"volumePct":80.0,"offsetMs":10.0,"muted":false}]}"#,
        )
        .unwrap();
        let res = load_config(&dir, 1_700_000_555).unwrap();
        assert_eq!(res.damaged_backup_name, None);
        assert!(res.config.profiles.is_empty());
        assert_eq!(res.config.devices.len(), 1);
        assert_eq!(res.config.devices[0].sound, DeviceSound::default());
        assert!(!crate::profiles::is_modified(
            &res.config,
            &res.config.devices[0].sound
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_without_guard_comms_mic_defaults_to_on() {
        let dir = temp_dir("guard-default");
        fs::write(config_path(&dir), br#"{"version":1,"devices":[]}"#).unwrap();
        let res = load_config(&dir, 1_700_000_999).unwrap();
        assert_eq!(res.damaged_backup_name, None);
        assert!(res.config.guard_comms_mic);
        assert!(res.config.hide_cable_when_off);
        assert_eq!(res.config.cable_volume_hint, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cable_volume_hint_is_clamped_and_bad_values_dropped() {
        let dir = temp_dir("hint-clamp");
        fs::write(
            config_path(&dir),
            br#"{"version":1,"devices":[],"cableVolumeHint":{"volumePct":180,"muted":false}}"#,
        )
        .unwrap();
        let res = load_config(&dir, 1_700_001_111).unwrap();
        assert_eq!(
            res.config.cable_volume_hint,
            Some(CableVolumeHint {
                volume_pct: 100.0,
                muted: false
            })
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_save_load_remove_round_trip() {
        let dir = temp_dir("backup");
        assert_eq!(load_backup(&dir).unwrap(), None);

        let backup = DefaultsBackup {
            saved_unix_s: 1_700_001_000,
            entries: vec![BackupEntry {
                role: Role::Multimedia,
                id: "id-1".to_string(),
                name: "Realtek".to_string(),
            }],
        };
        save_backup_atomic(&dir, &backup).unwrap();
        assert_eq!(load_backup(&dir).unwrap(), Some(backup));

        remove_backup(&dir).unwrap();
        assert_eq!(load_backup(&dir).unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
