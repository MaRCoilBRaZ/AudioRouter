import { clamp } from './format';
import {
  BAND_LIMIT_DB,
  cloneSoundSettings,
  EQ_FREQS_HZ,
  PREAMP_LIMIT_DB,
  PRESET_FLAT_ID,
  sameSound,
} from './sound';
import type { DeviceSoundView, ProfileView, RouterState, SoundSettings } from './types';

export const MAX_USER_PROFILES = 50;
export const MAX_PROFILE_NAME_LEN = 32;

const BUILTIN_PRESETS: ReadonlyArray<{ id: string; name: string; bandsDb: number[] }> = [
  {
    id: PRESET_FLAT_ID,
    name: 'Flat',
    bandsDb: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
  },
  {
    id: 'preset:bass-boost',
    name: 'Bass Boost',
    bandsDb: [6, 5, 4, 2, 0.5, 0, 0, 0, 0, 0],
  },
  {
    id: 'preset:vocal',
    name: 'Vocal',
    bandsDb: [-3, -2, -1, 0, 1.5, 3, 3.5, 2.5, 1, 0],
  },
  {
    id: 'preset:treble',
    name: 'Treble',
    bandsDb: [0, 0, 0, 0, 0, 0.5, 1.5, 3, 4.5, 5.5],
  },
];

export function createBuiltinProfiles(): ProfileView[] {
  return BUILTIN_PRESETS.map((p) => ({
    id: p.id,
    name: p.name,
    builtin: true,
    settings: {
      bandsDb: [...p.bandsDb],
      preampDb: 0,
      preampAuto: true,
      balance: 0,
    },
    deviceIds: [],
  }));
}

export function createDefaultDeviceSound(): DeviceSoundView {
  return {
    profileId: PRESET_FLAT_ID,
    settings: {
      bandsDb: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
      preampDb: 0,
      preampAuto: true,
      balance: 0,
    },
    modified: false,
  };
}

export function sanitizeSoundSettings(raw: SoundSettings): SoundSettings {
  return {
    bandsDb: Array.from({ length: EQ_FREQS_HZ.length }, (_, i) => {
      const val = Number(raw.bandsDb[i] ?? 0);
      return Number.isFinite(val) ? clamp(val, -BAND_LIMIT_DB, BAND_LIMIT_DB) : 0;
    }),
    preampDb: Number.isFinite(raw.preampDb)
      ? clamp(raw.preampDb, -PREAMP_LIMIT_DB, PREAMP_LIMIT_DB)
      : 0,
    preampAuto: Boolean(raw.preampAuto),
    balance: Number.isFinite(raw.balance) ? clamp(raw.balance, -1, 1) : 0,
  };
}

/** Keeps each profile's deviceIds list synchronized with the current devices array. */
export function syncProfileDeviceLinks(state: RouterState): void {
  const byProfile = new Map<string, string[]>();
  for (const dev of state.devices) {
    if (dev.sound.profileId !== null) {
      let list = byProfile.get(dev.sound.profileId);
      if (!list) {
        list = [];
        byProfile.set(dev.sound.profileId, list);
      }
      list.push(dev.id);
    }
  }
  for (const profile of state.profiles) {
    profile.deviceIds = byProfile.get(profile.id) ?? [];
  }
}

function validateProfileName(
  profiles: ProfileView[],
  rawName: string,
  excludeProfileId?: string,
): string {
  const trimmed = rawName.trim();
  if (trimmed.length === 0) {
    throw new Error('Enter a profile name.');
  }
  if (trimmed.length > MAX_PROFILE_NAME_LEN) {
    throw new Error('Use 32 characters or fewer.');
  }
  const lower = trimmed.toLowerCase();
  const conflict = profiles.find(
    (p) => p.id !== excludeProfileId && p.name.toLowerCase() === lower,
  );
  if (conflict) {
    throw new Error(`A profile named "${trimmed}" already exists.`);
  }
  return trimmed;
}

function nextUserProfileId(profiles: ProfileView[]): string {
  let maxN = 0;
  for (const p of profiles) {
    if (!p.builtin && /^p(\d+)$/.test(p.id)) {
      const n = Number(p.id.slice(1));
      if (n > maxN) maxN = n;
    }
  }
  return `p${maxN + 1}`;
}

function makeDuplicateName(profiles: ProfileView[], sourceName: string): string {
  const existing = new Set(profiles.map((p) => p.name.toLowerCase()));
  for (let n = 1; ; n++) {
    const suffix = n === 1 ? ' copy' : ` copy ${n}`;
    const maxBase = MAX_PROFILE_NAME_LEN - suffix.length;
    const base = sourceName.slice(0, maxBase).trimEnd();
    const candidate = `${base}${suffix}`;
    if (!existing.has(candidate.toLowerCase())) {
      return candidate;
    }
  }
}

export function setDeviceSoundInState(
  state: RouterState,
  deviceId: string,
  settings: SoundSettings,
): void {
  const dev = state.devices.find((d) => d.id === deviceId);
  if (!dev) return;
  const clean = sanitizeSoundSettings(settings);
  dev.sound.settings = clean;

  if (dev.sound.profileId !== null) {
    const profile = state.profiles.find((p) => p.id === dev.sound.profileId);
    if (profile) {
      dev.sound.modified = !sameSound(clean, profile.settings);
    } else {
      dev.sound.profileId = null;
      dev.sound.modified = false;
    }
  } else {
    dev.sound.modified = false;
  }
}

export function applySoundProfileInState(
  state: RouterState,
  deviceId: string,
  profileId: string,
): void {
  const profile = state.profiles.find((p) => p.id === profileId);
  if (!profile) {
    throw new Error('This profile no longer exists.');
  }
  const dev = state.devices.find((d) => d.id === deviceId);
  if (!dev) return;
  dev.sound = {
    profileId: profile.id,
    settings: cloneSoundSettings(profile.settings),
    modified: false,
  };
  syncProfileDeviceLinks(state);
}

export function revertDeviceSoundInState(state: RouterState, deviceId: string): void {
  const dev = state.devices.find((d) => d.id === deviceId);
  if (!dev || dev.sound.profileId === null) return;
  const profile = state.profiles.find((p) => p.id === dev.sound.profileId);
  if (!profile) return;
  dev.sound.settings = cloneSoundSettings(profile.settings);
  dev.sound.modified = false;
}

export function resetDeviceSoundInState(state: RouterState, deviceId: string): void {
  applySoundProfileInState(state, deviceId, PRESET_FLAT_ID);
}

export function saveDeviceSoundToProfileInState(state: RouterState, deviceId: string): void {
  const dev = state.devices.find((d) => d.id === deviceId);
  if (!dev || dev.sound.profileId === null) return;
  const profile = state.profiles.find((p) => p.id === dev.sound.profileId);
  if (!profile) {
    throw new Error('This profile no longer exists.');
  }
  if (profile.builtin) {
    throw new Error("Presets can't be changed. Use Save as new.");
  }

  profile.settings = cloneSoundSettings(dev.sound.settings);
  dev.sound.modified = false;

  for (const other of state.devices) {
    if (other.id === dev.id || other.sound.profileId !== profile.id) continue;
    if (!other.sound.modified) {
      other.sound.settings = cloneSoundSettings(profile.settings);
    } else if (sameSound(other.sound.settings, profile.settings)) {
      other.sound.modified = false;
    }
  }
}

export function saveDeviceSoundAsProfileInState(
  state: RouterState,
  deviceId: string,
  name: string,
): string {
  const dev = state.devices.find((d) => d.id === deviceId);
  if (!dev) {
    throw new Error('Device not found.');
  }
  const userCount = state.profiles.filter((p) => !p.builtin).length;
  if (userCount >= MAX_USER_PROFILES) {
    throw new Error('You can keep up to 50 profiles.');
  }
  const validName = validateProfileName(state.profiles, name);
  const newId = nextUserProfileId(state.profiles);
  state.profiles.push({
    id: newId,
    name: validName,
    builtin: false,
    settings: cloneSoundSettings(dev.sound.settings),
    deviceIds: [dev.id],
  });
  dev.sound.profileId = newId;
  dev.sound.modified = false;
  syncProfileDeviceLinks(state);
  return newId;
}

export function renameSoundProfileInState(
  state: RouterState,
  profileId: string,
  name: string,
): void {
  const profile = state.profiles.find((p) => p.id === profileId);
  if (!profile) {
    throw new Error('This profile no longer exists.');
  }
  if (profile.builtin) {
    throw new Error("Presets can't be renamed.");
  }
  profile.name = validateProfileName(state.profiles, name, profile.id);
}

export function duplicateSoundProfileInState(state: RouterState, profileId: string): string {
  const profile = state.profiles.find((p) => p.id === profileId);
  if (!profile) {
    throw new Error('This profile no longer exists.');
  }
  const userCount = state.profiles.filter((p) => !p.builtin).length;
  if (userCount >= MAX_USER_PROFILES) {
    throw new Error('You can keep up to 50 profiles.');
  }
  const newId = nextUserProfileId(state.profiles);
  const copyName = makeDuplicateName(state.profiles, profile.name);
  state.profiles.push({
    id: newId,
    name: copyName,
    builtin: false,
    settings: cloneSoundSettings(profile.settings),
    deviceIds: [],
  });
  syncProfileDeviceLinks(state);
  return newId;
}

export function deleteSoundProfileInState(state: RouterState, profileId: string): void {
  const idx = state.profiles.findIndex((p) => p.id === profileId);
  if (idx === -1) return;
  if (state.profiles[idx].builtin) {
    throw new Error("Presets can't be deleted.");
  }
  state.profiles.splice(idx, 1);
  for (const dev of state.devices) {
    if (dev.sound.profileId === profileId) {
      dev.sound.profileId = null;
      dev.sound.modified = false;
    }
  }
  syncProfileDeviceLinks(state);
}
