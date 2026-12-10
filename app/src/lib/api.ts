import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { openUrl } from '@tauri-apps/plugin-opener';
import { createMockApi } from './mock';
import type { AppInfo, RouterState, SoundSettings, UpdateView } from './types';

export interface RouterApi {
  readonly isMock: boolean;
  getState(): Promise<RouterState>;
  setEnabled(on: boolean): Promise<void>;
  addDevice(deviceId: string): Promise<void>;
  removeDevice(deviceId: string): Promise<void>;
  setDeviceIncluded(deviceId: string, included: boolean): Promise<void>;
  setDeviceVolume(deviceId: string, pct: number): Promise<void>;
  setDeviceMuted(deviceId: string, muted: boolean): Promise<void>;
  setDeviceOffset(deviceId: string, offsetMs: number): Promise<void>;
  setDeviceSound(deviceId: string, settings: SoundSettings): Promise<void>;
  applySoundProfile(deviceId: string, profileId: string): Promise<void>;
  revertDeviceSound(deviceId: string): Promise<void>;
  resetDeviceSound(deviceId: string): Promise<void>;
  saveDeviceSoundToProfile(deviceId: string): Promise<void>;
  saveDeviceSoundAsProfile(deviceId: string, name: string): Promise<string>;
  renameSoundProfile(profileId: string, name: string): Promise<void>;
  duplicateSoundProfile(profileId: string): Promise<string>;
  deleteSoundProfile(profileId: string): Promise<void>;
  setMasterVolume(pct: number): Promise<void>;
  setMasterMuted(muted: boolean): Promise<void>;
  setGuardCommsMic(on: boolean): Promise<void>;
  setHideCableWhenOff(on: boolean): Promise<void>;
  testDevice(deviceId: string): Promise<void>;
  setMetronome(on: boolean): Promise<void>;
  dismissNotice(noticeId: number): Promise<void>;
  setWindowsDefault(deviceId: string): Promise<void>;
  openConfigDir(): Promise<void>;
  appInfo(): Promise<AppInfo>;
  onState(cb: (state: RouterState) => void): () => void;
  openExternalUrl(url: string): Promise<void>;
  getUpdateState(): Promise<UpdateView>;
  checkForUpdates(): Promise<UpdateView>;
  /** Installs the downloaded update; on success Audio Router closes and reopens. */
  installUpdate(resumeListenTogether: boolean): Promise<void>;
  setAutoUpdateCheck(on: boolean): Promise<void>;
  dismissUpdateNotice(): Promise<void>;
  onUpdateState(cb: (view: UpdateView) => void): () => void;
  /** "Restart to update" chosen in the tray menu. */
  onUpdateInstallRequest(cb: () => void): () => void;
}

function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

/** Subscribes to a backend event; the returned function unsubscribes. */
function subscribe<T>(event: string, cb: (payload: T) => void): () => void {
  let active = true;
  let unlistenFn: (() => void) | null = null;
  void listen<T>(event, (e) => {
    if (active) {
      cb(e.payload);
    }
  }).then((fn) => {
    if (active) {
      unlistenFn = fn;
    } else {
      fn();
    }
  });
  return () => {
    active = false;
    if (unlistenFn) {
      unlistenFn();
      unlistenFn = null;
    }
  };
}

function createTauriApi(): RouterApi {
  return {
    isMock: false,
    getState: () => invoke<RouterState>('get_state'),
    setEnabled: (on) => invoke<void>('set_enabled', { on }),
    addDevice: (deviceId) => invoke<void>('add_device', { deviceId }),
    removeDevice: (deviceId) => invoke<void>('remove_device', { deviceId }),
    setDeviceIncluded: (deviceId, included) =>
      invoke<void>('set_device_included', { deviceId, included }),
    setDeviceVolume: (deviceId, pct) =>
      invoke<void>('set_device_volume', { deviceId, pct }),
    setDeviceMuted: (deviceId, muted) =>
      invoke<void>('set_device_muted', { deviceId, muted }),
    setDeviceOffset: (deviceId, offsetMs) =>
      invoke<void>('set_device_offset', { deviceId, offsetMs }),
    setDeviceSound: (deviceId, settings) =>
      invoke<void>('set_device_sound', { deviceId, settings }),
    applySoundProfile: (deviceId, profileId) =>
      invoke<void>('apply_sound_profile', { deviceId, profileId }),
    revertDeviceSound: (deviceId) =>
      invoke<void>('revert_device_sound', { deviceId }),
    resetDeviceSound: (deviceId) =>
      invoke<void>('reset_device_sound', { deviceId }),
    saveDeviceSoundToProfile: (deviceId) =>
      invoke<void>('save_device_sound_to_profile', { deviceId }),
    saveDeviceSoundAsProfile: (deviceId, name) =>
      invoke<string>('save_device_sound_as_profile', { deviceId, name }),
    renameSoundProfile: (profileId, name) =>
      invoke<void>('rename_sound_profile', { profileId, name }),
    duplicateSoundProfile: (profileId) =>
      invoke<string>('duplicate_sound_profile', { profileId }),
    deleteSoundProfile: (profileId) =>
      invoke<void>('delete_sound_profile', { profileId }),
    setMasterVolume: (pct) => invoke<void>('set_master_volume', { pct }),
    setMasterMuted: (muted) => invoke<void>('set_master_muted', { muted }),
    setGuardCommsMic: (on) => invoke<void>('set_guard_comms_mic', { on }),
    setHideCableWhenOff: (on) => invoke<void>('set_hide_cable_when_off', { on }),
    testDevice: (deviceId) => invoke<void>('test_device', { deviceId }),
    setMetronome: (on) => invoke<void>('set_metronome', { on }),
    dismissNotice: (noticeId) => invoke<void>('dismiss_notice', { noticeId }),
    setWindowsDefault: (deviceId) =>
      invoke<void>('set_windows_default', { deviceId }),
    openConfigDir: () => invoke<void>('open_config_dir'),
    appInfo: () => invoke<AppInfo>('app_info'),
    onState: (cb) => subscribe<RouterState>('router-state', cb),
    openExternalUrl: (url) => openUrl(url),
    getUpdateState: () => invoke<UpdateView>('get_update_state'),
    checkForUpdates: () => invoke<UpdateView>('check_for_updates'),
    installUpdate: (resumeListenTogether) =>
      invoke<void>('install_update', { resumeListenTogether }),
    setAutoUpdateCheck: (on) => invoke<void>('set_auto_update_check', { on }),
    dismissUpdateNotice: () => invoke<void>('dismiss_update_notice'),
    onUpdateState: (cb) => subscribe<UpdateView>('update-state', cb),
    onUpdateInstallRequest: (cb) => subscribe<null>('update-install-request', () => cb()),
  };
}

export const api: RouterApi = isTauriRuntime()
  ? createTauriApi()
  : createMockApi();
