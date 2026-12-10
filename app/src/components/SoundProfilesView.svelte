<script lang="ts">
  import { formatError } from '../lib/format';
  import { curvePath } from '../lib/sound';
  import type { DeviceView, ProfileView } from '../lib/types';
  import Icon from './Icon.svelte';
  import JackBadge from './JackBadge.svelte';

  interface Props {
    profiles: ProfileView[];
    devices: DeviceView[];
    onRenameProfile: (profileId: string, name: string) => Promise<void>;
    onDuplicateProfile: (profileId: string) => Promise<string>;
    onDeleteProfile: (profileId: string) => Promise<void>;
  }

  let {
    profiles,
    devices,
    onRenameProfile,
    onDuplicateProfile,
    onDeleteProfile,
  }: Props = $props();

  let renamingId = $state<string | null>(null);
  let renameText = $state('');
  let renameInputEl: HTMLInputElement | undefined = $state();
  let confirmDeleteId = $state<string | null>(null);
  let busyId = $state<string | null>(null);
  let rowErrors = $state<Record<string, string>>({});

  const presets = $derived(profiles.filter((p) => p.builtin));
  const userProfiles = $derived(profiles.filter((p) => !p.builtin));

  function clearRowError(id: string) {
    if (id in rowErrors) {
      const next = { ...rowErrors };
      delete next[id];
      rowErrors = next;
    }
  }

  function setRowError(id: string, err: unknown) {
    rowErrors = { ...rowErrors, [id]: formatError(err) };
  }

  function usedDevicesFor(profile: ProfileView): Array<{ device: DeviceView; index: number }> {
    const res: Array<{ device: DeviceView; index: number }> = [];
    for (const devId of profile.deviceIds) {
      const idx = devices.findIndex((d) => d.id === devId);
      if (idx !== -1) {
        res.push({ device: devices[idx], index: idx });
      }
    }
    return res;
  }

  function startRename(profile: ProfileView) {
    clearRowError(profile.id);
    confirmDeleteId = null;
    renamingId = profile.id;
    renameText = profile.name;
    queueMicrotask(() => {
      renameInputEl?.focus();
      renameInputEl?.select();
    });
  }

  function cancelRename(id: string) {
    clearRowError(id);
    renamingId = null;
    renameText = '';
  }

  async function submitRename(id: string) {
    clearRowError(id);
    busyId = id;
    try {
      await onRenameProfile(id, renameText);
      renamingId = null;
      renameText = '';
    } catch (err) {
      setRowError(id, err);
    } finally {
      busyId = null;
    }
  }

  async function handleDuplicate(id: string) {
    clearRowError(id);
    confirmDeleteId = null;
    busyId = id;
    try {
      await onDuplicateProfile(id);
    } catch (err) {
      setRowError(id, err);
    } finally {
      busyId = null;
    }
  }

  async function handleDelete(id: string) {
    clearRowError(id);
    busyId = id;
    try {
      await onDeleteProfile(id);
      confirmDeleteId = null;
    } catch (err) {
      setRowError(id, err);
    } finally {
      busyId = null;
    }
  }
</script>

<section class="page" aria-labelledby="profiles-title">
  <header class="page-head">
    <h1 id="profiles-title" class="page-title">Sound Profiles</h1>
    <p class="page-intro">
      A profile is an EQ curve with preamp and balance. Apply it to any device from Sound on its card.
    </p>
  </header>

  <div class="sections">
    <section class="card" aria-labelledby="sec-presets">
      <h2 id="sec-presets" class="silk">PRESETS</h2>
      <div class="prof-list">
        {#each presets as profile (profile.id)}
          {@const used = usedDevicesFor(profile)}
          <div class="prof-row">
            <div class="prof-name-cell">
              <div class="prof-name" title={profile.name}>{profile.name}</div>
            </div>

            <div class="mini-curve" aria-hidden="true">
              <svg viewBox="0 0 120 32" width="120" height="32">
                <line x1="0" y1="16" x2="120" y2="16" stroke="var(--rule)" stroke-width="1" />
                <path
                  d={curvePath(profile.settings, 120, 32, 48000, 18)}
                  fill="none"
                  stroke="var(--silver)"
                  stroke-width="1.25"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                />
              </svg>
            </div>

            <div class="used-cell">
              {#if used.length > 0}
                <div class="used-badges">
                  {#each used as item (item.device.id)}
                    <span class="used-badge" title={item.device.name}>
                      <JackBadge
                        index={item.index}
                        size="sm"
                        disconnected={!item.device.connected || item.device.status === 'disconnected'}
                        error={item.device.status === 'error'}
                      />
                      <span class="visually-hidden">{item.device.name}</span>
                    </span>
                  {/each}
                </div>
              {:else}
                <span class="not-used">Not used</span>
              {/if}
            </div>

            <div class="actions-cell">
              <button
                type="button"
                class="ctrl-btn"
                disabled={busyId === profile.id}
                onclick={() => void handleDuplicate(profile.id)}
              >
                Duplicate
              </button>
            </div>

            {#if rowErrors[profile.id]}
              <div class="row-error" role="alert">{rowErrors[profile.id]}</div>
            {/if}
          </div>
        {/each}
      </div>
    </section>

    <section class="card" aria-labelledby="sec-my-profiles">
      <h2 id="sec-my-profiles" class="silk">MY PROFILES</h2>
      {#if userProfiles.length === 0}
        <p class="empty-copy">
          No profiles of your own yet. Open Sound on a device, shape the EQ, then choose Save as new.
        </p>
      {:else}
        <div class="prof-list">
          {#each userProfiles as profile (profile.id)}
            {@const used = usedDevicesFor(profile)}
            <div class="prof-row">
              <div class="prof-name-cell">
                {#if renamingId === profile.id}
                  <input
                    bind:this={renameInputEl}
                    type="text"
                    class="rename-input"
                    maxlength={32}
                    aria-label="Rename profile {profile.name}"
                    value={renameText}
                    disabled={busyId === profile.id}
                    oninput={(e) => {
                      renameText = (e.currentTarget as HTMLInputElement).value;
                    }}
                    onkeydown={(e) => {
                      if (e.key === 'Enter') {
                        e.preventDefault();
                        void submitRename(profile.id);
                      } else if (e.key === 'Escape') {
                        e.preventDefault();
                        cancelRename(profile.id);
                      }
                    }}
                  />
                {:else}
                  <div class="prof-name" title={profile.name}>{profile.name}</div>
                {/if}
              </div>

              {#if confirmDeleteId === profile.id}
                <div
                  class="confirm-inline"
                  role="group"
                  aria-label="Confirm delete {profile.name}"
                >
                  <span class="confirm-q">
                    {used.length > 0
                      ? 'Delete? Devices using it keep their sound as Custom.'
                      : 'Delete?'}
                  </span>
                  <button
                    type="button"
                    class="confirm-yes"
                    disabled={busyId === profile.id}
                    onclick={() => void handleDelete(profile.id)}
                  >
                    Yes
                  </button>
                  <button
                    type="button"
                    class="confirm-no"
                    disabled={busyId === profile.id}
                    onclick={() => {
                      confirmDeleteId = null;
                    }}
                  >
                    No
                  </button>
                </div>
              {:else}
                <div class="mini-curve" aria-hidden="true">
                  <svg viewBox="0 0 120 32" width="120" height="32">
                    <line x1="0" y1="16" x2="120" y2="16" stroke="var(--rule)" stroke-width="1" />
                    <path
                      d={curvePath(profile.settings, 120, 32, 48000, 18)}
                      fill="none"
                      stroke="var(--silver)"
                      stroke-width="1.25"
                      stroke-linecap="round"
                      stroke-linejoin="round"
                    />
                  </svg>
                </div>

                <div class="used-cell">
                  {#if used.length > 0}
                    <div class="used-badges">
                      {#each used as item (item.device.id)}
                        <span class="used-badge" title={item.device.name}>
                          <JackBadge
                            index={item.index}
                            size="sm"
                            disconnected={!item.device.connected || item.device.status === 'disconnected'}
                            error={item.device.status === 'error'}
                          />
                          <span class="visually-hidden">{item.device.name}</span>
                        </span>
                      {/each}
                    </div>
                  {:else}
                    <span class="not-used">Not used</span>
                  {/if}
                </div>

                <div class="actions-cell">
                  {#if renamingId === profile.id}
                    <button
                      type="button"
                      class="ctrl-btn"
                      disabled={busyId === profile.id}
                      onclick={() => void submitRename(profile.id)}
                    >
                      Save
                    </button>
                    <button
                      type="button"
                      class="ctrl-btn"
                      disabled={busyId === profile.id}
                      onclick={() => cancelRename(profile.id)}
                    >
                      Cancel
                    </button>
                  {:else}
                    <button
                      type="button"
                      class="ctrl-btn"
                      disabled={busyId === profile.id}
                      onclick={() => startRename(profile)}
                    >
                      Rename
                    </button>
                    <button
                      type="button"
                      class="ctrl-btn"
                      disabled={busyId === profile.id}
                      onclick={() => void handleDuplicate(profile.id)}
                    >
                      Duplicate
                    </button>
                    <button
                      type="button"
                      class="trash-btn"
                      aria-label="Delete {profile.name}"
                      title="Delete"
                      disabled={busyId === profile.id}
                      onclick={() => {
                        clearRowError(profile.id);
                        renamingId = null;
                        confirmDeleteId = profile.id;
                      }}
                    >
                      <Icon name="trash" size={14} />
                    </button>
                  {/if}
                </div>
              {/if}

              {#if rowErrors[profile.id]}
                <div class="row-error" role="alert">{rowErrors[profile.id]}</div>
              {/if}
            </div>
          {/each}
        </div>
      {/if}
    </section>
  </div>
</section>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }

  .page-head {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .page-title {
    margin: 0;
    font-size: 20px;
    font-weight: 700;
    color: var(--ink);
  }

  .page-intro {
    margin: 0;
    font-size: 13px;
    color: var(--muted);
  }

  .sections {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .card {
    background: var(--panel);
    border: 1px solid var(--rule);
    border-radius: 6px;
    padding: 16px 20px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .card h2 {
    margin: 0;
  }

  .empty-copy {
    margin: 0;
    font-size: 13px;
    color: var(--muted);
  }

  .prof-list {
    display: flex;
    flex-direction: column;
  }

  .prof-row {
    display: grid;
    grid-template-columns: 1fr 140px 180px 236px;
    column-gap: 16px;
    row-gap: 8px;
    align-items: center;
    padding: 12px 0;
    border-top: 1px solid var(--rule);
  }

  .prof-row:first-child {
    border-top: 0;
    padding-top: 0;
  }

  .prof-row:last-child {
    padding-bottom: 0;
  }

  .prof-name-cell {
    min-width: 0;
  }

  .prof-name {
    font-size: 15px;
    font-weight: 600;
    line-height: 1.25;
    color: var(--ink);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .rename-input {
    width: 100%;
    max-width: 260px;
    height: 28px;
    padding: 0 8px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    color: var(--ink);
    font-size: 14px;
    font-weight: 600;
  }

  .rename-input:focus {
    border-color: var(--silver);
  }

  .mini-curve {
    width: 120px;
    height: 32px;
    background: var(--sidebar);
    border: 1px solid var(--rule);
    border-radius: 6px;
    overflow: hidden;
  }

  .mini-curve svg {
    display: block;
  }

  .used-cell {
    min-width: 0;
  }

  .used-badges {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }

  .used-badge {
    display: inline-flex;
  }

  .not-used {
    font-size: 13px;
    color: var(--muted);
  }

  .actions-cell {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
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
    transition: background-color var(--snap), color var(--snap);
  }

  .ctrl-btn:hover:not(:disabled) {
    background: var(--panel-2);
  }

  .ctrl-btn:disabled {
    color: var(--muted);
    opacity: 0.5;
    cursor: not-allowed;
  }

  .trash-btn {
    width: 28px;
    height: 28px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border: 1px solid var(--rule);
    border-radius: 6px;
    background: var(--sidebar);
    color: var(--muted);
    cursor: pointer;
    padding: 0;
    transition: color var(--snap), background-color var(--snap);
  }

  .trash-btn:hover:not(:disabled) {
    color: var(--error);
    background: var(--panel-2);
  }

  .trash-btn:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }

  .confirm-inline {
    grid-column: 2 / -1;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    flex-wrap: wrap;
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

  .confirm-yes:hover:not(:disabled) {
    background: var(--panel-2);
  }

  .confirm-no {
    color: var(--ink);
  }

  .confirm-no:hover:not(:disabled) {
    background: var(--panel-2);
  }

  .row-error {
    grid-column: 1 / -1;
    font-size: 13px;
    color: var(--error);
    line-height: 1.4;
    overflow-wrap: anywhere;
  }
</style>
