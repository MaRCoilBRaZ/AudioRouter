<script lang="ts">
  import { untrack } from 'svelte';
  import { clamp, createThrottledSender } from '../lib/format';
  import Icon from './Icon.svelte';

  interface Props {
    /** Current volume from the router, 0..100. */
    value: number;
    /** Accessible name of what is being adjusted, e.g. "Master" or a device name. */
    name: string;
    disabled?: boolean;
    /** Dims the figures (disconnected device). */
    dim?: boolean;
    /** id for the slider, so an external <label for> can point at it. */
    sliderId?: string;
    onChange: (pct: number) => void;
  }

  let { value, name, disabled = false, dim = false, sliderId, onChange }: Props = $props();

  const STEP = 1;
  const BIG_STEP = 5;

  let local = $state(0);
  let dragging = $state(false);
  let editing = $state(false);
  let text = $state('0');
  // Holds the last value we sent so a stale router echo does not jump the
  // slider back while the user is still clicking or scrolling.
  let pendingUntil = 0;

  const sender = createThrottledSender<number>((v) => onChange(v), 50);

  $effect(() => {
    const incoming = Math.round(value);
    untrack(() => {
      if (dragging || performance.now() < pendingUntil) return;
      local = incoming;
      if (!editing) text = String(incoming);
    });
  });

  $effect(() => () => sender.cancel());

  function set(next: number, immediate: boolean) {
    const v = clamp(Math.round(next), 0, 100);
    local = v;
    if (!editing) text = String(v);
    pendingUntil = performance.now() + 400;
    if (immediate) sender.flush(v);
    else sender.push(v);
  }

  function step(dir: 1 | -1, big: boolean, immediate = true) {
    if (disabled) return;
    set(local + dir * (big ? BIG_STEP : STEP), immediate);
  }

  function handleInput(e: Event) {
    dragging = true;
    set(Number((e.currentTarget as HTMLInputElement).value), false);
  }

  function handleCommit(e: Event) {
    set(Number((e.currentTarget as HTMLInputElement).value), true);
    dragging = false;
  }

  // Wheel needs a non-passive listener so it can stop the device list from scrolling.
  function wheel(node: HTMLElement) {
    const onWheel = (e: WheelEvent) => {
      if (disabled) return;
      // Shift+wheel arrives as horizontal scroll in Chromium.
      const delta = e.deltaY !== 0 ? e.deltaY : e.deltaX;
      if (delta === 0) return;
      e.preventDefault();
      step(delta < 0 ? 1 : -1, e.shiftKey, false);
    };
    node.addEventListener('wheel', onWheel, { passive: false });
    return { destroy: () => node.removeEventListener('wheel', onWheel) };
  }

  function commitText() {
    editing = false;
    const trimmed = text.trim().replace(/%$/, '').trim();
    const parsed = Number(trimmed.replace(',', '.'));
    if (trimmed === '' || !Number.isFinite(parsed)) {
      text = String(local);
      return;
    }
    const v = clamp(Math.round(parsed), 0, 100);
    text = String(v);
    if (v !== local) set(v, true);
  }

  function handleKeydown(e: KeyboardEvent) {
    const el = e.currentTarget as HTMLInputElement;
    if (e.key === 'Enter') {
      e.preventDefault();
      commitText();
      el.blur();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      editing = false;
      text = String(local);
      el.blur();
    } else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      e.preventDefault();
      editing = false;
      step(e.key === 'ArrowUp' ? 1 : -1, e.shiftKey);
      text = String(local);
      el.select();
    }
  }
</script>

<div class="vol" class:dim>
  <input
    id={sliderId}
    type="range"
    min="0"
    max="100"
    step="1"
    value={local}
    {disabled}
    aria-label="{name} volume"
    title="Scroll to adjust 1% (Shift: 5%)"
    use:wheel
    oninput={handleInput}
    onchange={handleCommit}
  />
  <div class="stepper" use:wheel>
    <button
      type="button"
      class="step-btn"
      {disabled}
      aria-label="Decrease {name} volume (1%, Shift for 5%)"
      title="Decrease 1% (Shift: 5%)"
      onclick={(e) => step(-1, e.shiftKey)}
    >
      <Icon name="minus" size={13} />
    </button>
    <div class="num-wrap">
      <input
        type="text"
        inputmode="numeric"
        class="num"
        {disabled}
        aria-label="{name} volume in percent"
        value={disabled ? '' : text}
        placeholder={disabled ? '—' : undefined}
        onfocus={(e) => {
          editing = true;
          (e.currentTarget as HTMLInputElement).select();
        }}
        oninput={(e) => {
          text = (e.currentTarget as HTMLInputElement).value;
        }}
        onblur={commitText}
        onkeydown={handleKeydown}
      />
      {#if !disabled}<span class="unit" aria-hidden="true">%</span>{/if}
    </div>
    <button
      type="button"
      class="step-btn"
      {disabled}
      aria-label="Increase {name} volume (1%, Shift for 5%)"
      title="Increase 1% (Shift: 5%)"
      onclick={(e) => step(1, e.shiftKey)}
    >
      <Icon name="plus" size={13} />
    </button>
  </div>
</div>

<style>
  .vol {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }

  .vol input[type='range'] {
    flex: 1;
    min-width: 48px;
  }

  .stepper {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }

  .step-btn {
    width: 24px;
    height: 28px;
    flex: 0 0 24px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    color: var(--silver);
    cursor: pointer;
    padding: 0;
    transition: background-color var(--snap), color var(--snap);
  }

  .step-btn:hover:not(:disabled) {
    background: var(--panel-2);
    color: var(--ink);
  }

  .step-btn:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }

  .num-wrap {
    width: 54px;
    height: 28px;
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 0 6px;
    background: var(--sidebar);
    border: 1px solid var(--rule);
    border-radius: 6px;
  }

  .num-wrap:focus-within {
    border-color: var(--silver);
  }

  .num {
    width: 100%;
    min-width: 3ch;
    border: 0;
    background: transparent;
    color: var(--ink);
    font-size: 13px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    text-align: right;
    padding: 0;
    outline: none;
  }

  .num:disabled {
    cursor: not-allowed;
  }

  .num::placeholder {
    color: var(--muted);
  }

  .unit {
    font-size: 12px;
    color: var(--muted);
    flex-shrink: 0;
  }

  .vol.dim .num {
    color: var(--muted);
  }

  @media (max-width: 999px) {
    .step-btn {
      width: 22px;
      flex-basis: 22px;
    }

    .vol {
      gap: 6px;
    }

    .num-wrap {
      width: 46px;
      padding: 0 4px;
    }
  }
</style>
