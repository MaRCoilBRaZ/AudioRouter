<script lang="ts">
  import { clamp, formatSampleRate } from '../lib/format';
  import { BAND_LIMIT_DB, formatDb } from '../lib/sound';

  interface Props {
    freqHz: number;
    label: string;
    value: number;
    available: boolean;
    sampleRate: number | null;
    onPreview: (db: number) => void;
    onCommit: (db: number) => void;
    onPointerStateChange: (active: boolean) => void;
    onEditingChange: (editing: boolean) => void;
  }

  let {
    freqHz,
    label,
    value,
    available,
    sampleRate,
    onPreview,
    onCommit,
    onPointerStateChange,
    onEditingChange,
  }: Props = $props();

  let editing = $state(false);
  let inputText = $state('0.0');

  $effect(() => {
    if (!editing) {
      inputText = formatDb(value);
    }
  });

  const unavailableTitle = $derived.by(() => {
    if (available) return undefined;
    const rate = formatSampleRate(sampleRate) ?? `${Math.round((sampleRate ?? 0) / 1000)} kHz`;
    return `Not heard at this device's sample rate (${rate})`;
  });

  function roundHalf(v: number): number {
    return Math.round(clamp(v, -BAND_LIMIT_DB, BAND_LIMIT_DB) * 2) / 2;
  }

  function roundTenth(v: number): number {
    return Math.round(clamp(v, -BAND_LIMIT_DB, BAND_LIMIT_DB) * 10) / 10;
  }

  function wheel(node: HTMLElement) {
    const onWheel = (e: WheelEvent) => {
      const delta = e.deltaY !== 0 ? e.deltaY : e.deltaX;
      if (delta === 0) return;
      e.preventDefault();
      const step = e.shiftKey ? 2 : 0.5;
      const next = roundTenth(value + (delta < 0 ? step : -step));
      inputText = formatDb(next);
      onPreview(next);
    };
    node.addEventListener('wheel', onWheel, { passive: false });
    return { destroy: () => node.removeEventListener('wheel', onWheel) };
  }

  function commitText() {
    editing = false;
    onEditingChange(false);
    const cleaned = inputText.trim().replace(/\u2212/g, '-').replace(/db$/i, '').trim();
    const parsed = Number(cleaned.replace(',', '.'));
    if (cleaned === '' || !Number.isFinite(parsed)) {
      inputText = formatDb(value);
      return;
    }
    const next = roundTenth(parsed);
    inputText = formatDb(next);
    onCommit(next);
  }

  function handleKeydown(e: KeyboardEvent) {
    const el = e.currentTarget as HTMLInputElement;
    if (e.key === 'Enter') {
      e.preventDefault();
      commitText();
      el.blur();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      editing = false;
      onEditingChange(false);
      inputText = formatDb(value);
      el.blur();
    } else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      e.preventDefault();
      const step = e.shiftKey ? 2 : 0.5;
      const next = roundTenth(value + (e.key === 'ArrowUp' ? step : -step));
      inputText = formatDb(next);
      onCommit(next);
      queueMicrotask(() => el.select());
    }
  }
</script>

<div class="fader-col" class:unavailable={!available} title={unavailableTitle}>
  <div class="track-wrap" use:wheel>
    <span class="zero-tick" aria-hidden="true"></span>
    <input
      type="range"
      class="v-slider"
      min={-BAND_LIMIT_DB}
      max={BAND_LIMIT_DB}
      step="0.5"
      value={value}
      aria-label="{freqHz} Hz band"
      aria-valuetext="{formatDb(value)} dB"
      onpointerdown={() => onPointerStateChange(true)}
      oninput={(e) => {
        onPreview(roundHalf(Number((e.currentTarget as HTMLInputElement).value)));
      }}
      onchange={(e) => {
        onPointerStateChange(false);
        onCommit(roundHalf(Number((e.currentTarget as HTMLInputElement).value)));
      }}
      ondblclick={() => onCommit(0)}
    />
  </div>

  <span class="silk freq-label">{label}</span>

  <input
    type="text"
    inputmode="decimal"
    class="band-input"
    aria-label="{freqHz} Hz band gain in dB"
    value={inputText}
    use:wheel
    onfocus={(e) => {
      editing = true;
      onEditingChange(true);
      inputText = formatDb(value);
      (e.currentTarget as HTMLInputElement).select();
    }}
    oninput={(e) => {
      inputText = (e.currentTarget as HTMLInputElement).value;
    }}
    onblur={() => {
      if (editing) commitText();
    }}
    onkeydown={handleKeydown}
  />
</div>

<style>
  .fader-col {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .fader-col.unavailable {
    opacity: 0.45;
  }

  .track-wrap {
    position: relative;
    width: 28px;
    height: 120px;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  .zero-tick {
    position: absolute;
    top: 50%;
    left: calc(50% + 4px);
    width: 10px;
    height: 1px;
    background: var(--rule);
    pointer-events: none;
    transform: translateY(-0.5px);
  }

  input[type='range'].v-slider {
    writing-mode: vertical-lr;
    direction: rtl;
    width: 4px;
    height: 120px;
    margin: 0;
    padding: 0;
  }

  .freq-label {
    font-size: 11px;
    line-height: 1.2;
    user-select: none;
  }

  .band-input {
    width: 40px;
    height: 24px;
    padding: 0 4px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    color: var(--ink);
    font-size: 12px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    text-align: right;
    outline: none;
  }

  .band-input:focus {
    border-color: var(--silver);
  }
</style>
