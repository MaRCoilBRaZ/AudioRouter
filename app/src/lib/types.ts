export type Phase = 'off' | 'starting' | 'on' | 'stopping';

export type CableStatus = 'ready' | 'missing';

export interface MasterView {
  volumePct: number;
  db: number | null;
  muted: boolean;
  available: boolean;
}

export type DeviceKind =
  | 'wired'
  | 'bluetooth'
  | 'usb'
  | 'display'
  | 'virtual'
  | 'other';

export type DeviceStatus =
  | 'idle'
  | 'starting'
  | 'playing'
  | 'disconnected'
  | 'error';

export interface DeviceView {
  id: string;
  name: string;
  kind: DeviceKind;
  connected: boolean;
  included: boolean;
  volumePct: number;
  muted: boolean;
  offsetMs: number;
  status: DeviceStatus;
  error: string | null;
  sampleRate: number | null;
  testing: boolean;
  /** Battery level Windows reports for the physical device (Bluetooth), if any. */
  batteryPct: number | null;
}

export interface AvailableDevice {
  id: string;
  name: string;
  kind: DeviceKind;
}

export type NoticeKind =
  | 'defaultRestored'
  | 'recovered'
  | 'cableMissing'
  | 'defaultOnCable'
  | 'error'
  | 'info';

export interface NoticeAction {
  label: string;
  deviceId: string;
}

export interface Notice {
  id: number;
  kind: NoticeKind;
  message: string;
  atUnixMs: number;
  deviceId?: string | null;
  action: NoticeAction | null;
}

export interface RouterState {
  phase: Phase;
  cable: CableStatus;
  streaming: number;
  included: number;
  master: MasterView;
  metronome: boolean;
  devices: DeviceView[];
  available: AvailableDevice[];
  notices: Notice[];
  guardCommsMic: boolean;
  hideCableWhenOff: boolean;
}

export interface AppInfo {
  version: string;
  configDir: string;
}
