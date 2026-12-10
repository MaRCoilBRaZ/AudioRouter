//! Pure sound profile management, preset definitions, and config normalization.

use std::collections::HashSet;

use ar_engine::engine::{EQ_BANDS, SoundSettings};

use crate::config::{DeviceSound, RouterConfig, SoundProfile};
pub use crate::types::{DeviceSoundView, ProfileView};

pub const PRESET_FLAT: &str = "preset:flat";
pub const PRESET_BASS_BOOST: &str = "preset:bass-boost";
pub const PRESET_VOCAL: &str = "preset:vocal";
pub const PRESET_TREBLE: &str = "preset:treble";
pub const PROFILE_NAME_MAX_CHARS: usize = 32;
pub const MAX_PROFILES: usize = 50;

fn preset_sound(bands_db: [f32; EQ_BANDS]) -> SoundSettings {
    SoundSettings {
        bands_db,
        preamp_db: 0.0,
        preamp_auto: true,
        balance: 0.0,
    }
}

/// Returns the 4 built-in presets in display order: Flat, Bass Boost, Vocal, Treble.
pub fn presets() -> Vec<SoundProfile> {
    vec![
        SoundProfile {
            id: PRESET_FLAT.to_string(),
            name: "Flat".to_string(),
            settings: preset_sound([0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
        },
        SoundProfile {
            id: PRESET_BASS_BOOST.to_string(),
            name: "Bass Boost".to_string(),
            settings: preset_sound([6.0, 5.0, 4.0, 2.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0]),
        },
        SoundProfile {
            id: PRESET_VOCAL.to_string(),
            name: "Vocal".to_string(),
            settings: preset_sound([-3.0, -2.0, -1.0, 0.0, 1.5, 3.0, 3.5, 2.5, 1.0, 0.0]),
        },
        SoundProfile {
            id: PRESET_TREBLE.to_string(),
            name: "Treble".to_string(),
            settings: preset_sound([0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.5, 3.0, 4.5, 5.5]),
        },
    ]
}

/// Returns `true` if `id` is one of the built-in preset identifiers.
pub fn is_preset(id: &str) -> bool {
    matches!(
        id,
        PRESET_FLAT | PRESET_BASS_BOOST | PRESET_VOCAL | PRESET_TREBLE
    )
}

/// Compares two sanitized [`SoundSettings`]; ignores `preamp_db` while `preamp_auto` is enabled.
pub fn same_sound(a: &SoundSettings, b: &SoundSettings) -> bool {
    let a = a.sanitized();
    let b = b.sanitized();
    a.bands_db == b.bands_db
        && a.balance == b.balance
        && a.preamp_auto == b.preamp_auto
        && (a.preamp_auto || a.preamp_db == b.preamp_db)
}

fn find_profile_in(profiles: &[SoundProfile], id: &str) -> Option<SoundProfile> {
    presets()
        .into_iter()
        .chain(profiles.iter().cloned())
        .find(|p| p.id == id)
}

/// Looks up a built-in preset or user profile by ID.
pub fn find_profile(cfg: &RouterConfig, id: &str) -> Option<SoundProfile> {
    find_profile_in(&cfg.profiles, id)
}

fn effective_settings_in(profiles: &[SoundProfile], sound: &DeviceSound) -> SoundSettings {
    if let Some(custom) = sound.custom {
        return custom.sanitized();
    }
    if let Some(id) = sound.profile_id.as_deref()
        && let Some(profile) = find_profile_in(profiles, id)
    {
        return profile.settings.sanitized();
    }
    SoundSettings::default()
}

/// Resolves the settings actually applied to a device (`custom` if present, else linked profile, else default).
pub fn effective_settings(cfg: &RouterConfig, sound: &DeviceSound) -> SoundSettings {
    effective_settings_in(&cfg.profiles, sound)
}

fn is_modified_in(profiles: &[SoundProfile], sound: &DeviceSound) -> bool {
    let Some(custom) = sound.custom.as_ref() else {
        return false;
    };
    let Some(id) = sound.profile_id.as_deref() else {
        return false;
    };
    let Some(profile) = find_profile_in(profiles, id) else {
        return false;
    };
    !same_sound(custom, &profile.settings)
}

/// True when the device is linked to an existing profile and carries differing `custom` settings.
pub fn is_modified(cfg: &RouterConfig, sound: &DeviceSound) -> bool {
    is_modified_in(&cfg.profiles, sound)
}

fn clean_profile_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn name_exists(profiles: &[SoundProfile], lower_name: &str, exclude_id: Option<&str>) -> bool {
    if presets()
        .iter()
        .any(|p| p.name.to_lowercase() == lower_name)
    {
        return true;
    }
    profiles
        .iter()
        .any(|p| exclude_id != Some(p.id.as_str()) && p.name.to_lowercase() == lower_name)
}

fn validate_profile_name(
    profiles: &[SoundProfile],
    raw: &str,
    exclude_id: Option<&str>,
) -> anyhow::Result<String> {
    let cleaned = clean_profile_name(raw);
    if cleaned.is_empty() {
        anyhow::bail!("Enter a profile name.");
    }
    if cleaned.chars().count() > PROFILE_NAME_MAX_CHARS {
        anyhow::bail!("Use 32 characters or fewer.");
    }
    if name_exists(profiles, &cleaned.to_lowercase(), exclude_id) {
        anyhow::bail!("A profile named \"{cleaned}\" already exists.");
    }
    Ok(cleaned)
}

fn next_profile_id(profiles: &[SoundProfile]) -> String {
    let max_n = profiles
        .iter()
        .filter_map(|p| {
            let rest = p.id.strip_prefix('p')?;
            if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            rest.parse::<u64>().ok()
        })
        .max()
        .unwrap_or(0);
    format!("p{}", max_n.saturating_add(1))
}

/// Sanitizes loaded profiles and device sound links, enforcing limits and uniqueness.
pub fn normalize(cfg: &mut RouterConfig) {
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut used_names: HashSet<String> = presets()
        .into_iter()
        .map(|p| p.name.to_lowercase())
        .collect();
    let mut kept = Vec::new();

    for prof in std::mem::take(&mut cfg.profiles) {
        if kept.len() >= MAX_PROFILES {
            break;
        }
        if prof.id.trim().is_empty()
            || prof.id.starts_with("preset:")
            || !seen_ids.insert(prof.id.clone())
        {
            continue;
        }

        let cleaned = clean_profile_name(&prof.name);
        let truncated = truncate_chars(&cleaned, PROFILE_NAME_MAX_CHARS)
            .trim_end()
            .to_string();
        let name = if truncated.is_empty() || used_names.contains(&truncated.to_lowercase()) {
            let mut n = 1usize;
            loop {
                let candidate = format!("Profile {n}");
                if !used_names.contains(&candidate.to_lowercase()) {
                    break candidate;
                }
                n += 1;
            }
        } else {
            truncated
        };

        used_names.insert(name.to_lowercase());
        kept.push(SoundProfile {
            id: prof.id,
            name,
            settings: prof.settings.sanitized(),
        });
    }
    cfg.profiles = kept;

    let profiles = &cfg.profiles;
    for dev in &mut cfg.devices {
        let mut custom = dev.sound.custom.map(|c| c.sanitized());
        let mut profile_id = dev
            .sound
            .profile_id
            .as_deref()
            .and_then(|id| find_profile_in(profiles, id))
            .map(|prof| {
                if let Some(c) = custom
                    && same_sound(&c, &prof.settings)
                {
                    custom = None;
                }
                prof.id
            });

        if profile_id.is_none() && custom.is_none() {
            profile_id = Some(PRESET_FLAT.to_string());
        }

        dev.sound = DeviceSound { profile_id, custom };
    }
}

/// Updates live sound settings for `device_id`, clearing `custom` if it matches the linked profile.
pub fn set_device_sound(
    cfg: &mut RouterConfig,
    device_id: &str,
    settings: SoundSettings,
) -> anyhow::Result<()> {
    let dev_idx = cfg
        .devices
        .iter()
        .position(|d| d.id == device_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown device."))?;

    let s = settings.sanitized();
    let linked = cfg.devices[dev_idx]
        .sound
        .profile_id
        .as_deref()
        .and_then(|id| find_profile(cfg, id));

    let dev = &mut cfg.devices[dev_idx];
    if let Some(prof) = linked {
        dev.sound.custom = if same_sound(&s, &prof.settings) {
            None
        } else {
            Some(s)
        };
    } else {
        dev.sound.profile_id = None;
        dev.sound.custom = Some(s);
    }
    Ok(())
}

/// Links `device_id` to `profile_id` and clears any custom override.
pub fn apply_profile(
    cfg: &mut RouterConfig,
    device_id: &str,
    profile_id: &str,
) -> anyhow::Result<()> {
    let dev_idx = cfg
        .devices
        .iter()
        .position(|d| d.id == device_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown device."))?;
    if find_profile(cfg, profile_id).is_none() {
        anyhow::bail!("This profile no longer exists.");
    }
    cfg.devices[dev_idx].sound = DeviceSound {
        profile_id: Some(profile_id.to_string()),
        custom: None,
    };
    Ok(())
}

/// Discards custom overrides on `device_id` if it is linked to an existing profile.
pub fn revert_device(cfg: &mut RouterConfig, device_id: &str) -> anyhow::Result<()> {
    let dev_idx = cfg
        .devices
        .iter()
        .position(|d| d.id == device_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown device."))?;
    let has_valid_profile = cfg.devices[dev_idx]
        .sound
        .profile_id
        .as_deref()
        .is_some_and(|id| find_profile(cfg, id).is_some());
    if has_valid_profile {
        cfg.devices[dev_idx].sound.custom = None;
    }
    Ok(())
}

/// Resets `device_id` to the built-in Flat preset.
pub fn reset_device(cfg: &mut RouterConfig, device_id: &str) -> anyhow::Result<()> {
    apply_profile(cfg, device_id, PRESET_FLAT)
}

/// Overwrites the user profile linked to `device_id` with its custom settings.
pub fn save_device_to_profile(cfg: &mut RouterConfig, device_id: &str) -> anyhow::Result<()> {
    let dev_idx = cfg
        .devices
        .iter()
        .position(|d| d.id == device_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown device."))?;

    let Some(pid) = cfg.devices[dev_idx].sound.profile_id.clone() else {
        anyhow::bail!("This device has no profile to save to.");
    };
    if is_preset(&pid) {
        anyhow::bail!("Presets can't be changed. Use Save as new.");
    }
    let Some(prof_idx) = cfg.profiles.iter().position(|p| p.id == pid) else {
        anyhow::bail!("This device has no profile to save to.");
    };
    let Some(custom) = cfg.devices[dev_idx].sound.custom else {
        return Ok(());
    };

    let new_settings = custom.sanitized();
    cfg.profiles[prof_idx].settings = new_settings;
    cfg.devices[dev_idx].sound.custom = None;

    for (idx, other) in cfg.devices.iter_mut().enumerate() {
        if idx != dev_idx
            && other.sound.profile_id.as_deref() == Some(pid.as_str())
            && let Some(c) = other.sound.custom
            && same_sound(&c, &new_settings)
        {
            other.sound.custom = None;
        }
    }
    Ok(())
}

/// Saves `device_id`'s effective settings as a new user profile and links the device to it.
pub fn save_device_as_profile(
    cfg: &mut RouterConfig,
    device_id: &str,
    name: &str,
) -> anyhow::Result<String> {
    let dev_idx = cfg
        .devices
        .iter()
        .position(|d| d.id == device_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown device."))?;
    let cleaned = validate_profile_name(&cfg.profiles, name, None)?;
    if cfg.profiles.len() >= MAX_PROFILES {
        anyhow::bail!("You can keep up to 50 profiles.");
    }

    let id = next_profile_id(&cfg.profiles);
    let settings = effective_settings(cfg, &cfg.devices[dev_idx].sound);
    cfg.profiles.push(SoundProfile {
        id: id.clone(),
        name: cleaned,
        settings,
    });
    cfg.devices[dev_idx].sound = DeviceSound {
        profile_id: Some(id.clone()),
        custom: None,
    };
    Ok(id)
}

/// Renames a user profile.
pub fn rename_profile(
    cfg: &mut RouterConfig,
    profile_id: &str,
    name: &str,
) -> anyhow::Result<()> {
    if is_preset(profile_id) {
        anyhow::bail!("Presets can't be renamed.");
    }
    let prof_idx = cfg
        .profiles
        .iter()
        .position(|p| p.id == profile_id)
        .ok_or_else(|| anyhow::anyhow!("This profile no longer exists."))?;
    let cleaned = validate_profile_name(&cfg.profiles, name, Some(profile_id))?;
    cfg.profiles[prof_idx].name = cleaned;
    Ok(())
}

fn copy_name_for(profiles: &[SoundProfile], base: &str) -> String {
    let base = clean_profile_name(base);
    let make_candidate = |suffix: &str| {
        let suffix_chars = suffix.chars().count();
        let max_base = PROFILE_NAME_MAX_CHARS.saturating_sub(suffix_chars);
        let head = truncate_chars(&base, max_base);
        let head = head.trim_end();
        format!("{head}{suffix}")
    };

    let first = make_candidate(" copy");
    if !name_exists(profiles, &first.to_lowercase(), None) {
        return first;
    }

    let mut n = 2usize;
    loop {
        let candidate = make_candidate(&format!(" copy {n}"));
        if !name_exists(profiles, &candidate.to_lowercase(), None) {
            return candidate;
        }
        n += 1;
    }
}

/// Duplicates any preset or user profile as a new unlinked user profile and returns its ID.
pub fn duplicate_profile(cfg: &mut RouterConfig, profile_id: &str) -> anyhow::Result<String> {
    let source = find_profile(cfg, profile_id)
        .ok_or_else(|| anyhow::anyhow!("This profile no longer exists."))?;
    if cfg.profiles.len() >= MAX_PROFILES {
        anyhow::bail!("You can keep up to 50 profiles.");
    }

    let name = copy_name_for(&cfg.profiles, &source.name);
    let id = next_profile_id(&cfg.profiles);
    cfg.profiles.push(SoundProfile {
        id: id.clone(),
        name,
        settings: source.settings.sanitized(),
    });
    Ok(id)
}

/// Deletes a user profile, converting any linked devices to keep their effective settings as custom.
pub fn delete_profile(cfg: &mut RouterConfig, profile_id: &str) -> anyhow::Result<()> {
    if is_preset(profile_id) {
        anyhow::bail!("Presets can't be deleted.");
    }
    let Some(idx) = cfg.profiles.iter().position(|p| p.id == profile_id) else {
        return Ok(());
    };

    for dev in &mut cfg.devices {
        if dev.sound.profile_id.as_deref() == Some(profile_id) {
            let eff = effective_settings_in(&cfg.profiles, &dev.sound);
            dev.sound = DeviceSound {
                profile_id: None,
                custom: Some(eff),
            };
        }
    }
    cfg.profiles.remove(idx);
    Ok(())
}

/// Builds UI views for the 4 built-in presets followed by all user profiles in config order.
pub fn profile_views(cfg: &RouterConfig) -> Vec<ProfileView> {
    let mut out = Vec::with_capacity(4 + cfg.profiles.len());
    for (builtin, prof) in presets()
        .into_iter()
        .map(|p| (true, p))
        .chain(cfg.profiles.iter().cloned().map(|p| (false, p)))
    {
        let device_ids = cfg
            .devices
            .iter()
            .filter(|d| d.sound.profile_id.as_deref() == Some(prof.id.as_str()))
            .map(|d| d.id.clone())
            .collect();
        out.push(ProfileView {
            id: prof.id,
            name: prof.name,
            builtin,
            settings: prof.settings.sanitized(),
            device_ids,
        });
    }
    out
}

pub(crate) fn device_sound_view_from_profiles(
    profiles: &[SoundProfile],
    sound: &DeviceSound,
) -> DeviceSoundView {
    let profile_id = sound
        .profile_id
        .as_deref()
        .and_then(|id| find_profile_in(profiles, id))
        .map(|p| p.id);
    DeviceSoundView {
        profile_id,
        settings: effective_settings_in(profiles, sound),
        modified: is_modified_in(profiles, sound),
    }
}

/// Builds the UI sound view for a single device.
pub fn device_sound_view(cfg: &RouterConfig, sound: &DeviceSound) -> DeviceSoundView {
    device_sound_view_from_profiles(&cfg.profiles, sound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SavedDevice;

    fn dev(id: &str, sound: DeviceSound) -> SavedDevice {
        SavedDevice {
            id: id.to_string(),
            name: format!("Device {id}"),
            included: true,
            volume_pct: 100.0,
            offset_ms: 0.0,
            muted: false,
            sound,
        }
    }

    fn custom_sound(b0: f32) -> SoundSettings {
        let mut s = SoundSettings::default();
        s.bands_db[0] = b0;
        s
    }

    fn cfg_with(devices: Vec<SavedDevice>, profiles: Vec<SoundProfile>) -> RouterConfig {
        RouterConfig {
            devices,
            profiles,
            ..RouterConfig::default()
        }
    }

    #[test]
    fn presets_match_expected_order_ids_and_bands() {
        let list = presets();
        assert_eq!(list.len(), 4);
        assert_eq!(list[0].id, PRESET_FLAT);
        assert_eq!(list[0].name, "Flat");
        assert_eq!(list[0].settings.bands_db, [0.0; 10]);

        assert_eq!(list[1].id, PRESET_BASS_BOOST);
        assert_eq!(list[1].name, "Bass Boost");
        assert_eq!(
            list[1].settings.bands_db,
            [6.0, 5.0, 4.0, 2.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0]
        );

        assert_eq!(list[2].id, PRESET_VOCAL);
        assert_eq!(list[2].name, "Vocal");
        assert_eq!(
            list[2].settings.bands_db,
            [-3.0, -2.0, -1.0, 0.0, 1.5, 3.0, 3.5, 2.5, 1.0, 0.0]
        );

        assert_eq!(list[3].id, PRESET_TREBLE);
        assert_eq!(list[3].name, "Treble");
        assert_eq!(
            list[3].settings.bands_db,
            [0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.5, 3.0, 4.5, 5.5]
        );

        for p in &list {
            assert!(p.settings.preamp_auto);
            assert_eq!(p.settings.preamp_db, 0.0);
            assert_eq!(p.settings.balance, 0.0);
            assert!(is_preset(&p.id));
        }
        assert!(!is_preset("p1"));
    }

    #[test]
    fn same_sound_ignores_preamp_db_while_auto_is_on_and_sanitizes() {
        let a = SoundSettings {
            bands_db: [0.0; 10],
            preamp_db: -5.0,
            preamp_auto: true,
            balance: -0.0,
        };
        let b = SoundSettings {
            bands_db: [0.0; 10],
            preamp_db: 9.0,
            preamp_auto: true,
            balance: 0.0,
        };
        assert!(same_sound(&a, &b));

        let c = SoundSettings {
            preamp_auto: false,
            preamp_db: 2.0,
            ..a
        };
        let d = SoundSettings {
            preamp_auto: false,
            preamp_db: -2.0,
            ..a
        };
        assert!(!same_sound(&c, &d));
        assert!(!same_sound(&a, &c));
    }

    #[test]
    fn effective_settings_and_is_modified_follow_link_and_custom() {
        let cfg = cfg_with(
            vec![],
            vec![SoundProfile {
                id: "p1".to_string(),
                name: "Mine".to_string(),
                settings: custom_sound(4.0),
            }],
        );
        let linked = DeviceSound {
            profile_id: Some("p1".to_string()),
            custom: None,
        };
        assert_eq!(effective_settings(&cfg, &linked), custom_sound(4.0));
        assert!(!is_modified(&cfg, &linked));

        let modified = DeviceSound {
            profile_id: Some("p1".to_string()),
            custom: Some(custom_sound(7.0)),
        };
        assert_eq!(effective_settings(&cfg, &modified), custom_sound(7.0));
        assert!(is_modified(&cfg, &modified));

        let unlinked = DeviceSound {
            profile_id: None,
            custom: Some(custom_sound(2.0)),
        };
        assert_eq!(effective_settings(&cfg, &unlinked), custom_sound(2.0));
        assert!(!is_modified(&cfg, &unlinked));
    }

    #[test]
    fn unknown_device_returns_exact_error() {
        let mut cfg = RouterConfig::default();
        for err in [
            set_device_sound(&mut cfg, "missing", SoundSettings::default()).unwrap_err(),
            apply_profile(&mut cfg, "missing", PRESET_FLAT).unwrap_err(),
            revert_device(&mut cfg, "missing").unwrap_err(),
            reset_device(&mut cfg, "missing").unwrap_err(),
            save_device_to_profile(&mut cfg, "missing").unwrap_err(),
            save_device_as_profile(&mut cfg, "missing", "New").unwrap_err(),
        ] {
            assert_eq!(err.to_string(), "Unknown device.");
        }
    }

    #[test]
    fn set_device_sound_clears_custom_when_matching_linked_profile() {
        let mut cfg = cfg_with(vec![dev("d1", DeviceSound::default())], vec![]);
        let mut boosted = custom_sound(3.0);
        boosted.bands_db[0] = 30.0; // clamps to 12.0
        set_device_sound(&mut cfg, "d1", boosted).unwrap();
        assert_eq!(cfg.devices[0].sound.profile_id.as_deref(), Some(PRESET_FLAT));
        assert_eq!(cfg.devices[0].sound.custom, Some(custom_sound(12.0)));

        set_device_sound(&mut cfg, "d1", SoundSettings::default()).unwrap();
        assert_eq!(cfg.devices[0].sound.custom, None);
    }

    #[test]
    fn set_device_sound_clears_missing_profile_id() {
        let mut cfg = cfg_with(
            vec![dev(
                "d1",
                DeviceSound {
                    profile_id: Some("gone".to_string()),
                    custom: None,
                },
            )],
            vec![],
        );
        set_device_sound(&mut cfg, "d1", custom_sound(2.0)).unwrap();
        assert_eq!(cfg.devices[0].sound.profile_id, None);
        assert_eq!(cfg.devices[0].sound.custom, Some(custom_sound(2.0)));
    }

    #[test]
    fn apply_revert_and_reset_device() {
        let mut cfg = cfg_with(vec![dev("d1", DeviceSound::default())], vec![]);
        let err = apply_profile(&mut cfg, "d1", "missing-prof").unwrap_err();
        assert_eq!(err.to_string(), "This profile no longer exists.");

        apply_profile(&mut cfg, "d1", PRESET_BASS_BOOST).unwrap();
        assert_eq!(
            cfg.devices[0].sound.profile_id.as_deref(),
            Some(PRESET_BASS_BOOST)
        );
        assert_eq!(cfg.devices[0].sound.custom, None);

        set_device_sound(&mut cfg, "d1", custom_sound(1.0)).unwrap();
        assert!(is_modified(&cfg, &cfg.devices[0].sound));

        revert_device(&mut cfg, "d1").unwrap();
        assert_eq!(cfg.devices[0].sound.custom, None);
        assert_eq!(
            cfg.devices[0].sound.profile_id.as_deref(),
            Some(PRESET_BASS_BOOST)
        );

        reset_device(&mut cfg, "d1").unwrap();
        assert_eq!(cfg.devices[0].sound.profile_id.as_deref(), Some(PRESET_FLAT));
        assert_eq!(cfg.devices[0].sound.custom, None);
    }

    #[test]
    fn save_device_to_profile_errors_and_syncs_other_devices() {
        let mut cfg = cfg_with(vec![dev("d1", DeviceSound::default())], vec![]);
        let err = save_device_to_profile(&mut cfg, "d1").unwrap_err();
        assert_eq!(err.to_string(), "Presets can't be changed. Use Save as new.");

        cfg.devices[0].sound = DeviceSound {
            profile_id: None,
            custom: Some(custom_sound(2.0)),
        };
        let err = save_device_to_profile(&mut cfg, "d1").unwrap_err();
        assert_eq!(err.to_string(), "This device has no profile to save to.");

        let pid = save_device_as_profile(&mut cfg, "d1", "Custom").unwrap();
        assert_eq!(pid, "p1");
        cfg.devices.push(dev(
            "d2",
            DeviceSound {
                profile_id: Some(pid.clone()),
                custom: Some(custom_sound(5.0)),
            },
        ));
        // Unmodified save is a no-op
        save_device_to_profile(&mut cfg, "d1").unwrap();
        assert_eq!(cfg.profiles[0].settings, custom_sound(2.0));

        // Modify d1 to match d2's custom, then save d1 -> d2 loses redundant custom too
        set_device_sound(&mut cfg, "d1", custom_sound(5.0)).unwrap();
        save_device_to_profile(&mut cfg, "d1").unwrap();
        assert_eq!(cfg.profiles[0].settings, custom_sound(5.0));
        assert_eq!(cfg.devices[0].sound.custom, None);
        assert_eq!(cfg.devices[1].sound.custom, None);
    }

    #[test]
    fn save_as_rename_validate_names_and_limits() {
        let mut cfg = cfg_with(vec![dev("d1", DeviceSound::default())], vec![]);

        let err = save_device_as_profile(&mut cfg, "d1", " \x07 \n ").unwrap_err();
        assert_eq!(err.to_string(), "Enter a profile name.");

        let long_name = "a".repeat(33);
        let err = save_device_as_profile(&mut cfg, "d1", &long_name).unwrap_err();
        assert_eq!(err.to_string(), "Use 32 characters or fewer.");

        let err = save_device_as_profile(&mut cfg, "d1", "bass boost").unwrap_err();
        assert_eq!(
            err.to_string(),
            "A profile named \"bass boost\" already exists."
        );

        let id1 = save_device_as_profile(&mut cfg, "d1", "  My\tEQ  ").unwrap();
        assert_eq!(id1, "p1");
        assert_eq!(cfg.profiles[0].name, "MyEQ");

        let err = save_device_as_profile(&mut cfg, "d1", "myeq").unwrap_err();
        assert_eq!(err.to_string(), "A profile named \"myeq\" already exists.");

        // Rename preset fails
        let err = rename_profile(&mut cfg, PRESET_FLAT, "Other").unwrap_err();
        assert_eq!(err.to_string(), "Presets can't be renamed.");

        // Rename missing fails
        let err = rename_profile(&mut cfg, "p99", "Other").unwrap_err();
        assert_eq!(err.to_string(), "This profile no longer exists.");

        // Rename self with different casing succeeds
        rename_profile(&mut cfg, "p1", "myeq").unwrap();
        assert_eq!(cfg.profiles[0].name, "myeq");

        // Max 50 profiles limit
        for i in 2..=MAX_PROFILES {
            cfg.profiles.push(SoundProfile {
                id: format!("p{i}"),
                name: format!("Prof {i}"),
                settings: SoundSettings::default(),
            });
        }
        let err = save_device_as_profile(&mut cfg, "d1", "Extra").unwrap_err();
        assert_eq!(err.to_string(), "You can keep up to 50 profiles.");
    }

    #[test]
    fn duplicate_profile_handles_numbering_and_32_char_truncation() {
        let long_base = "12345678901234567890123456 89012"; // 32 chars
        let mut cfg = cfg_with(
            vec![],
            vec![SoundProfile {
                id: "p3".to_string(),
                name: long_base.to_string(),
                settings: custom_sound(2.0),
            }],
        );
        let id1 = duplicate_profile(&mut cfg, "p3").unwrap();
        assert_eq!(id1, "p4");
        assert!(cfg.profiles[1].name.chars().count() <= 32);
        assert!(cfg.profiles[1].name.ends_with(" copy"));
        assert!(!cfg.profiles[1].name.ends_with("  copy"));

        let id2 = duplicate_profile(&mut cfg, "p3").unwrap();
        assert_eq!(id2, "p5");
        assert!(cfg.profiles[2].name.chars().count() <= 32);
        assert!(cfg.profiles[2].name.ends_with(" copy 2"));

        let id3 = duplicate_profile(&mut cfg, PRESET_VOCAL).unwrap();
        assert_eq!(id3, "p6");
        assert_eq!(cfg.profiles[3].name, "Vocal copy");

        assert_eq!(
            duplicate_profile(&mut cfg, "missing").unwrap_err().to_string(),
            "This profile no longer exists."
        );
    }

    #[test]
    fn delete_profile_detaches_devices_preserving_effective_settings() {
        let mut cfg = cfg_with(
            vec![
                dev(
                    "d1",
                    DeviceSound {
                        profile_id: Some("p1".to_string()),
                        custom: None,
                    },
                ),
                dev(
                    "d2",
                    DeviceSound {
                        profile_id: Some("p1".to_string()),
                        custom: Some(custom_sound(8.0)),
                    },
                ),
            ],
            vec![SoundProfile {
                id: "p1".to_string(),
                name: "Rock".to_string(),
                settings: custom_sound(4.0),
            }],
        );

        assert_eq!(
            delete_profile(&mut cfg, PRESET_TREBLE).unwrap_err().to_string(),
            "Presets can't be deleted."
        );
        // Deleting nonexistent profile is a silent no-op
        delete_profile(&mut cfg, "missing").unwrap();

        delete_profile(&mut cfg, "p1").unwrap();
        assert!(cfg.profiles.is_empty());
        assert_eq!(cfg.devices[0].sound.profile_id, None);
        assert_eq!(cfg.devices[0].sound.custom, Some(custom_sound(4.0)));
        assert_eq!(cfg.devices[1].sound.profile_id, None);
        assert_eq!(cfg.devices[1].sound.custom, Some(custom_sound(8.0)));
    }

    #[test]
    fn normalize_cleans_profiles_and_devices() {
        let mut cfg = cfg_with(
            vec![
                dev(
                    "d1",
                    DeviceSound {
                        profile_id: Some("p1".to_string()),
                        custom: Some(custom_sound(3.0)), // matches p1 -> cleared
                    },
                ),
                dev(
                    "d2",
                    DeviceSound {
                        profile_id: Some("nonexistent".to_string()),
                        custom: None,
                    },
                ),
            ],
            vec![
                SoundProfile {
                    id: "".to_string(),
                    name: "EmptyId".to_string(),
                    settings: SoundSettings::default(),
                },
                SoundProfile {
                    id: "preset:custom".to_string(),
                    name: "ReservedId".to_string(),
                    settings: SoundSettings::default(),
                },
                SoundProfile {
                    id: "p1".to_string(),
                    name: "Flat".to_string(), // collides with preset -> Profile 1
                    settings: custom_sound(3.0),
                },
                SoundProfile {
                    id: "p1".to_string(), // duplicate id -> dropped
                    name: "DupId".to_string(),
                    settings: SoundSettings::default(),
                },
                SoundProfile {
                    id: "p2".to_string(),
                    name: "   ".to_string(), // empty name -> Profile 2
                    settings: SoundSettings::default(),
                },
            ],
        );

        normalize(&mut cfg);
        assert_eq!(cfg.profiles.len(), 2);
        assert_eq!(cfg.profiles[0].name, "Profile 1");
        assert_eq!(cfg.profiles[1].name, "Profile 2");
        assert_eq!(cfg.devices[0].sound.profile_id.as_deref(), Some("p1"));
        assert_eq!(cfg.devices[0].sound.custom, None);
        assert_eq!(cfg.devices[1].sound.profile_id.as_deref(), Some(PRESET_FLAT));
        assert_eq!(cfg.devices[1].sound.custom, None);
    }

    #[test]
    fn profile_views_and_device_sound_view_order_and_fields() {
        let cfg = cfg_with(
            vec![
                dev(
                    "d1",
                    DeviceSound {
                        profile_id: Some("p1".to_string()),
                        custom: Some(custom_sound(9.0)),
                    },
                ),
                dev("d2", DeviceSound::default()),
            ],
            vec![SoundProfile {
                id: "p1".to_string(),
                name: "User".to_string(),
                settings: custom_sound(2.0),
            }],
        );
        let views = profile_views(&cfg);
        assert_eq!(views.len(), 5);
        assert!(views[0].builtin);
        assert_eq!(views[0].id, PRESET_FLAT);
        assert_eq!(views[0].device_ids, vec!["d2"]);
        assert!(!views[4].builtin);
        assert_eq!(views[4].id, "p1");
        assert_eq!(views[4].device_ids, vec!["d1"]);

        let d1_view = device_sound_view(&cfg, &cfg.devices[0].sound);
        assert_eq!(d1_view.profile_id.as_deref(), Some("p1"));
        assert_eq!(d1_view.settings, custom_sound(9.0));
        assert!(d1_view.modified);
    }
}
