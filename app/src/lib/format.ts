import type { DeviceKind } from './types';

export const EXTERNAL_URLS = {
  vbCable: 'https://vb-audio.com/Cable/',
  github: 'https://github.com/MaRCoilBRaZ/AudioRouter',
  releases: 'https://github.com/MaRCoilBRaZ/AudioRouter/releases/latest',
} as const;

const JACK_COLORS = ['var(--jack-1)', 'var(--jack-2)', 'var(--jack-3)'] as const;

export function jackLetter(index: number): string {
  if (index >= 0 && index < 26) {
    return String.fromCharCode(65 + index);
  }
  return String(index + 1);
}

export function jackColor(index: number): string {
  return JACK_COLORS[index % JACK_COLORS.length];
}

export function deviceKindLabel(kind: DeviceKind): string {
  switch (kind) {
    case 'wired':
      return 'Wired';
    case 'bluetooth':
      return 'Bluetooth';
    case 'usb':
      return 'USB';
    case 'display':
      return 'Display';
    case 'virtual':
      return 'Virtual';
    case 'other':
    default:
      return 'Other';
  }
}

export function formatSampleRate(hz: number | null): string | null {
  if (hz === null || !Number.isFinite(hz) || hz <= 0) return null;
  const khz = hz / 1000;
  return Number.isInteger(khz) ? `${khz} kHz` : `${khz.toFixed(1)} kHz`;
}

export function formatDeviceMeta(kind: DeviceKind, sampleRate: number | null): string {
  const kindStr = deviceKindLabel(kind);
  const rateStr = formatSampleRate(sampleRate);
  return rateStr ? `${kindStr} · ${rateStr}` : kindStr;
}

export function formatNoticeTime(atUnixMs: number): string {
  const d = new Date(atUnixMs);
  if (Number.isNaN(d.getTime())) return '';
  return d.toLocaleTimeString([], {
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  });
}

export function formatError(err: unknown): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === 'string' && err.trim().length > 0) return err;
  return 'An unexpected error occurred.';
}

export function clamp(val: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, val));
}

export interface ThrottledSender<T> {
  push(value: T): void;
  flush(value: T): void;
  cancel(): void;
}

export function createThrottledSender<T>(
  send: (value: T) => void,
  intervalMs = 50,
): ThrottledSender<T> {
  let lastSentAt = 0;
  let timer: number | null = null;
  let latest: T | undefined;
  let hasPending = false;

  function clear() {
    if (timer !== null) {
      window.clearTimeout(timer);
      timer = null;
    }
  }

  return {
    push(value: T) {
      const now = performance.now();
      const elapsed = now - lastSentAt;
      if (elapsed >= intervalMs) {
        clear();
        hasPending = false;
        lastSentAt = now;
        send(value);
      } else {
        latest = value;
        hasPending = true;
        if (timer === null) {
          timer = window.setTimeout(() => {
            timer = null;
            if (hasPending && latest !== undefined) {
              hasPending = false;
              lastSentAt = performance.now();
              send(latest);
            }
          }, intervalMs - elapsed);
        }
      }
    },
    flush(value: T) {
      clear();
      hasPending = false;
      lastSentAt = performance.now();
      send(value);
    },
    cancel() {
      clear();
      hasPending = false;
    },
  };
}
