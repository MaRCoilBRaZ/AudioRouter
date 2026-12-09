import type {
  AvailableDevice,
  DeviceView,
  RouterState,
  UpdateStatus,
  UpdateView,
} from './types';

export type UpdateScenarioName =
  | 'idle'
  | 'uptodate'
  | 'checking'
  | 'downloading'
  | 'ready'
  | 'available'
  | 'installing'
  | 'error'
  | 'updated';

function buildUpdateScenario(name: UpdateScenarioName): UpdateView {
  const base: UpdateView = {
    status: 'idle',
    currentVersion: '0.1.0',
    version: null,
    notes: null,
    downloadedPct: null,
    error: null,
    errorDetail: null,
    lastCheckedUnixMs: null,
    autoCheck: true,
    canInstall: true,
    updatedTo: null,
  };
  const checked = Date.now() - 4 * 60 * 1000;
  const statusFor: Record<UpdateScenarioName, UpdateStatus> = {
    idle: 'idle',
    uptodate: 'upToDate',
    checking: 'checking',
    downloading: 'downloading',
    ready: 'ready',
    available: 'available',
    installing: 'installing',
    error: 'error',
    updated: 'upToDate',
  };
  const view: UpdateView = { ...base, status: statusFor[name] };
  if (name !== 'idle' && name !== 'checking') {
    view.lastCheckedUnixMs = checked;
  }
  if (['downloading', 'ready', 'available', 'installing'].includes(name)) {
    view.version = '0.1.1';
  }
  if (name === 'downloading') view.downloadedPct = 42;
  if (name === 'available') view.canInstall = false;
  if (name === 'error') {
    view.error =
      "Couldn't check for updates. Check your internet connection, then try again.";
    view.errorDetail =
      'error sending request for url (https://github.com/MaRCoilBRaZ/AudioRouter/releases/latest/download/latest.json)';
  }
  if (name === 'updated') {
    view.currentVersion = '0.1.1';
    view.updatedTo = '0.1.1';
  }
  return view;
}

export type ScenarioName =
  | 'on'
  | 'off'
  | 'empty'
  | 'cable-missing'
  | 'errors'
  | 'many';

export type MockViewParam = 'home' | 'profiles' | 'settings';

export function getMockInitialUiOptions(): {
  view: MockViewParam;
  dialogAdd: boolean;
  dialogUpdate: boolean;
} {
  if (typeof window === 'undefined') {
    return { view: 'home', dialogAdd: false, dialogUpdate: false };
  }
  const params = new URLSearchParams(window.location.search);
  const rawView = params.get('view');
  const view: MockViewParam =
    rawView === 'settings' || rawView === 'profiles' ? rawView : 'home';
  return {
    view,
    dialogAdd: params.get('dialog') === 'add',
    dialogUpdate: params.get('dialog') === 'update',
  };
}

const DEFAULT_AVAILABLE: AvailableDevice[] = [
  {
    id: 'avail-monitor',
    name: 'LG ULTRAGEAR (NVIDIA High Definition Audio)',
    kind: 'display',
  },
  {
    id: 'avail-dac',
    name: 'Focusrite Scarlett Solo USB',
    kind: 'usb',
  },
];

function baseDevices(playing: boolean): DeviceView[] {
  return [
    {
      id: 'dev-speakers',
      name: 'Speakers (Realtek(R) Audio)',
      kind: 'wired',
      connected: true,
      included: true,
      volumePct: 80,
      muted: false,
      offsetMs: 180,
      status: playing ? 'playing' : 'idle',
      error: null,
      sampleRate: 192000,
      testing: false,
      batteryPct: null,
    },
    {
      id: 'dev-bt',
      name: 'Headphones (WH-CH720N)',
      kind: 'bluetooth',
      connected: true,
      included: true,
      volumePct: 72,
      muted: false,
      offsetMs: 0,
      status: playing ? 'playing' : 'idle',
      error: null,
      sampleRate: 48000,
      testing: false,
      batteryPct: 72,
    },
    {
      id: 'dev-dualsense',
      name: 'Headset Earphone (DualSense Wireless Controller)',
      kind: 'usb',
      connected: false,
      included: true,
      volumePct: 60,
      muted: false,
      offsetMs: 0,
      status: 'disconnected',
      error: null,
      sampleRate: null,
      testing: false,
      batteryPct: null,
    },
  ];
}

function manyDevices(): DeviceView[] {
  return [
    {
      id: 'many-1',
      name: 'Speakers (Realtek(R) Audio)',
      kind: 'wired',
      connected: true,
      included: true,
      volumePct: 80,
      muted: false,
      offsetMs: 180,
      status: 'playing',
      error: null,
      sampleRate: 192000,
      testing: false,
      batteryPct: null,
    },
    {
      id: 'many-2',
      name: 'Headphones (Sony WH-CH720N Stereo Hands-Free AG Audio)',
      kind: 'bluetooth',
      connected: true,
      included: true,
      volumePct: 72,
      muted: false,
      offsetMs: 45,
      status: 'playing',
      error: null,
      sampleRate: 48000,
      testing: false,
      batteryPct: 14,
    },
    {
      id: 'many-3',
      name: 'Schiit Modi 3E USB DAC (WASAPI Shared Output)',
      kind: 'usb',
      connected: true,
      included: true,
      volumePct: 85,
      muted: false,
      offsetMs: 10,
      status: 'playing',
      error: null,
      sampleRate: 96000,
      testing: false,
      batteryPct: null,
    },
    {
      id: 'many-4',
      name: 'LG ULTRAGEAR+ 27GS95QE (NVIDIA High Definition Audio)',
      kind: 'display',
      connected: true,
      included: false,
      volumePct: 50,
      muted: true,
      offsetMs: 0,
      status: 'idle',
      error: null,
      sampleRate: 48000,
      testing: false,
      batteryPct: null,
    },
    {
      id: 'many-5',
      name: 'NVIDIA Broadcast Virtual Speakers (RTX Voice Output)',
      kind: 'virtual',
      connected: true,
      included: true,
      volumePct: 65,
      muted: false,
      offsetMs: 25,
      status: 'playing',
      error: null,
      sampleRate: 48000,
      testing: false,
      batteryPct: null,
    },
    {
      id: 'many-6',
      name: 'Headset Earphone (DualSense Wireless Controller)',
      kind: 'usb',
      connected: false,
      included: true,
      volumePct: 60,
      muted: false,
      offsetMs: 0,
      status: 'disconnected',
      error: null,
      sampleRate: null,
      testing: false,
      batteryPct: null,
    },
    {
      id: 'many-7',
      name: 'S/PDIF Digital Optical Output (Motherboard Rear Panel)',
      kind: 'other',
      connected: true,
      included: true,
      volumePct: 90,
      muted: false,
      offsetMs: 120,
      status: 'playing',
      error: null,
      sampleRate: 48000,
      testing: false,
      batteryPct: null,
    },
    {
      id: 'many-8',
      name: 'Living Room Soundbar (Bluetooth AptX Low Latency Receiver)',
      kind: 'bluetooth',
      connected: true,
      included: false,
      volumePct: 40,
      muted: false,
      offsetMs: 220,
      status: 'idle',
      error: null,
      sampleRate: 44100,
      testing: false,
      batteryPct: 45,
    },
  ];
}

function buildScenario(name: ScenarioName): RouterState {
  return { ...buildScenarioBase(name), guardCommsMic: true, hideCableWhenOff: true };
}

function buildScenarioBase(
  name: ScenarioName,
): Omit<RouterState, 'guardCommsMic' | 'hideCableWhenOff'> {
  const now = Date.now();
  switch (name) {
    case 'off':
      return {
        phase: 'off',
        cable: 'ready',
        streaming: 0,
        included: 3,
        master: { volumePct: 64, db: -6.5, muted: false, available: true },
        metronome: false,
        devices: baseDevices(false),
        available: structuredClone(DEFAULT_AVAILABLE),
        notices: [],
      };
    case 'empty':
      return {
        phase: 'off',
        cable: 'ready',
        streaming: 0,
        included: 0,
        master: { volumePct: 64, db: -6.5, muted: false, available: true },
        metronome: false,
        devices: [],
        available: [
          {
            id: 'dev-speakers',
            name: 'Speakers (Realtek(R) Audio)',
            kind: 'wired',
          },
          {
            id: 'dev-bt',
            name: 'Headphones (WH-CH720N)',
            kind: 'bluetooth',
          },
          ...structuredClone(DEFAULT_AVAILABLE),
        ],
        notices: [],
      };
    case 'cable-missing':
      return {
        phase: 'off',
        cable: 'missing',
        streaming: 0,
        included: 3,
        master: { volumePct: 0, db: null, muted: false, available: false },
        metronome: false,
        devices: baseDevices(false),
        available: structuredClone(DEFAULT_AVAILABLE),
        notices: [
          {
            id: 1,
            kind: 'cableMissing',
            message:
              'VB-CABLE is not installed. Install it from vb-audio.com/Cable, then turn Listen Together on again.',
            atUnixMs: now - 60_000,
            action: null,
          },
        ],
      };
    case 'errors': {
      const devices = baseDevices(true);
      devices[1] = {
        ...devices[1],
        status: 'error',
        error: 'Device was unplugged (AUDCLNT_E_DEVICE_INVALIDATED). Retrying in 5 s.',
      };
      return {
        phase: 'on',
        cable: 'ready',
        streaming: 1,
        included: 3,
        master: { volumePct: 64, db: -6.5, muted: false, available: true },
        metronome: false,
        devices,
        available: structuredClone(DEFAULT_AVAILABLE),
        notices: [
          {
            id: 1,
            kind: 'recovered',
            message:
              'Audio Router closed unexpectedly last time. Your previous output was restored.',
            atUnixMs: now - 180_000,
            action: null,
          },
          {
            id: 2,
            kind: 'defaultOnCable',
            message:
              'Windows is sending sound to CABLE Input, which plays nowhere while Listen Together is off.',
            atUnixMs: now - 30_000,
            deviceId: 'dev-speakers',
            action: {
              label: 'Use Speakers (Realtek(R) Audio)',
              deviceId: 'dev-speakers',
            },
          },
        ],
      };
    }
    case 'many': {
      const devices = manyDevices();
      return {
        phase: 'on',
        cable: 'ready',
        streaming: 5,
        included: 6,
        master: { volumePct: 78, db: -3.2, muted: false, available: true },
        metronome: false,
        devices,
        available: structuredClone(DEFAULT_AVAILABLE),
        notices: [],
      };
    }
    case 'on':
    default:
      return {
        phase: 'on',
        cable: 'ready',
        streaming: 2,
        included: 3,
        master: { volumePct: 64, db: -6.5, muted: false, available: true },
        metronome: false,
        devices: baseDevices(true),
        available: structuredClone(DEFAULT_AVAILABLE),
        notices: [
          {
            id: 1,
            kind: 'defaultRestored',
            message:
              'Windows switched the default output to WH-CH720N. Audio Router set it back to CABLE Input.',
            atUnixMs: now - 120_000,
            deviceId: 'dev-bt',
            action: null,
          },
        ],
      };
  }
}

export function createMockApi() {
  const params = new URLSearchParams(
    typeof window !== 'undefined' ? window.location.search : '',
  );
  const scenario = (params.get('scenario') ?? 'on') as ScenarioName;

  let state: RouterState = buildScenario(scenario);
  let nextNoticeId =
    state.notices.reduce((max, n) => Math.max(max, n.id), 0) + 1;

  let update: UpdateView = buildUpdateScenario(
    (params.get('update') ?? 'idle') as UpdateScenarioName,
  );
  const updateListeners = new Set<(v: UpdateView) => void>();
  function emitUpdate() {
    const snapshot = structuredClone(update);
    for (const cb of updateListeners) {
      cb(snapshot);
    }
  }

  const listeners = new Set<(s: RouterState) => void>();
  let phaseTimer: number | null = null;
  const testTimers = new Map<string, number>();

  function recomputeCounters() {
    state.included = state.devices.filter((d) => d.included).length;
    state.streaming =
      state.phase === 'on'
        ? state.devices.filter((d) => d.status === 'playing').length
        : 0;
  }

  function emit() {
    recomputeCounters();
    const snapshot = structuredClone(state);
    for (const cb of listeners) {
      cb(snapshot);
    }
  }

  function clearPhaseTimer() {
    if (phaseTimer !== null) {
      window.clearTimeout(phaseTimer);
      phaseTimer = null;
    }
  }

  return {
    isMock: true as const,

    async getState(): Promise<RouterState> {
      return structuredClone(state);
    },

    async setEnabled(on: boolean): Promise<void> {
      if (on && state.cable === 'missing') {
        throw new Error(
          'VB-CABLE is not installed. Install it from vb-audio.com/Cable, then turn Listen Together on again.',
        );
      }
      clearPhaseTimer();

      if (on) {
        if (state.phase === 'on') return;
        state.phase = 'starting';
        for (const d of state.devices) {
          if (d.connected && d.included) {
            d.status = 'starting';
            d.error = null;
          }
        }
        emit();

        await new Promise<void>((resolve) => {
          phaseTimer = window.setTimeout(() => {
            phaseTimer = null;
            state.phase = 'on';
            for (const d of state.devices) {
              if (!d.connected) {
                d.status = 'disconnected';
              } else if (d.included) {
                d.status = 'playing';
              } else {
                d.status = 'idle';
              }
            }
            emit();
            resolve();
          }, 400);
        });
      } else {
        if (state.phase === 'off') return;
        state.phase = 'stopping';
        state.metronome = false;
        emit();

        await new Promise<void>((resolve) => {
          phaseTimer = window.setTimeout(() => {
            phaseTimer = null;
            state.phase = 'off';
            for (const d of state.devices) {
              d.status = d.connected ? 'idle' : 'disconnected';
              d.error = null;
            }
            emit();
            resolve();
          }, 400);
        });
      }
    },

    async addDevice(deviceId: string): Promise<void> {
      const idx = state.available.findIndex((a) => a.id === deviceId);
      if (idx === -1) {
        throw new Error('Selected device is no longer available.');
      }
      if (state.devices.length >= 10) {
        throw new Error('Maximum of 10 outputs reached.');
      }
      const [picked] = state.available.splice(idx, 1);
      state.devices.push({
        id: picked.id,
        name: picked.name,
        kind: picked.kind,
        connected: true,
        included: true,
        volumePct: 80,
        muted: false,
        offsetMs: 0,
        status: state.phase === 'on' ? 'playing' : 'idle',
        error: null,
        sampleRate: 48000,
        testing: false,
        batteryPct: null,
      });
      emit();
    },

    async removeDevice(deviceId: string): Promise<void> {
      const idx = state.devices.findIndex((d) => d.id === deviceId);
      if (idx === -1) return;
      const [removed] = state.devices.splice(idx, 1);
      const t = testTimers.get(deviceId);
      if (t !== undefined) {
        window.clearTimeout(t);
        testTimers.delete(deviceId);
      }
      if (removed.connected) {
        state.available.push({
          id: removed.id,
          name: removed.name,
          kind: removed.kind,
        });
      }
      emit();
    },

    async setDeviceIncluded(deviceId: string, included: boolean): Promise<void> {
      const dev = state.devices.find((d) => d.id === deviceId);
      if (!dev) return;
      dev.included = included;
      if (!dev.connected) {
        dev.status = 'disconnected';
      } else if (state.phase === 'on') {
        dev.status = included ? 'playing' : 'idle';
      } else {
        dev.status = 'idle';
      }
      emit();
    },

    async setDeviceVolume(deviceId: string, pct: number): Promise<void> {
      const dev = state.devices.find((d) => d.id === deviceId);
      if (!dev) return;
      dev.volumePct = Math.max(0, Math.min(100, pct));
      emit();
    },

    async setDeviceMuted(deviceId: string, muted: boolean): Promise<void> {
      const dev = state.devices.find((d) => d.id === deviceId);
      if (!dev) return;
      dev.muted = muted;
      emit();
    },

    async setDeviceOffset(deviceId: string, offsetMs: number): Promise<void> {
      const dev = state.devices.find((d) => d.id === deviceId);
      if (!dev) return;
      dev.offsetMs = Math.max(0, Math.min(1000, offsetMs));
      emit();
    },

    async setMasterVolume(pct: number): Promise<void> {
      if (!state.master.available) return;
      const clamped = Math.max(0, Math.min(100, pct));
      state.master.volumePct = clamped;
      state.master.db = clamped === 0 ? -65.25 : Number((-36 + (clamped / 100) * 36).toFixed(1));
      emit();
    },

    async setGuardCommsMic(on: boolean): Promise<void> {
      state.guardCommsMic = on;
      emit();
    },

    async setHideCableWhenOff(on: boolean): Promise<void> {
      state.hideCableWhenOff = on;
      emit();
    },

    async setMasterMuted(muted: boolean): Promise<void> {
      if (!state.master.available) return;
      state.master.muted = muted;
      emit();
    },

    async testDevice(deviceId: string): Promise<void> {
      const dev = state.devices.find((d) => d.id === deviceId);
      if (!dev) throw new Error('Device not found.');
      if (!dev.connected) throw new Error('Device is disconnected.');
      if (dev.testing) return;

      dev.testing = true;
      emit();

      const timer = window.setTimeout(() => {
        testTimers.delete(deviceId);
        const target = state.devices.find((d) => d.id === deviceId);
        if (target) {
          target.testing = false;
          emit();
        }
      }, 2000);
      testTimers.set(deviceId, timer);
    },

    async setMetronome(on: boolean): Promise<void> {
      if (on && state.phase !== 'on') {
        throw new Error('Turn Listen Together on first.');
      }
      state.metronome = on;
      emit();
    },

    async dismissNotice(noticeId: number): Promise<void> {
      state.notices = state.notices.filter((n) => n.id !== noticeId);
      emit();
    },

    async setWindowsDefault(deviceId: string): Promise<void> {
      const dev = state.devices.find((d) => d.id === deviceId);
      state.notices = state.notices.filter((n) => n.kind !== 'defaultOnCable');
      state.notices.push({
        id: nextNoticeId++,
        kind: 'info',
        message: `Windows default output switched to ${dev ? dev.name : deviceId}.`,
        atUnixMs: Date.now(),
        action: null,
      });
      emit();
    },

    async openConfigDir(): Promise<void> {
      // No-op in browser preview mode.
    },

    async appInfo() {
      return {
        version: '0.1.0',
        configDir: 'C:\\Users\\demo\\AppData\\Roaming\\AudioRouter',
      };
    },

    onState(cb: (s: RouterState) => void): () => void {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    },

    async openExternalUrl(url: string): Promise<void> {
      window.open(url, '_blank', 'noopener,noreferrer');
    },

    async getUpdateState(): Promise<UpdateView> {
      return structuredClone(update);
    },

    async checkForUpdates(): Promise<UpdateView> {
      update = { ...update, status: 'checking', error: null };
      emitUpdate();
      await new Promise((resolve) => window.setTimeout(resolve, 700));
      update = {
        ...update,
        status: 'upToDate',
        version: null,
        lastCheckedUnixMs: Date.now(),
      };
      emitUpdate();
      return structuredClone(update);
    },

    async installUpdate(_resumeListenTogether: boolean): Promise<void> {
      if (update.status !== 'ready') {
        throw new Error('No update is ready to install.');
      }
      update = { ...update, status: 'installing' };
      emitUpdate();
    },

    async setAutoUpdateCheck(on: boolean): Promise<void> {
      update = { ...update, autoCheck: on };
      emitUpdate();
    },

    async dismissUpdateNotice(): Promise<void> {
      update = { ...update, updatedTo: null };
      emitUpdate();
    },

    onUpdateState(cb: (v: UpdateView) => void): () => void {
      updateListeners.add(cb);
      return () => {
        updateListeners.delete(cb);
      };
    },

    onUpdateInstallRequest(_cb: () => void): () => void {
      return () => {};
    },
  };
}
