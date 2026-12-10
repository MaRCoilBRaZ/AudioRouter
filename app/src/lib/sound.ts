import { clamp } from './format';
import type { SoundSettings } from './types';

export const EQ_FREQS_HZ = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000] as const;
export const EQ_LABELS = ['32', '64', '125', '250', '500', '1K', '2K', '4K', '8K', '16K'] as const;
export const BAND_LIMIT_DB = 12;
export const PREAMP_LIMIT_DB = 12;
export const EQ_Q = 1.41;
export const NYQUIST_FRACTION = 0.45;
export const PRESET_FLAT_ID = 'preset:flat';

const EPS = 1e-6;

/** Creates a deep-cloned flat SoundSettings object. */
export function flatSoundSettings(): SoundSettings {
  return {
    bandsDb: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    preampDb: 0,
    preampAuto: true,
    balance: 0,
  };
}

/** Clones a SoundSettings object safely (ensuring 10 bands). */
export function cloneSoundSettings(s: SoundSettings): SoundSettings {
  return {
    bandsDb: Array.from({ length: EQ_FREQS_HZ.length }, (_, i) => s.bandsDb[i] ?? 0),
    preampDb: s.preampDb,
    preampAuto: s.preampAuto,
    balance: s.balance,
  };
}

/**
 * Effective preamp gain in dB.
 * When Auto is enabled, attenuates by the largest positive band boost (never > 0).
 */
export function effectivePreampDb(s: SoundSettings): number {
  if (s.preampAuto) {
    let maxBoost = 0;
    for (const db of s.bandsDb) {
      if (db > maxBoost) maxBoost = db;
    }
    return maxBoost > 0 ? -maxBoost : 0;
  }
  return s.preampDb;
}

/** Compares two SoundSettings; ignores preampDb while preampAuto is enabled. */
export function sameSound(a: SoundSettings, b: SoundSettings): boolean {
  if (a.preampAuto !== b.preampAuto) return false;
  if (!a.preampAuto && Math.abs(a.preampDb - b.preampDb) > EPS) return false;
  if (Math.abs(a.balance - b.balance) > EPS) return false;
  for (let i = 0; i < EQ_FREQS_HZ.length; i++) {
    if (Math.abs((a.bandsDb[i] ?? 0) - (b.bandsDb[i] ?? 0)) > EPS) {
      return false;
    }
  }
  return true;
}

/** True when all bands are 0 dB, effective preamp is 0 dB, and balance is centred. */
export function isNeutral(s: SoundSettings): boolean {
  if (Math.abs(s.balance) > EPS) return false;
  if (Math.abs(effectivePreampDb(s)) > EPS) return false;
  return s.bandsDb.every((db) => Math.abs(db) <= EPS);
}

/** Returns false only when sampleRate is known and the band exceeds the Nyquist guard. */
export function bandAvailable(freqHz: number, sampleRate: number | null): boolean {
  if (sampleRate === null || !Number.isFinite(sampleRate) || sampleRate <= 0) {
    return true;
  }
  return freqHz < sampleRate * NYQUIST_FRACTION;
}

/** Magnitude response in dB of the 10-band RBJ peaking EQ chain plus effective preamp. */
export function responseDb(s: SoundSettings, freqHz: number, fs: number): number {
  const safeFs = Number.isFinite(fs) && fs > 0 ? fs : 48000;
  const w = (2 * Math.PI * freqHz) / safeFs;
  const cosW = Math.cos(w);
  const sinW = Math.sin(w);
  const cos2W = 2 * cosW * cosW - 1;
  const sin2W = 2 * sinW * cosW;

  let totalDb = effectivePreampDb(s);

  for (let i = 0; i < EQ_FREQS_HZ.length; i++) {
    const f0 = EQ_FREQS_HZ[i];
    const g = s.bandsDb[i] ?? 0;
    if (Math.abs(g) <= EPS || !bandAvailable(f0, safeFs)) continue;

    const a = Math.pow(10, g / 40);
    const w0 = (2 * Math.PI * f0) / safeFs;
    const cosW0 = Math.cos(w0);
    const sinW0 = Math.sin(w0);
    const alpha = sinW0 / (2 * EQ_Q);

    const b0 = 1 + alpha * a;
    const b1 = -2 * cosW0;
    const b2 = 1 - alpha * a;
    const a0 = 1 + alpha / a;
    const a1 = -2 * cosW0;
    const a2 = 1 - alpha / a;

    const numRe = b0 + b1 * cosW + b2 * cos2W;
    const numIm = -b1 * sinW - b2 * sin2W;
    const denRe = a0 + a1 * cosW + a2 * cos2W;
    const denIm = -a1 * sinW - a2 * sin2W;

    const numSq = numRe * numRe + numIm * numIm;
    const denSq = denRe * denRe + denIm * denIm;
    if (denSq > 0 && numSq > 0) {
      totalDb += 10 * Math.log10(numSq / denSq);
    }
  }

  return totalDb;
}

/** Generates an SVG path string across the 10 octave bands from 32/sqrt(2) to 16000*sqrt(2) Hz. */
export function curvePath(
  s: SoundSettings,
  width: number,
  height: number,
  fs: number,
  rangeDb = 18,
): string {
  if (width <= 0 || height <= 0 || rangeDb <= 0) return '';
  const points = 120;
  const fMin = EQ_FREQS_HZ[0] / Math.SQRT2;
  const fMax = EQ_FREQS_HZ[EQ_FREQS_HZ.length - 1] * Math.SQRT2;
  const ratio = fMax / fMin;

  let path = '';
  for (let i = 0; i < points; i++) {
    const t = i / (points - 1);
    const freq = fMin * Math.pow(ratio, t);
    const db = clamp(responseDb(s, freq, fs), -rangeDb, rangeDb);
    const x = t * width;
    const y = ((rangeDb - db) / (2 * rangeDb)) * height;
    path += `${i === 0 ? 'M' : 'L'}${x.toFixed(1)},${y.toFixed(1)}`;
  }
  return path;
}

/** Formats a dB value with 1 decimal place, '+' for positive, typographic minus U+2212 for negative, '0.0' for zero. */
export function formatDb(v: number): string {
  const rounded = Math.round(v * 10) / 10;
  if (Math.abs(rounded) < 0.05) return '0.0';
  const abs = Math.abs(rounded).toFixed(1);
  return rounded > 0 ? `+${abs}` : `\u2212${abs}`;
}

/** Formats balance (-1..1) as 'C' or 'L 30' / 'R 30'. */
export function formatBalance(b: number): string {
  const pct = Math.round(clamp(b, -1, 1) * 100);
  if (pct === 0) return 'C';
  return pct < 0 ? `L ${Math.abs(pct)}` : `R ${pct}`;
}

/** Parses user balance text ('c', '0', 'l30', 'L 30', '-30', 'r30', 'R 30', '30', '+30') into -1..1 or null. */
export function parseBalance(text: string): number | null {
  const s = text.trim().toLowerCase().replace(/\u2212/g, '-');
  if (!s) return null;
  if (s === 'c') return 0;

  const lrMatch = /^([lr])\s*(\d+(?:[.,]\d+)?)\s*%?$/.exec(s);
  if (lrMatch) {
    const num = Number(lrMatch[2].replace(',', '.'));
    if (!Number.isFinite(num)) return null;
    const pct = Math.min(100, Math.round(num));
    if (pct === 0) return 0;
    return lrMatch[1] === 'l' ? -pct / 100 : pct / 100;
  }

  const numMatch = /^([+-]?)\s*(\d+(?:[.,]\d+)?)\s*%?$/.exec(s);
  if (numMatch) {
    const num = Number(numMatch[2].replace(',', '.'));
    if (!Number.isFinite(num)) return null;
    const signed = numMatch[1] === '-' ? -num : num;
    const pct = clamp(Math.round(signed), -100, 100);
    return pct === 0 ? 0 : pct / 100;
  }

  return null;
}
