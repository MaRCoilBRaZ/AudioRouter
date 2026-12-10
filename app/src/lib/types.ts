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

export interface SoundSettings {
  bandsDb: number[];
  preampDb: number;
  preampAuto: boolean;
  balance: number;
}

export interface DeviceSoundView {
  profileId: string | null;
  settings: SoundSettings;
  modified: boolean;
}

export interface ProfileView {
  id: string;
  name: string;
  builtin: boolean;
  settings: SoundSettings;
  deviceIds: string[];
}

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
  sound: DeviceSoundView;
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
  profiles: ProfileView[];
}

export interface AppInfo {
  version: string;
  configDir: string;
}

export type UpdateStatus =
  | 'idle'
  | 'checking'
  | 'upToDate'
  | 'downloading'
  | 'ready'
  | 'available'
  | 'installing'
  | 'error';

export interface UpdateView {
  status: UpdateStatus;
  currentVersion: string;
  /** The newer version, when one was found. */
  version: string | null;
  notes: string | null;
  downloadedPct: number | null;
  /** What went wrong, in plain words. */
  error: string | null;
  /** The technical reason, for reporting a problem. */
  errorDetail: string | null;
  lastCheckedUnixMs: number | null;
  autoCheck: boolean;
  /** False for a portable copy, which can only link to the release page. */
  canInstall: boolean;
  /** Set after an update restart: the version that was just installed. */
  updatedTo: string | null;
}
