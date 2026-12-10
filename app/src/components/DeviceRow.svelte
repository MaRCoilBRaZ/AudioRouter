<script lang="ts">
  import { clamp, deviceKindLabel, formatSampleRate } from '../lib/format';
  import { PRESET_FLAT_ID } from '../lib/sound';
  import type { DeviceView, Phase, ProfileView, SoundSettings } from '../lib/types';
  import BatteryLevel from './BatteryLevel.svelte';
  import Icon from './Icon.svelte';
  import JackBadge from './JackBadge.svelte';
  import SoundPanel from './SoundPanel.svelte';
  import SpeakerIcon from './SpeakerIcon.svelte';
  import VolumeControl from './VolumeControl.svelte';

  interface Props {
    device: DeviceView;
    index: number;
    profiles: ProfileView[];
    phase: Phase;
    soundOpen: boolean;
    onToggleSound: () => void;
    onSoundChange: (id: string, settings: SoundSettings) => Promise<void> | void;
    onApplyProfile: (id: string, profileId: string) => Promise<void>;
    onRevertSound: (id: string) => Promise<void>;
    onResetSound: (id: string) => Promise<void>;
    onSaveToProfile: (id: string) => Promise<void>;
    onSaveAsProfile: (id: string, name: string) => Promise<string>;
    onVolume: (id: string, pct: number) => void;
    onMuted: (id: string, muted: boolean) => void;
    onOffset: (id: string, offsetMs: number) => void;
    onIncluded: (id: string, included: boolean) => void;
    onTest: (id: string) => void;
    onRemove: (id: string) => void;
  }

  let {
    device,
    index,
    profiles,
    phase,
    soundOpen,
    onToggleSound,
    onSoundChange,
    onApplyProfile,
    onRevertSound,
    onResetSound,
    onSaveToProfile,
    onSaveAsProfile,
    onVolume,
    onMuted,
    onOffset,
    onIncluded,
    onTest,
    onRemove,
  }: Props = $props();

  let editingOffset = $state(false);
  let offsetText = $state('0');
  let confirmingRemove = $state(false);
  let soundBtnEl: HTMLButtonElement | undefined = $state();

  $effect(() => {
    if (!editingOffset) {
      offsetText = String(Math.round(device.offsetMs));
    }
  });

  const isDisconnected = $derived(
    !device.connected || device.status === 'disconnected',
  );
  const isError = $derived(device.status === 'error');
  const kindLabel = $derived(deviceKindLabel(device.kind));
  const rateLabel = $derived(formatSampleRate(device.sampleRate));

  const soundPanelId = $derived(`sound-panel-${device.id}`);
  const showSoundMeta = $derived(
    !(device.sound.profileId === PRESET_FLAT_ID && !device.sound.modified),
  );
  const soundMetaText = $derived.by(() => {
    const profileName =
      device.sound.profileId !== null
        ? (profiles.find((p) => p.id === device.sound.profileId)?.name ?? 'Custom')
        : 'Custom';
    return device.sound.modified ? `${profileName} · modified` : profileName;
  });

  function closeSoundPanel() {
    if (soundOpen) {
      onToggleSound();
      queueMicrotask(() => soundBtnEl?.focus());
    }
  }

  const statusInfo = $derived.by(() => {
    switch (device.status) {
      case 'playing':
        return { text: 'Playing', tone: 'ok' as const, title: undefined };
      case 'starting':
        return { text: 'Starting…', tone: 'silver' as const, title: undefined };
      case 'disconnected':
        return {
          text: 'Disconnected',
          tone: 'muted' as const,
          title: "Disconnected, rejoins automatically when it's back",
        };
      case 'error':
        return { text: 'Error', tone: 'error' as const, title: undefined };
      case 'idle':
      default:
        return {
          text: device.included ? 'Ready' : 'Not included',
          tone: 'muted' as const,
          title: undefined,
        };
    }
  });

  function stepOffset(delta: number, e: MouseEvent) {
    const step = e.shiftKey ? 1 : 10;
    const base = Math.round(device.offsetMs);
    const next = clamp(base + delta * step, 0, 1000);
    offsetText = String(next);
    onOffset(device.id, next);
  }

  function commitOffsetInput() {
    editingOffset = false;
    const trimmed = offsetText.trim();
    const parsed = Number(trimmed);
    if (trimmed === '' || !Number.isFinite(parsed)) {
      offsetText = String(Math.round(device.offsetMs));
      return;
    }
    const next = clamp(Math.round(parsed), 0, 1000);
    offsetText = String(next);
    if (next !== Math.round(device.offsetMs)) {
      onOffset(device.id, next);
    }
  }

  function handleOffsetKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      e.preventDefault();
      commitOffsetInput();
      (e.currentTarget as HTMLInputElement).blur();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      editingOffset = false;
      offsetText = String(Math.round(device.offsetMs));
      (e.currentTarget as HTMLInputElement).blur();
    }
  }
</script>

<article class="row" class:dim={isDisconnected}>
  <div class="jack-cell">
    <JackBadge {index} disconnected={isDisconnected} error={isError} />
  </div>

  <div class="info-cell">
    <div class="dev-name" title={device.name}>{device.name}</div>
    <div class="dev-meta">
      <span class="meta-kind">
        {kindLabel}{#if rateLabel}<span class="meta-rate"> &middot; {rateLabel}</span>{/if}
      </span>
      <span class="sep" aria-hidden="true">&middot;</span>
      <span
        class="dev-status"
        class:st-ok={statusInfo.tone === 'ok'}
        class:st-silver={statusInfo.tone === 'silver'}
        class:st-muted={statusInfo.tone === 'muted'}
        class:st-error={statusInfo.tone === 'error'}
        title={statusInfo.title}
      >
        {statusInfo.text}
      </span>
    </div>
    {#if device.batteryPct !== null && !isDisconnected}
      <div class="dev-battery"><BatteryLevel pct={device.batteryPct} /></div>
    {/if}
    {#if showSoundMeta}
      <div class="dev-sound">
        <Icon name="eq" size={12} />
        <span class="dev-sound-name">{soundMetaText}</span>
      </div>
    {/if}
  </div>

  {#if confirmingRemove}
    <div
      class="confirm-inline"
      role="group"
      aria-label="Confirm remove {device.name}"
    >
      <span class="confirm-q">Remove?</span>
      <button
        type="button"
        class="confirm-yes"
        onclick={() => {
          confirmingRemove = false;
          onRemove(device.id);
        }}
      >
        Yes
      </button>
      <button
        type="button"
        class="confirm-no"
        onclick={() => {
          confirmingRemove = false;
        }}
      >
        No
      </button>
    </div>
  {:else}
    <div class="vol-cell">
      <VolumeControl
        value={device.volumePct}
        name={device.name}
        dim={isDisconnected}
        onChange={(pct) => onVolume(device.id, pct)}
      />
    </div>

    <div class="off-cell">
      <button
        type="button"
        class="step-btn"
        aria-label="Decrease {device.name} offset (10 ms, Shift for 1 ms)"
        title="Decrease 10 ms (Shift: 1 ms)"
        onclick={(e) => stepOffset(-1, e)}
      >
        <Icon name="minus" size={13} />
      </button>
      <div class="off-input-wrap">
        <input
          type="text"
          inputmode="numeric"
          class="off-input"
          aria-label="{device.name} latency offset in milliseconds"
          value={offsetText}
          onfocus={() => {
            editingOffset = true;
          }}
          oninput={(e) => {
            offsetText = (e.currentTarget as HTMLInputElement).value;
          }}
          onblur={commitOffsetInput}
          onkeydown={handleOffsetKeydown}
        />
        <span class="off-unit" aria-hidden="true">ms</span>
      </div>
      <button
        type="button"
        class="step-btn"
        aria-label="Increase {device.name} offset (10 ms, Shift for 1 ms)"
        title="Increase 10 ms (Shift: 1 ms)"
        onclick={(e) => stepOffset(1, e)}
      >
        <Icon name="plus" size={13} />
      </button>
    </div>

    <div class="act-cell">
      <button
        type="button"
        class="mute-btn"
        class:muted={device.muted}
        aria-pressed={device.muted}
        aria-label="{device.muted ? 'Unmute' : 'Mute'} {device.name}"
        onclick={() => onMuted(device.id, !device.muted)}
      >
        <SpeakerIcon muted={device.muted} />
      </button>
      <button
        bind:this={soundBtnEl}
        type="button"
        class="sound-btn"
        class:open={soundOpen}
        aria-label="Sound settings for {device.name}"
        aria-expanded={soundOpen}
        aria-controls={soundPanelId}
        title="Sound"
        onclick={onToggleSound}
      >
        <Icon name="eq" size={14} />
      </button>
      <button
        type="button"
        class="test-btn"
        disabled={!device.connected || device.testing}
        aria-label="Test {device.name}"
        onclick={() => onTest(device.id)}
      >
        {device.testing ? 'Testing…' : 'Test'}
      </button>
    </div>

    <div class="sw-cell">
      <label class="sw-label">
        <input
          type="checkbox"
          {...({ switch: '' } as Record<string, unknown>)}
          role="switch"
          aria-checked={device.included}
          checked={device.included}
          aria-label="Include {device.name}"
          onchange={(e) =>
            onIncluded(device.id, (e.currentTarget as HTMLInputElement).checked)}
        />
      </label>
    </div>

    <div class="remove-cell">
      <button
        type="button"
        class="remove-icon-btn"
        aria-label="Remove {device.name}"
        title="Remove"
        onclick={() => {
          confirmingRemove = true;
        }}
      >
        <Icon name="trash" size={15} />
      </button>
    </div>
  {/if}

  {#if isError && device.error}
    <div class="row-error-msg">{device.error}</div>
  {/if}

  {#if soundOpen}
    <SoundPanel
      {device}
      {profiles}
      {phase}
      panelId={soundPanelId}
      onSoundChange={(settings) => onSoundChange(device.id, settings)}
      onApplyProfile={(profileId) => onApplyProfile(device.id, profileId)}
      onRevert={() => onRevertSound(device.id)}
      onReset={() => onResetSound(device.id)}
      onSaveToProfile={() => onSaveToProfile(device.id)}
      onSaveAsProfile={(name) => onSaveAsProfile(device.id, name)}
      onClose={closeSoundPanel}
    />
  {/if}
</article>

<style>
  .row {
    background: var(--panel);
    border: 1px solid var(--rule);
    border-radius: 6px;
    padding: 14px 16px;
    display: grid;
    grid-template-columns: var(--device-cols);
    column-gap: 10px;
    row-gap: 8px;
    align-items: center;
    min-width: 0;
  }

  .jack-cell {
    display: flex;
    align-items: center;
  }

  .info-cell {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .dev-name {
    font-size: 15px;
    font-weight: 600;
    color: var(--ink);
    line-height: 1.25;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    -webkit-box-orient: vertical;
    line-clamp: 2;
    overflow: hidden;
  }

  .row.dim .dev-name {
    color: var(--muted);
  }

  .dev-meta {
    font-size: 13px;
    color: var(--muted);
    display: flex;
    flex-wrap: nowrap;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  /* Battery sits on its own line under the status note (user's choice). */
  .dev-battery {
    display: flex;
    font-size: 13px;
    line-height: 1.25;
  }

  .dev-sound {
    display: flex;
    align-items: center;
    gap: 5px;
    font-size: 13px;
    line-height: 1.25;
    color: var(--muted);
    min-width: 0;
  }

  .dev-sound-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .meta-rate {
    margin-left: 0.25em;
  }

  .meta-kind,
  .sep,
  .dev-status {
    flex-shrink: 0;
    white-space: nowrap;
  }

  .st-ok {
    color: var(--on);
    font-weight: 600;
  }

  .st-silver {
    color: var(--silver);
    font-weight: 600;
  }

  .st-muted {
    color: var(--muted);
  }

  .st-error {
    color: var(--error);
    font-weight: 600;
  }

  .vol-cell {
    min-width: 0;
  }

  .off-cell {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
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

  .step-btn:hover {
    background: var(--panel-2);
    color: var(--ink);
  }

  .off-input-wrap {
    flex: 1;
    min-width: 0;
    height: 28px;
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 0 6px;
    background: var(--sidebar);
    border: 1px solid var(--rule);
    border-radius: 6px;
  }

  .off-input-wrap:focus-within {
    border-color: var(--silver);
  }

  .off-input {
    width: 100%;
    min-width: 4ch;
    border: 0;
    background: transparent;
    color: var(--ink);
    font-size: 13px;
    font-weight: 600;
    text-align: right;
    padding: 0;
    outline: none;
  }

  .row.dim .off-input {
    color: var(--muted);
  }

  .off-unit {
    font-size: 12px;
    color: var(--muted);
    flex-shrink: 0;
  }

  .act-cell {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .mute-btn {
    width: 28px;
    height: 28px;
    flex: 0 0 28px;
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

  .mute-btn:hover {
    background: var(--panel-2);
  }

  .mute-btn.muted {
    border-color: var(--error);
    color: var(--error);
  }

  .sound-btn {
    width: 28px;
    height: 28px;
    flex: 0 0 28px;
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

  .sound-btn:hover {
    background: var(--panel-2);
  }

  .sound-btn.open {
    border-color: var(--silver);
    color: var(--ink);
    background: var(--panel-2);
  }

  .test-btn {
    height: 28px;
    flex: 1;
    min-width: 0;
    padding: 0 8px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    color: var(--ink);
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
    transition: background-color var(--snap), color var(--snap);
  }

  .test-btn:hover:not(:disabled) {
    background: var(--panel-2);
  }

  .test-btn:disabled {
    color: var(--muted);
    opacity: 0.5;
    cursor: not-allowed;
  }

  .sw-cell {
    display: flex;
    justify-content: center;
  }

  .sw-label {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 40px;
    min-height: 28px;
    cursor: pointer;
  }

  .sw-label input[type='checkbox'] {
    -webkit-appearance: none;
    appearance: none;
    width: 40px;
    height: 22px;
    border-radius: 999px;
    background: var(--sidebar);
    border: 1px solid var(--rule);
    position: relative;
    margin: 0;
    cursor: pointer;
    transition: background-color var(--snap), border-color var(--snap);
  }

  .sw-label input[type='checkbox']::after {
    content: '';
    position: absolute;
    top: 2px;
    left: 2px;
    width: 16px;
    height: 16px;
    border-radius: 999px;
    background: var(--silver);
    transition: transform var(--snap), background-color var(--snap);
  }

  .sw-label input[type='checkbox']:checked {
    background: var(--on);
    border-color: var(--on);
  }

  .sw-label input[type='checkbox']:checked::after {
    background: var(--sidebar);
    transform: translateX(18px);
  }

  .remove-cell {
    display: flex;
    justify-content: flex-end;
  }

  .remove-icon-btn {
    width: 28px;
    height: 28px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border: 1px solid transparent;
    border-radius: 6px;
    background: transparent;
    color: var(--muted);
    cursor: pointer;
    padding: 0;
    transition: color var(--snap), background-color var(--snap);
  }

  .remove-icon-btn:hover {
    color: var(--error);
    background: var(--panel-2);
  }

  .confirm-inline {
    grid-column: 3 / -1;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
  }

  .confirm-q {
    font-size: 13px;
    color: var(--silver);
    font-weight: 600;
  }

  .confirm-yes,
  .confirm-no {
    height: 28px;
    padding: 0 12px;
    border-radius: 6px;
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    transition: background-color var(--snap);
  }

  .confirm-yes {
    color: var(--error);
    border-color: var(--error);
  }

  .confirm-yes:hover {
    background: var(--panel-2);
  }

  .confirm-no {
    color: var(--ink);
  }

  .confirm-no:hover {
    background: var(--panel-2);
  }

  .row-error-msg {
    grid-column: 1 / -1;
    font-size: 13px;
    color: var(--error);
    line-height: 1.4;
    overflow-wrap: anywhere;
  }

  @media (max-width: 999px) {
    .row {
      padding: 12px;
      column-gap: 6px;
    }

    .meta-rate {
      display: none;
    }

    .step-btn {
      width: 22px;
      flex-basis: 22px;
    }

    .off-input-wrap {
      padding: 0 4px;
    }

    .act-cell {
      gap: 4px;
    }

    .test-btn {
      font-size: 12px;
      padding: 0 4px;
    }
  }
</style>
