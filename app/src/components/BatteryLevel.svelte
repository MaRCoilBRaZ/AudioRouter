<script lang="ts">
  interface Props {
    /** Battery level 0..100. */
    pct: number;
  }

  let { pct }: Props = $props();

  const LOW = 20;
  const level = $derived(Math.max(0, Math.min(100, Math.round(pct))));
  const low = $derived(level <= LOW);
  // Inner well is 12 units wide; keep a visible sliver above 0%.
  const fillW = $derived(level === 0 ? 0 : Math.max(1, (level / 100) * 12));
</script>

<span
  class="battery"
  class:low
  title={low ? `Battery low: ${level}%` : `Battery ${level}%`}
>
  <svg viewBox="0 0 18 10" width="18" height="10" aria-hidden="true">
    <rect x="0.75" y="0.75" width="14.5" height="8.5" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.5" />
    <rect x="15.75" y="3" width="1.75" height="4" rx="0.5" fill="currentColor" />
    {#if fillW > 0}
      <rect x="2" y="2" width={fillW} height="6" rx="0.5" fill="currentColor" />
    {/if}
  </svg>
  <span class="pct">{level}%</span>
  <span class="visually-hidden">battery{low ? ', low' : ''}</span>
</span>

<style>
  .battery {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    flex-shrink: 0;
    white-space: nowrap;
    color: var(--muted);
  }

  .battery svg {
    display: block;
    flex-shrink: 0;
  }

  .pct {
    font-variant-numeric: tabular-nums;
  }

  .battery.low {
    color: var(--silver);
    font-weight: 600;
  }
</style>
