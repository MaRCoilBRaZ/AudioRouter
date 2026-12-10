<script lang="ts">
  import { curvePath } from '../lib/sound';
  import type { SoundSettings } from '../lib/types';

  interface Props {
    settings: SoundSettings;
    sampleRate: number | null;
  }

  let { settings, sampleRate }: Props = $props();

  const HEIGHT = 88;
  const RANGE_DB = 18;

  let containerEl: HTMLDivElement | undefined = $state();
  let width = $state(600);

  $effect(() => {
    const el = containerEl;
    if (!el) return;
    const updateWidth = () => {
      const w = el.clientWidth;
      if (w > 0) width = w;
    };
    updateWidth();
    const ro = new ResizeObserver(updateWidth);
    ro.observe(el);
    return () => ro.disconnect();
  });

  const fs = $derived(sampleRate ?? 48000);
  const pathD = $derived(curvePath(settings, width, HEIGHT, fs, RANGE_DB));

  const yPlus12 = (HEIGHT * (RANGE_DB - 12)) / (2 * RANGE_DB);
  const yPlus6 = (HEIGHT * (RANGE_DB - 6)) / (2 * RANGE_DB);
  const yZero = HEIGHT / 2;
  const yMinus6 = (HEIGHT * (RANGE_DB + 6)) / (2 * RANGE_DB);
  const yMinus12 = (HEIGHT * (RANGE_DB + 12)) / (2 * RANGE_DB);
</script>

<div class="curve-well" bind:this={containerEl} aria-hidden="true">
  <svg viewBox="0 0 {width} {HEIGHT}" width="100%" height={HEIGHT} preserveAspectRatio="none">
    <line
      x1="0"
      y1={yPlus12}
      x2={width}
      y2={yPlus12}
      stroke="var(--rule)"
      stroke-width="1"
      stroke-dasharray="2 4"
    />
    <line
      x1="0"
      y1={yPlus6}
      x2={width}
      y2={yPlus6}
      stroke="var(--rule)"
      stroke-width="1"
      stroke-dasharray="2 4"
    />
    <line x1="0" y1={yZero} x2={width} y2={yZero} stroke="var(--rule)" stroke-width="1" />
    <line
      x1="0"
      y1={yMinus6}
      x2={width}
      y2={yMinus6}
      stroke="var(--rule)"
      stroke-width="1"
      stroke-dasharray="2 4"
    />
    <line
      x1="0"
      y1={yMinus12}
      x2={width}
      y2={yMinus12}
      stroke="var(--rule)"
      stroke-width="1"
      stroke-dasharray="2 4"
    />
    <path
      d={pathD}
      fill="none"
      stroke="var(--silver)"
      stroke-width="1.5"
      stroke-linecap="round"
      stroke-linejoin="round"
    />
  </svg>
</div>

<style>
  .curve-well {
    width: 100%;
    height: 88px;
    background: var(--sidebar);
    border: 1px solid var(--rule);
    border-radius: 6px;
    overflow: hidden;
  }

  .curve-well svg {
    display: block;
    width: 100%;
    height: 100%;
  }
</style>
