//! Windows default audio endpoint switching via undocumented `IPolicyConfig` and backup/restore.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use wasapi::DeviceEnumerator;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{ERole, WAVEFORMATEX};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows_core::{GUID, HRESULT, HSTRING, IUnknown, IUnknown_Vtbl, PCWSTR, interface};

use crate::com;
use crate::devices::{Dir, Role, default_device_id};

const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

#[allow(non_snake_case)]
mod raw_policy {
    use super::*;

    // Vtable layout adapted from the com-policy-config crate (MIT, https://github.com/sidit77/com-policy-config)
    #[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    pub(super) unsafe trait IPolicyConfig: IUnknown {
        fn GetMixFormat(&self, device_id: PCWSTR, format: *mut *mut WAVEFORMATEX) -> HRESULT;
        fn GetDeviceFormat(
            &self,
            device_id: PCWSTR,
            default: i32,
            format: *mut *mut WAVEFORMATEX,
        ) -> HRESULT;
        fn ResetDeviceFormat(&self, device_id: PCWSTR) -> HRESULT;
        fn SetDeviceFormat(
            &self,
            device_id: PCWSTR,
            endpoint_format: *mut WAVEFORMATEX,
            mix_format: *mut WAVEFORMATEX,
        ) -> HRESULT;
        fn GetProcessingPeriod(
            &self,
            device_id: PCWSTR,
            default: i32,
            default_period: *mut i64,
            min_period: *mut i64,
        ) -> HRESULT;
        fn SetProcessingPeriod(&self, device_id: PCWSTR, period: *mut i64) -> HRESULT;
        fn GetShareMode(&self, device_id: PCWSTR, mode: *mut i32) -> HRESULT;
        fn SetShareMode(&self, device_id: PCWSTR, mode: *mut i32) -> HRESULT;
        fn GetPropertyValue(
            &self,
            device_id: PCWSTR,
            b_fx_store: i32,
            key: *const PROPERTYKEY,
            pv: *mut PROPVARIANT,
        ) -> HRESULT;
        fn SetPropertyValue(
            &self,
            device_id: PCWSTR,
            b_fx_store: i32,
            key: *const PROPERTYKEY,
            pv: *mut PROPVARIANT,
        ) -> HRESULT;
        pub(super) fn SetDefaultEndpoint(&self, device_id: PCWSTR, role: ERole) -> HRESULT;
        pub(super) fn SetEndpointVisibility(&self, device_id: PCWSTR, visible: i32) -> HRESULT;
    }
}

use raw_policy::IPolicyConfig;

/// Enables (`visible = true`) or disables an audio endpoint, like "Enable"/"Disable" in the
/// Windows Sound control panel. The endpoint keeps its ID; a disabled endpoint is hidden from
/// apps and cannot be picked as a Windows default.
pub fn set_endpoint_visibility(device_id: &str, visible: bool) -> anyhow::Result<()> {
    com::init_mta()?;
    let w_id = HSTRING::from(device_id);
    // SAFETY: COM is initialized; `CLSID_POLICY_CONFIG_CLIENT` implements `IPolicyConfig`
    // and `w_id` stays alive for the duration of `SetEndpointVisibility`.
    let hr = unsafe {
        let policy: IPolicyConfig = CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
            .context("failed to instantiate CPolicyConfigClient")?;
        policy.SetEndpointVisibility(PCWSTR(w_id.as_ptr()), i32::from(visible))
    };
    hr.ok()
        .with_context(|| format!("SetEndpointVisibility({visible}) failed for {device_id}"))?;
    Ok(())
}

/// Sets the Windows default audio endpoint for `role` to `device_id`.
pub fn set_default_endpoint(device_id: &str, role: Role) -> anyhow::Result<()> {
    com::init_mta()?;
    let w_id = HSTRING::from(device_id);
    // SAFETY: COM is initialized; `CLSID_POLICY_CONFIG_CLIENT` implements `IPolicyConfig`
    // and `w_id` stays alive for the duration of `SetDefaultEndpoint`.
    let hr = unsafe {
        let policy: IPolicyConfig = CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
            .context("failed to instantiate CPolicyConfigClient")?;
        policy.SetDefaultEndpoint(PCWSTR(w_id.as_ptr()), role.into())
    };
    hr.ok()
        .with_context(|| format!("SetDefaultEndpoint failed for role {role:?}"))?;
    Ok(())
}

/// Serialized backup of default render endpoints across roles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultsBackup {
    pub saved_unix_s: u64,
    pub entries: Vec<BackupEntry>,
}

/// One saved `(role, id, name)` entry in [`DefaultsBackup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupEntry {
    pub role: Role,
    pub id: String,
    pub name: String,
}

/// Returns `%APPDATA%\AudioRouter\proto-default-backup.json`.
pub fn backup_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("AudioRouter").join("proto-default-backup.json")
}

/// Saves the current default render endpoints if no backup file exists yet.
/// Returns `Ok(true)` if created, `Ok(false)` if a backup already existed (never overwrites).
pub fn save_backup_if_absent() -> anyhow::Result<bool> {
    let path = backup_path();
    if path.exists() {
        return Ok(false);
    }

    com::init_mta()?;
    let enumerator = DeviceEnumerator::new()?;
    let mut entries = Vec::new();
    for role in [Role::Console, Role::Multimedia, Role::Communications] {
        if let Some(id) = default_device_id(Dir::Render, role)? {
            let name = enumerator
                .get_device(&id)
                .and_then(|d| d.get_friendlyname())
                .unwrap_or_else(|_| id.clone());
            entries.push(BackupEntry { role, id, name });
        }
    }

    let saved_unix_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let backup = DefaultsBackup {
        saved_unix_s,
        entries,
    };
    let json = serde_json::to_string_pretty(&backup)?;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            file.write_all(json.as_bytes())?;
            file.flush()?;
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(err.into()),
    }
}

/// Restores every role stored in [`backup_path`], verifies by reading back,
/// and deletes the backup file only if all roles were restored and verified.
/// Returns an empty `Vec` if no backup file exists.
pub fn restore_backup() -> anyhow::Result<Vec<String>> {
    let path = backup_path();
    if !path.exists() {
        return Ok(Vec::new());
    }

    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read backup {}", path.display()))?;
    let backup: DefaultsBackup = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse backup {}", path.display()))?;

    let mut messages = Vec::with_capacity(backup.entries.len());
    let mut all_ok = true;

    for entry in &backup.entries {
        if let Err(err) = set_default_endpoint(&entry.id, entry.role) {
            all_ok = false;
            messages.push(format!(
                "FAIL {:?} -> {} ({}): {err:#}",
                entry.role, entry.name, entry.id
            ));
            continue;
        }

        match wait_for_default(Dir::Render, entry.role, &entry.id, Duration::from_secs(2)) {
            Ok(Some(elapsed)) => messages.push(format!(
                "OK {:?} -> {} ({}) in {:.0} ms",
                entry.role,
                entry.name,
                entry.id,
                elapsed.as_secs_f64() * 1000.0
            )),
            Ok(None) => {
                all_ok = false;
                let actual = default_device_id(Dir::Render, entry.role).ok().flatten();
                messages.push(format!(
                    "FAIL {:?} -> expected {} ({}), read back {:?}",
                    entry.role, entry.name, entry.id, actual
                ));
            }
            Err(err) => {
                all_ok = false;
                messages.push(format!(
                    "FAIL {:?} -> {} ({}): verify error: {err:#}",
                    entry.role, entry.name, entry.id
                ));
            }
        }
    }

    if !all_ok {
        anyhow::bail!(
            "failed to restore all roles (backup preserved at {}):\n{}",
            path.display(),
            messages.join("\n")
        );
    }

    fs::remove_file(&path)
        .with_context(|| format!("restored all roles but failed to remove {}", path.display()))?;
    Ok(messages)
}

fn wait_for_default(
    dir: Dir,
    role: Role,
    expected_id: &str,
    timeout: Duration,
) -> anyhow::Result<Option<Duration>> {
    let start = Instant::now();
    loop {
        if default_device_id(dir, role)?.as_deref() == Some(expected_id) {
            return Ok(Some(start.elapsed()));
        }
        if start.elapsed() >= timeout {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_backup_json_round_trip() {
        let original = DefaultsBackup {
            saved_unix_s: 1_764_854_400,
            entries: vec![
                BackupEntry {
                    role: Role::Console,
                    id: "{0.0.0.00000000}.{1111}".to_string(),
                    name: "Speakers (Test)".to_string(),
                },
                BackupEntry {
                    role: Role::Multimedia,
                    id: "{0.0.0.00000000}.{1111}".to_string(),
                    name: "Speakers (Test)".to_string(),
                },
                BackupEntry {
                    role: Role::Communications,
                    id: "{0.0.0.00000000}.{2222}".to_string(),
                    name: "Headphones (Test)".to_string(),
                },
            ],
        };

        let json = serde_json::to_string_pretty(&original).expect("serialize");
        let parsed: DefaultsBackup = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, original);
    }
}
