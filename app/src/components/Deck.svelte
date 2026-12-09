<script lang="ts">
  import { EXTERNAL_URLS } from '../lib/format';
  import type { CableStatus, DeviceView, MasterView, Phase } from '../lib/types';
  import SpeakerIcon from './SpeakerIcon.svelte';
  import VolumeControl from './VolumeControl.svelte';

  interface Props {
    phase: Phase;
    cable: CableStatus;
    streaming: number;
    included: number;
    devices: DeviceView[];
    master: MasterView;
    onToggleEnabled: (nextOn: boolean) => void;
    onMasterVolume: (pct: number) => void;
    onMasterMuted: (muted: boolean) => void;
    onOpenUrl: (url: string) => void;
  }

  let {
    phase,
    cable,
    streaming,
    included,
    devices,
    master,
    onToggleEnabled,
    onMasterVolume,
    onMasterMuted,
    onOpenUrl,
  }: Props = $props();

  const isTransitioning = $derived(phase === 'starting' || phase === 'stopping');
  const isPressed = $derived(phase === 'on' || phase === 'starting');
  const listenDisabled = $derived(isTransitioning || cable === 'missing');
  const readyCount = $derived(
    devices.filter((d) => d.included && d.connected).length,
  );

  const lampLabel = $derived.by(() => {
    switch (phase) {
      case 'on':
        return 'ON';
      case 'starting':
        return 'STARTING';
      case 'stopping':
        return 'STOPPING';
      case 'off':
      default:
        return 'OFF';
    }
  });
</script>

<section class="deck" aria-label="Listen Together control deck">
  <button
    type="button"
    class="listen-btn"
    class:is-on={phase === 'on'}
    class:is-busy={isTransitioning}
    aria-pressed={isPressed}
    disabled={listenDisabled}
    onclick={() => onToggleEnabled(!isPressed)}
  >
    <span class="listen-top">
      <span
        class="lamp"
        class:on={phase === 'on'}
        class:busy={isTransitioning}
        aria-hidden="true"
      ></span>
      <span class="silk lamp-text" class:on={phase === 'on'} class:busy={isTransitioning}>
        {lampLabel}
      </span>
    </span>
    <span class="silk">LISTEN TOGETHER</span>
  </button>

  <div class="deck-mid">
    {#if cable === 'missing'}
      <div class="missing-title">VB-CABLE is not installed</div>
      <button
        type="button"
        class="link-btn"
        onclick={() => onOpenUrl(EXTERNAL_URLS.vbCable)}
      >
        Get VB-CABLE
      </button>
    {:else if devices.length === 0}
      <div class="big-count empty">No devices</div>
      <div class="mid-note">Add a device to start</div>
    {:else if phase === 'on' || phase === 'starting'}
      <div class="big-count">{streaming} of {included}</div>
      <div class="silk">{phase === 'starting' ? 'STARTING' : 'STREAMING'}</div>
    {:else}
      <div class="big-count">{phase === 'stopping' ? 'Stopping' : 'Off'}</div>
      <div class="mid-note">
        {readyCount} {readyCount === 1 ? 'device' : 'devices'} ready
      </div>
    {/if}
  </div>

  <div class="master-box">
    <div class="master-head">
      <label class="silk" for="master-volume-slider">MASTER</label>
      <div class="master-right">
        <button
          type="button"
          class="mute-btn"
          class:muted={master.muted}
          aria-pressed={master.muted}
          aria-label={master.muted ? 'Unmute master volume' : 'Mute master volume'}
          disabled={!master.available}
          onclick={() => onMasterMuted(!master.muted)}
        >
          <SpeakerIcon muted={master.muted} />
        </button>
      </div>
    </div>

    <VolumeControl
      sliderId="master-volume-slider"
      value={master.volumePct}
      name="Master"
      disabled={!master.available}
      onChange={onMasterVolume}
    />

    <div class="master-note">
      {master.available
        ? 'Follows Windows volume keys'
        : cable === 'missing'
          ? 'Unavailable — VB-CABLE missing'
          : 'Works while Listen Together is on'}
    </div>
  </div>
</section>

<style>
  .deck {
    background: var(--panel);
    border: 1px solid var(--rule);
    border-radius: 6px;
    padding: 16px 20px;
    display: flex;
    align-items: center;
    gap: 24px;
  }

  .listen-btn {
    width: 220px;
    height: 72px;
    flex: 0 0 220px;
    background: var(--sidebar);
    border: 1px solid var(--silver);
    border-radius: 6px;
    padding: 12px 16px;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    align-items: flex-start;
    cursor: pointer;
    transition: border-color var(--snap), background-color var(--snap);
  }

  .listen-btn:hover:not(:disabled) {
    background: var(--panel-2);
  }

  .listen-btn.is-on {
    border-color: var(--on);
  }

  .listen-btn:disabled {
    cursor: not-allowed;
    opacity: 0.72;
  }

  .listen-top {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .lamp {
    width: 10px;
    height: 10px;
    border-radius: 999px;
    background: var(--muted);
    transition: background-color var(--snap), opacity var(--snap);
  }

  .lamp.on {
    background: var(--on);
  }

  .lamp.busy {
    background: var(--on);
    opacity: 0.5;
  }

  .lamp-text {
    color: var(--muted);
  }

  .lamp-text.on {
    color: var(--on);
  }

  .lamp-text.busy {
    color: var(--on);
    opacity: 0.7;
  }

  .deck-mid {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 4px;
    text-align: center;
  }

  .big-count {
    font-size: 44px;
    font-weight: 700;
    line-height: 1;
    color: var(--ink);
  }

  .big-count.empty {
    font-size: 36px;
  }

  .mid-note {
    font-size: 13px;
    color: var(--muted);
  }

  .missing-title {
    font-size: 15px;
    font-weight: 600;
    color: var(--ink);
  }

  .link-btn {
    background: transparent;
    border: 1px solid var(--silver);
    border-radius: 6px;
    color: var(--ink);
    padding: 4px 12px;
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
    transition: background-color var(--snap);
  }

  .link-btn:hover {
    background: var(--panel-2);
  }

  .master-box {
    width: 264px;
    flex: 0 0 264px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .master-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }

  .master-right {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .mute-btn {
    width: 28px;
    height: 28px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    color: var(--silver);
    cursor: pointer;
    padding: 0;
    transition: background-color var(--snap), border-color var(--snap), color var(--snap);
  }

  .mute-btn:hover:not(:disabled) {
    background: var(--panel-2);
  }

  .mute-btn.muted {
    border-color: var(--error);
    color: var(--error);
  }

  .mute-btn:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }

  .master-note {
    font-size: 13px;
    color: var(--muted);
  }

  @media (max-width: 1059px) {
    .deck {
      gap: 16px;
      padding: 16px;
    }

    .listen-btn {
      width: 192px;
      flex-basis: 192px;
    }

    .master-box {
      width: 216px;
      flex-basis: 216px;
    }
  }
</style>
