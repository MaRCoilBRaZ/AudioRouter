import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { openUrl } from '@tauri-apps/plugin-opener';
import { createMockApi } from './mock';
import type { AppInfo, RouterState } from './types';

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
}

function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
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
    onState(cb) {
      let active = true;
      let unlistenFn: (() => void) | null = null;
      void listen<RouterState>('router-state', (event) => {
        if (active) {
          cb(event.payload);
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
    },
    openExternalUrl: (url) => openUrl(url),
  };
}

export const api: RouterApi = isTauriRuntime()
  ? createTauriApi()
  : createMockApi();
