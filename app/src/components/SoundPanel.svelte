<script lang="ts">
  import { untrack } from 'svelte';
  import { clamp, createThrottledSender, formatError } from '../lib/format';
  import {
    bandAvailable,
    cloneSoundSettings,
    effectivePreampDb,
    EQ_FREQS_HZ,
    EQ_LABELS,
    formatBalance,
    formatDb,
    parseBalance,
    PREAMP_LIMIT_DB,
    PRESET_FLAT_ID,
    sameSound,
  } from '../lib/sound';
  import type { DeviceView, Phase, ProfileView, SoundSettings } from '../lib/types';
  import EqCurve from './EqCurve.svelte';
  import EqFader from './EqFader.svelte';
  import Icon from './Icon.svelte';

  interface Props {
    device: DeviceView;
    profiles: ProfileView[];
    phase: Phase;
    panelId: string;
    onSoundChange: (settings: SoundSettings) => Promise<void> | void;
    onApplyProfile: (profileId: string) => Promise<void>;
    onRevert: () => Promise<void>;
    onReset: () => Promise<void>;
    onSaveToProfile: () => Promise<void>;
    onSaveAsProfile: (name: string) => Promise<string>;
    onClose: () => void;
  }

  let {
    device,
    profiles,
    phase,
    panelId,
    onSoundChange,
    onApplyProfile,
    onRevert,
    onReset,
    onSaveToProfile,
    onSaveAsProfile,
    onClose,
  }: Props = $props();

  let panelEl: HTMLElement | undefined = $state();
  let saveNameInputEl: HTMLInputElement | undefined = $state();
  let saveAsBtnEl: HTMLButtonElement | undefined = $state();

  let draft = $state<SoundSettings>(untrack(() => cloneSoundSettings(device.sound.settings)));
  let pointerActive = $state(false);
  let editingCount = $state(0);
  let editingPreamp = $state(false);
  let editingBalance = $state(false);
  let preampText = $state('0.0');
  let balanceText = $state('C');

  let lastLocalEditAt = 0;
  let forceSync = false;

  let savingAsNew = $state(false);
  let saveAsName = $state('');
  let actionError = $state<string | null>(null);
  let actionBusy = $state(false);

  const sender = createThrottledSender<SoundSettings>((s) => {
    void onSoundChange(s);
  }, 40);

  function syncTextFieldsFromDraft() {
    if (!editingPreamp) {
      preampText = formatDb(effectivePreampDb(draft));
    }
    if (!editingBalance) {
      balanceText = formatBalance(draft.balance);
    }
  }

  $effect(() => {
    syncTextFieldsFromDraft();
  });

  $effect(() => {
    panelEl?.scrollIntoView({ block: 'nearest' });
  });

  $effect(() => {
    const incoming = device.sound;
    untrack(() => {
      if (forceSync) {
        forceSync = false;
        draft = cloneSoundSettings(incoming.settings);
        lastLocalEditAt = 0;
        syncTextFieldsFromDraft();
        return;
      }
      const busy =
        pointerActive ||
        editingCount > 0 ||
        editingPreamp ||
        editingBalance ||
        performance.now() - lastLocalEditAt < 400;
      if (!busy && !sameSound(draft, incoming.settings)) {
        draft = cloneSoundSettings(incoming.settings);
        syncTextFieldsFromDraft();
      }
    });
  });

  $effect(() => {
    if (!pointerActive) return;
    const stop = () => {
      pointerActive = false;
    };
    window.addEventListener('pointerup', stop);
    window.addEventListener('pointercancel', stop);
    return () => {
      window.removeEventListener('pointerup', stop);
      window.removeEventListener('pointercancel', stop);
    };
  });

  $effect(() => () => sender.cancel());

  $effect(() => {
    if (savingAsNew) {
      queueMicrotask(() => saveNameInputEl?.focus());
    }
  });

  const presets = $derived(profiles.filter((p) => p.builtin));
  const userProfiles = $derived(profiles.filter((p) => !p.builtin));
  const linkedProfile = $derived(
    device.sound.profileId !== null
      ? (profiles.find((p) => p.id === device.sound.profileId) ?? null)
      : null,
  );
  const isModified = $derived(
    linkedProfile !== null && !sameSound(draft, linkedProfile.settings),
  );
  const isFlatUnmodified = $derived(
    device.sound.profileId === PRESET_FLAT_ID && !isModified,
  );
  const effPreamp = $derived(effectivePreampDb(draft));
  const balancePct = $derived(Math.round(clamp(draft.balance, -1, 1) * 100));

  const statusNote = $derived.by(() => {
    if (phase !== 'on') {
      return "Changes are saved now. You'll hear them while Listen Together is on.";
    }
    if (device.status !== 'playing') {
      return "Changes are saved now. You'll hear them when this output is playing.";
    }
    return null;
  });

  function pushDraft(next: SoundSettings, immediate: boolean) {
    draft = next;
    lastLocalEditAt = performance.now();
    if (immediate) {
      sender.flush(cloneSoundSettings(next));
    } else {
      sender.push(cloneSoundSettings(next));
    }
  }

  function updateBand(index: number, db: number, immediate: boolean) {
    const bands = [...draft.bandsDb];
    bands[index] = db;
    pushDraft({ ...draft, bandsDb: bands }, immediate);
  }

  function setPreamp(db: number, immediate: boolean) {
    if (draft.preampAuto) return;
    const rounded = Math.round(clamp(db, -PREAMP_LIMIT_DB, PREAMP_LIMIT_DB) * 10) / 10;
    preampText = formatDb(rounded);
    pushDraft({ ...draft, preampDb: rounded }, immediate);
  }

  function toggleAutoPreamp(auto: boolean) {
    const nextPreamp = auto ? draft.preampDb : effectivePreampDb(draft);
    pushDraft({ ...draft, preampAuto: auto, preampDb: nextPreamp }, true);
  }

  function setBalancePct(pct: number, immediate: boolean) {
    const clampedPct = clamp(Math.round(pct), -100, 100);
    const bal = clampedPct === 0 ? 0 : clampedPct / 100;
    balanceText = formatBalance(bal);
    pushDraft({ ...draft, balance: bal }, immediate);
  }

  function preampWheel(node: HTMLElement) {
    const onWheel = (e: WheelEvent) => {
      if (draft.preampAuto) return;
      const delta = e.deltaY !== 0 ? e.deltaY : e.deltaX;
      if (delta === 0) return;
      e.preventDefault();
      const step = e.shiftKey ? 2 : 0.5;
      setPreamp(draft.preampDb + (delta < 0 ? step : -step), false);
    };
    node.addEventListener('wheel', onWheel, { passive: false });
    return { destroy: () => node.removeEventListener('wheel', onWheel) };
  }

  function balanceWheel(node: HTMLElement) {
    const onWheel = (e: WheelEvent) => {
      const delta = e.deltaY !== 0 ? e.deltaY : e.deltaX;
      if (delta === 0) return;
      e.preventDefault();
      const step = e.shiftKey ? 5 : 1;
      setBalancePct(balancePct + (delta < 0 ? step : -step), false);
    };
    node.addEventListener('wheel', onWheel, { passive: false });
    return { destroy: () => node.removeEventListener('wheel', onWheel) };
  }

  function commitPreampText() {
    editingPreamp = false;
    const cleaned = preampText.trim().replace(/\u2212/g, '-').replace(/db$/i, '').trim();
    const parsed = Number(cleaned.replace(',', '.'));
    if (cleaned === '' || !Number.isFinite(parsed)) {
      preampText = formatDb(effPreamp);
      return;
    }
    setPreamp(parsed, true);
  }

  function handlePreampKeydown(e: KeyboardEvent) {
    const el = e.currentTarget as HTMLInputElement;
    if (e.key === 'Enter') {
      e.preventDefault();
      commitPreampText();
      el.blur();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      editingPreamp = false;
      preampText = formatDb(effPreamp);
      el.blur();
    } else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      e.preventDefault();
      if (draft.preampAuto) return;
      const step = e.shiftKey ? 2 : 0.5;
      setPreamp(draft.preampDb + (e.key === 'ArrowUp' ? step : -step), true);
      queueMicrotask(() => el.select());
    }
  }

  function commitBalanceText() {
    editingBalance = false;
    const parsed = parseBalance(balanceText);
    if (parsed === null) {
      balanceText = formatBalance(draft.balance);
      return;
    }
    setBalancePct(Math.round(parsed * 100), true);
  }

  function handleBalanceKeydown(e: KeyboardEvent) {
    const el = e.currentTarget as HTMLInputElement;
    if (e.key === 'Enter') {
      e.preventDefault();
      commitBalanceText();
      el.blur();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      editingBalance = false;
      balanceText = formatBalance(draft.balance);
      el.blur();
    } else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      e.preventDefault();
      const step = e.shiftKey ? 5 : 1;
      setBalancePct(balancePct + (e.key === 'ArrowUp' ? step : -step), true);
      queueMicrotask(() => el.select());
    }
  }

  async function runProfileAction(fn: () => Promise<unknown>) {
    actionError = null;
    actionBusy = true;
    sender.cancel();
    forceSync = true;
    try {
      await fn();
    } catch (err) {
      forceSync = false;
      actionError = formatError(err);
    } finally {
      actionBusy = false;
    }
  }

  async function submitSaveAs() {
    actionError = null;
    actionBusy = true;
    sender.cancel();
    forceSync = true;
    try {
      await onSaveAsProfile(saveAsName);
      savingAsNew = false;
      saveAsName = '';
    } catch (err) {
      forceSync = false;
      actionError = formatError(err);
    } finally {
      actionBusy = false;
    }
  }

  function cancelSaveAs() {
    savingAsNew = false;
    saveAsName = '';
    actionError = null;
    queueMicrotask(() => saveAsBtnEl?.focus());
  }

  function handlePanelKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      if (savingAsNew) {
        cancelSaveAs();
      } else {
        onClose();
      }
    }
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<section
  id={panelId}
  bind:this={panelEl}
  class="sound-panel"
  aria-label="Sound settings for {device.name}"
  onkeydown={handlePanelKeydown}
>
  <div class="top-bar">
    <span class="silk">SOUND</span>

    <select
      class="profile-select"
      aria-label="Sound profile for {device.name}"
      value={device.sound.profileId ?? ''}
      disabled={actionBusy}
      onchange={(e) => {
        const val = (e.currentTarget as HTMLSelectElement).value;
        if (val) {
          savingAsNew = false;
          void runProfileAction(() => onApplyProfile(val));
        }
      }}
    >
      {#if device.sound.profileId === null}
        <option value="" disabled>Custom</option>
      {/if}
      <optgroup label="Presets">
        {#each presets as p (p.id)}
          <option value={p.id}>{p.name}</option>
        {/each}
      </optgroup>
      {#if userProfiles.length > 0}
        <optgroup label="My profiles">
          {#each userProfiles as p (p.id)}
            <option value={p.id}>{p.name}</option>
          {/each}
        </optgroup>
      {/if}
    </select>

    {#if isModified}
      <span class="modified-tag">Modified</span>
    {/if}

    {#if savingAsNew}
      <div class="save-as-group">
        <input
          bind:this={saveNameInputEl}
          type="text"
          class="name-input"
          placeholder="Profile name"
          maxlength={32}
          aria-label="New profile name"
          value={saveAsName}
          disabled={actionBusy}
          oninput={(e) => {
            saveAsName = (e.currentTarget as HTMLInputElement).value;
          }}
          onkeydown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault();
              void submitSaveAs();
            } else if (e.key === 'Escape') {
              e.preventDefault();
              e.stopPropagation();
              cancelSaveAs();
            }
          }}
        />
        <button
          type="button"
          class="ctrl-btn"
          disabled={actionBusy}
          onclick={() => void submitSaveAs()}
        >
          Save
        </button>
        <button
          type="button"
          class="ctrl-btn"
          disabled={actionBusy}
          onclick={cancelSaveAs}
        >
          Cancel
        </button>
      </div>
    {:else if isModified && linkedProfile && !linkedProfile.builtin}
      <button
        type="button"
        class="ctrl-btn"
        title='Update "{linkedProfile.name}" on every device that uses it'
        disabled={actionBusy}
        onclick={() => void runProfileAction(() => onSaveToProfile())}
      >
        Save
      </button>
      <button
        bind:this={saveAsBtnEl}
        type="button"
        class="ctrl-btn"
        disabled={actionBusy}
        onclick={() => {
          actionError = null;
          saveAsName = '';
          savingAsNew = true;
        }}
      >
        Save as new
      </button>
      <button
        type="button"
        class="ctrl-btn"
        disabled={actionBusy}
        onclick={() => void runProfileAction(() => onRevert())}
      >
        Revert
      </button>
    {:else if isModified && linkedProfile && linkedProfile.builtin}
      <button
        bind:this={saveAsBtnEl}
        type="button"
        class="ctrl-btn"
        disabled={actionBusy}
        onclick={() => {
          actionError = null;
          saveAsName = '';
          savingAsNew = true;
        }}
      >
        Save as new
      </button>
      <button
        type="button"
        class="ctrl-btn"
        disabled={actionBusy}
        onclick={() => void runProfileAction(() => onRevert())}
      >
        Revert
      </button>
    {:else if device.sound.profileId === null}
      <button
        bind:this={saveAsBtnEl}
        type="button"
        class="ctrl-btn"
        disabled={actionBusy}
        onclick={() => {
          actionError = null;
          saveAsName = '';
          savingAsNew = true;
        }}
      >
        Save as new
      </button>
    {/if}

    <div class="top-right">
      <button
        type="button"
        class="ctrl-btn"
        title="Back to Flat: no EQ, Auto preamp, centred balance"
        disabled={actionBusy || isFlatUnmodified}
        onclick={() => {
          savingAsNew = false;
          void runProfileAction(() => onReset());
        }}
      >
        Reset
      </button>
      <button
        type="button"
        class="ctrl-icon-btn"
        aria-label="Close sound settings"
        title="Close"
        onclick={onClose}
      >
        <Icon name="close" size={14} />
      </button>
    </div>
  </div>

  {#if actionError}
    <div class="panel-error" role="alert">{actionError}</div>
  {/if}

  {#if statusNote}
    <p class="status-note">{statusNote}</p>
  {/if}

  <div class="panel-body">
    <div class="eq-col">
      <div class="col-head">
        <span class="silk">EQ</span>
        <span class="unit-muted">dB</span>
      </div>

      <EqCurve settings={draft} sampleRate={device.sampleRate} />

      <div class="faders-grid">
        {#each EQ_FREQS_HZ as freqHz, i (freqHz)}
          <EqFader
            {freqHz}
            label={EQ_LABELS[i]}
            value={draft.bandsDb[i] ?? 0}
            available={bandAvailable(freqHz, device.sampleRate)}
            sampleRate={device.sampleRate}
            onPreview={(db) => updateBand(i, db, false)}
            onCommit={(db) => updateBand(i, db, true)}
            onPointerStateChange={(active) => {
              pointerActive = active;
            }}
            onEditingChange={(ed) => {
              editingCount = Math.max(0, editingCount + (ed ? 1 : -1));
            }}
          />
        {/each}
      </div>
    </div>

    <div class="side-col">
      <div class="side-block">
        <div class="col-head">
          <span class="silk">PREAMP</span>
          <label class="auto-toggle">
            <span class="auto-label">Auto</span>
            <input
              type="checkbox"
              {...({ switch: '' } as Record<string, unknown>)}
              role="switch"
              aria-checked={draft.preampAuto}
              checked={draft.preampAuto}
              aria-label="Auto preamp"
              onchange={(e) =>
                toggleAutoPreamp((e.currentTarget as HTMLInputElement).checked)}
            />
          </label>
        </div>

        <div class="preamp-ctrl">
          <input
            type="range"
            min={-PREAMP_LIMIT_DB}
            max={PREAMP_LIMIT_DB}
            step="0.5"
            value={effPreamp}
            disabled={draft.preampAuto}
            aria-label="Preamp gain"
            aria-valuetext="{formatDb(effPreamp)} dB"
            title="Scroll to adjust 0.5 dB (Shift: 2 dB)"
            use:preampWheel
            onpointerdown={() => {
              if (!draft.preampAuto) pointerActive = true;
            }}
            oninput={(e) =>
              setPreamp(Number((e.currentTarget as HTMLInputElement).value), false)}
            onchange={(e) => {
              pointerActive = false;
              setPreamp(Number((e.currentTarget as HTMLInputElement).value), true);
            }}
            ondblclick={() => setPreamp(0, true)}
          />

          <div class="stepper" use:preampWheel>
            <button
              type="button"
              class="step-btn"
              disabled={draft.preampAuto}
              aria-label="Decrease preamp (0.5 dB, Shift for 2 dB)"
              title="Decrease 0.5 dB (Shift: 2 dB)"
              onclick={(e) => setPreamp(draft.preampDb - (e.shiftKey ? 2 : 0.5), true)}
            >
              <Icon name="minus" size={13} />
            </button>
            <div class="num-wrap" class:disabled={draft.preampAuto}>
              <input
                type="text"
                inputmode="decimal"
                class="num"
                disabled={draft.preampAuto}
                aria-label="Preamp gain in dB"
                value={preampText}
                onfocus={(e) => {
                  editingPreamp = true;
                  preampText = formatDb(effPreamp);
                  (e.currentTarget as HTMLInputElement).select();
                }}
                oninput={(e) => {
                  preampText = (e.currentTarget as HTMLInputElement).value;
                }}
                onblur={() => {
                  if (editingPreamp) commitPreampText();
                }}
                onkeydown={handlePreampKeydown}
              />
              <span class="num-unit" aria-hidden="true">dB</span>
            </div>
            <button
              type="button"
              class="step-btn"
              disabled={draft.preampAuto}
              aria-label="Increase preamp (0.5 dB, Shift for 2 dB)"
              title="Increase 0.5 dB (Shift: 2 dB)"
              onclick={(e) => setPreamp(draft.preampDb + (e.shiftKey ? 2 : 0.5), true)}
            >
              <Icon name="plus" size={13} />
            </button>
          </div>
        </div>

        <p class="preamp-note">Auto matches the highest boost.</p>
      </div>

      <div class="side-block">
        <div class="col-head">
          <span class="silk">BALANCE</span>
        </div>

        <div class="balance-slider-row" use:balanceWheel>
          <span class="bal-end" aria-hidden="true">L</span>
          <div class="bal-track-wrap">
            <span class="bal-center-tick" aria-hidden="true"></span>
            <input
              type="range"
              min="-100"
              max="100"
              step="1"
              value={balancePct}
              aria-label="Channel balance"
              aria-valuetext={formatBalance(draft.balance)}
              title="Scroll to adjust 1% (Shift: 5%)"
              onpointerdown={() => {
                pointerActive = true;
              }}
              oninput={(e) =>
                setBalancePct(Number((e.currentTarget as HTMLInputElement).value), false)}
              onchange={(e) => {
                pointerActive = false;
                setBalancePct(Number((e.currentTarget as HTMLInputElement).value), true);
              }}
              ondblclick={() => setBalancePct(0, true)}
            />
          </div>
          <span class="bal-end" aria-hidden="true">R</span>
        </div>

        <div class="stepper balance-stepper" use:balanceWheel>
          <button
            type="button"
            class="step-btn"
            aria-label="Shift balance left (1%, Shift for 5%)"
            title="Shift left 1% (Shift: 5%)"
            onclick={(e) => setBalancePct(balancePct - (e.shiftKey ? 5 : 1), true)}
          >
            <Icon name="minus" size={13} />
          </button>
          <div class="num-wrap">
            <input
              type="text"
              class="num"
              aria-label="Channel balance value"
              value={balanceText}
              onfocus={(e) => {
                editingBalance = true;
                balanceText = formatBalance(draft.balance);
                (e.currentTarget as HTMLInputElement).select();
              }}
              oninput={(e) => {
                balanceText = (e.currentTarget as HTMLInputElement).value;
              }}
              onblur={() => {
                if (editingBalance) commitBalanceText();
              }}
              onkeydown={handleBalanceKeydown}
            />
          </div>
          <button
            type="button"
            class="step-btn"
            aria-label="Shift balance right (1%, Shift for 5%)"
            title="Shift right 1% (Shift: 5%)"
            onclick={(e) => setBalancePct(balancePct + (e.shiftKey ? 5 : 1), true)}
          >
            <Icon name="plus" size={13} />
          </button>
        </div>
      </div>
    </div>
  </div>
</section>

<style>
  .sound-panel {
    grid-column: 1 / -1;
    border-top: 1px solid var(--rule);
    margin-top: 4px;
    padding-top: 12px;
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-width: 0;
  }

  .top-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }

  .profile-select {
    height: 28px;
    min-width: 180px;
    padding: 0 8px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    color: var(--ink);
    font-family: inherit;
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
  }

  .profile-select:hover:not(:disabled) {
    background: var(--panel-2);
  }

  .profile-select:focus {
    border-color: var(--silver);
  }

  .profile-select option,
  .profile-select optgroup {
    background: var(--sidebar);
    color: var(--ink);
  }

  .profile-select option:disabled {
    color: var(--muted);
  }

  .modified-tag {
    font-size: 13px;
    font-weight: 600;
    color: var(--silver);
  }

  .save-as-group {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .name-input {
    width: 200px;
    height: 28px;
    padding: 0 8px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    color: var(--ink);
    font-size: 13px;
    font-weight: 400;
  }

  .name-input::placeholder {
    color: var(--muted);
  }

  .name-input:focus {
    border-color: var(--silver);
  }

  .ctrl-btn {
    height: 28px;
    padding: 0 10px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    color: var(--ink);
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
    transition: background-color var(--snap), color var(--snap), border-color var(--snap);
  }

  .ctrl-btn:hover:not(:disabled) {
    background: var(--panel-2);
  }

  .ctrl-btn:disabled {
    color: var(--muted);
    opacity: 0.5;
    cursor: not-allowed;
  }

  .ctrl-icon-btn {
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
    transition: background-color var(--snap), color var(--snap);
  }

  .ctrl-icon-btn:hover {
    background: var(--panel-2);
    color: var(--ink);
  }

  .top-right {
    margin-left: auto;
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .panel-error {
    font-size: 13px;
    color: var(--error);
    line-height: 1.4;
    overflow-wrap: anywhere;
  }

  .status-note {
    margin: 0;
    font-size: 13px;
    color: var(--muted);
  }

  .panel-body {
    display: grid;
    grid-template-columns: 1fr 220px;
    gap: 24px;
    align-items: start;
    min-width: 0;
  }

  .eq-col {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }

  .col-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: 22px;
  }

  .unit-muted {
    font-size: 13px;
    color: var(--muted);
  }

  .faders-grid {
    display: grid;
    grid-template-columns: repeat(10, 1fr);
    gap: 0;
  }

  .side-col {
    display: flex;
    flex-direction: column;
    gap: 20px;
    min-width: 0;
  }

  .side-block {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }

  .auto-toggle {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    cursor: pointer;
  }

  .auto-label {
    font-size: 13px;
    color: var(--silver);
  }

  .auto-toggle input[type='checkbox'] {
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

  .auto-toggle input[type='checkbox']::after {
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

  .auto-toggle input[type='checkbox']:checked {
    background: var(--on);
    border-color: var(--on);
  }

  .auto-toggle input[type='checkbox']:checked::after {
    background: var(--sidebar);
    transform: translateX(18px);
  }

  .preamp-ctrl {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }

  .preamp-ctrl input[type='range'] {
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
    padding: 0 5px;
    background: var(--sidebar);
    border: 1px solid var(--rule);
    border-radius: 6px;
  }

  .num-wrap.disabled {
    opacity: 0.45;
  }

  .num-wrap:focus-within {
    border-color: var(--silver);
  }

  .num {
    width: 100%;
    min-width: 2ch;
    border: 0;
    background: transparent;
    color: var(--ink);
    font-size: 12px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    text-align: right;
    padding: 0;
    outline: none;
  }

  .num:disabled {
    cursor: not-allowed;
  }

  .num-unit {
    font-size: 11px;
    color: var(--muted);
    flex-shrink: 0;
  }

  .preamp-note {
    margin: 0;
    font-size: 13px;
    color: var(--muted);
  }

  .balance-slider-row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }

  .bal-end {
    font-size: 11px;
    font-weight: 600;
    color: var(--muted);
    flex-shrink: 0;
    user-select: none;
  }

  .bal-track-wrap {
    position: relative;
    flex: 1;
    min-width: 48px;
    display: flex;
    align-items: center;
  }

  .bal-center-tick {
    position: absolute;
    left: 50%;
    top: 50%;
    width: 1px;
    height: 10px;
    background: var(--rule);
    transform: translate(-0.5px, -50%);
    pointer-events: none;
  }

  .bal-track-wrap input[type='range'] {
    position: relative;
    width: 100%;
  }

  .balance-stepper {
    align-self: flex-end;
  }

  @media (max-width: 999px) {
    .panel-body {
      grid-template-columns: 1fr 188px;
      gap: 16px;
    }

    .step-btn {
      width: 22px;
      flex-basis: 22px;
    }
  }
</style>
