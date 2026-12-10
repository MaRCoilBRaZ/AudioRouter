<script lang="ts">
  import AddDeviceDialog from './components/AddDeviceDialog.svelte';
  import Deck from './components/Deck.svelte';
  import DeviceRow from './components/DeviceRow.svelte';
  import Icon from './components/Icon.svelte';
  import Notices from './components/Notices.svelte';
  import SettingsView from './components/SettingsView.svelte';
  import Sidebar, { type PageId } from './components/Sidebar.svelte';
  import SoundProfilesView from './components/SoundProfilesView.svelte';
  import UpdateConfirmDialog from './components/UpdateConfirmDialog.svelte';
  import UpdateNotice from './components/UpdateNotice.svelte';
  import { api } from './lib/api';
  import { EXTERNAL_URLS, formatError } from './lib/format';
  import { getMockInitialUiOptions } from './lib/mock';
  import type { AppInfo, RouterState, SoundSettings, UpdateView } from './lib/types';

  const EMPTY_STATE: RouterState = {
    phase: 'off',
    cable: 'ready',
    streaming: 0,
    included: 0,
    master: { volumePct: 0, db: null, muted: false, available: false },
    metronome: false,
    devices: [],
    available: [],
    notices: [],
    guardCommsMic: true,
    hideCableWhenOff: true,
    profiles: [],
  };

  const mockUi = api.isMock
    ? getMockInitialUiOptions()
    : {
        view: 'home' as PageId,
        dialogAdd: false,
        dialogUpdate: false,
        soundDeviceIndex: null as number | null,
      };

  let activePage = $state<PageId>(mockUi.view);
  let routerState = $state<RouterState>(EMPTY_STATE);
  let soundOpenId = $state<string | null>(null);
  let appliedInitialSound = false;
  let info = $state<AppInfo | null>(null);
  let startupError = $state<string | null>(null);
  let commandError = $state<string | null>(null);
  let addDialogOpen = $state(mockUi.dialogAdd);
  let liveAnnouncement = $state('');
  let update = $state<UpdateView | null>(null);
  let updateConfirmOpen = $state(mockUi.dialogUpdate);
  /** Update version the user dismissed with "Remind me later" (until Audio Router restarts). */
  let updateLaterVersion = $state<string | null>(null);

  function listenTogetherActive(): boolean {
    return routerState.phase === 'on' || routerState.phase === 'starting';
  }

  /** "Restart to update" from the Home line, Settings or the tray menu. */
  function requestUpdateInstall() {
    if (update?.status !== 'ready') return;
    if (listenTogetherActive()) {
      updateConfirmOpen = true;
    } else {
      void runAction(() => api.installUpdate(false));
    }
  }

  let errorTimer: number | null = null;
  let lastAnnouncedSummary = '';

  function showCommandError(err: unknown) {
    commandError = formatError(err);
    if (errorTimer !== null) {
      window.clearTimeout(errorTimer);
    }
    errorTimer = window.setTimeout(() => {
      errorTimer = null;
      commandError = null;
    }, 6000);
  }

  function dismissCommandError() {
    if (errorTimer !== null) {
      window.clearTimeout(errorTimer);
      errorTimer = null;
    }
    commandError = null;
  }

  function updateLiveSummary(next: RouterState) {
    let summary: string;
    if (next.cable === 'missing') {
      summary = 'VB-CABLE is not installed';
    } else if (next.phase === 'on') {
      summary = `Listen Together on, streaming ${next.streaming} of ${next.included}`;
    } else if (next.phase === 'starting') {
      summary = 'Listen Together starting';
    } else if (next.phase === 'stopping') {
      summary = 'Listen Together stopping';
    } else {
      summary = 'Listen Together off';
    }
    if (summary !== lastAnnouncedSummary) {
      lastAnnouncedSummary = summary;
      liveAnnouncement = summary;
    }
  }

  function applyState(next: RouterState) {
    routerState = next;
    if (!appliedInitialSound && mockUi.soundDeviceIndex !== null) {
      appliedInitialSound = true;
      const target = next.devices[mockUi.soundDeviceIndex];
      if (target) {
        soundOpenId = target.id;
      }
    } else if (soundOpenId !== null && !next.devices.some((d) => d.id === soundOpenId)) {
      soundOpenId = null;
    }
    updateLiveSummary(next);
  }

  async function handleDeviceSoundChange(id: string, settings: SoundSettings) {
    try {
      await api.setDeviceSound(id, settings);
    } catch (err) {
      showCommandError(err);
    }
  }

  async function runAction(op: () => Promise<void>) {
    try {
      await op();
    } catch (err) {
      showCommandError(err);
    }
  }

  $effect(() => {
    const unlisten = api.onState((next) => {
      startupError = null;
      applyState(next);
    });

    void api
      .getState()
      .then((initial) => {
        startupError = null;
        applyState(initial);
      })
      .catch((err) => {
        startupError = formatError(err);
      });

    void api
      .appInfo()
      .then((res) => {
        info = res;
      })
      .catch(() => {
        // Non-fatal; fallback version remains visible in Settings.
      });

    const unlistenUpdate = api.onUpdateState((next) => {
      update = next;
    });
    const unlistenUpdateRequest = api.onUpdateInstallRequest(() => {
      requestUpdateInstall();
    });
    void api
      .getUpdateState()
      .then((initial) => {
        update = initial;
      })
      .catch(() => {
        // Non-fatal; Settings shows "Loading…" for updates.
      });

    return () => {
      unlisten();
      unlistenUpdate();
      unlistenUpdateRequest();
      if (errorTimer !== null) {
        window.clearTimeout(errorTimer);
        errorTimer = null;
      }
    };
  });
</script>

<div class="app-shell">
  <Sidebar
    {activePage}
    cable={routerState.cable}
    onNavigate={(page) => {
      activePage = page;
    }}
  />

  <main class="main-area">
    <div class="main-inner">
      <div class="visually-hidden" aria-live="polite" aria-atomic="true">
        {liveAnnouncement}
      </div>

      {#if activePage === 'home'}
        <h1 class="visually-hidden">Listen Together</h1>

        <div class="home-top">
          <Deck
            phase={routerState.phase}
            cable={routerState.cable}
            streaming={routerState.streaming}
            included={routerState.included}
            devices={routerState.devices}
            master={routerState.master}
            onToggleEnabled={(nextOn) => runAction(() => api.setEnabled(nextOn))}
            onMasterVolume={(pct) => runAction(() => api.setMasterVolume(pct))}
            onMasterMuted={(muted) => runAction(() => api.setMasterMuted(muted))}
            onOpenUrl={(url) => runAction(() => api.openExternalUrl(url))}
          />

          {#if startupError}
            <div class="error-bar" role="alert">
              <span class="error-dot" aria-hidden="true"></span>
              <span class="error-text">{startupError}</span>
            </div>
          {/if}

          {#if commandError}
            <div class="error-bar" role="alert">
              <span class="error-dot" aria-hidden="true"></span>
              <span class="error-text">{commandError}</span>
              <button
                type="button"
                class="error-close"
                aria-label="Dismiss error"
                onclick={dismissCommandError}
              >
                <Icon name="close" size={14} />
              </button>
            </div>
          {/if}

          <Notices
            notices={routerState.notices}
            devices={routerState.devices}
            onDismiss={(id) => runAction(() => api.dismissNotice(id))}
            onAction={(deviceId) =>
              runAction(() => api.setWindowsDefault(deviceId))}
          />

          <UpdateNotice
            view={update}
            laterVersion={updateLaterVersion}
            onInstall={requestUpdateInstall}
            onDownload={() => runAction(() => api.openExternalUrl(EXTERNAL_URLS.releases))}
            onLater={(version) => {
              updateLaterVersion = version;
            }}
            onDismissUpdated={() => runAction(() => api.dismissUpdateNotice())}
          />
        </div>

        {#if routerState.devices.length === 0}
          <section class="empty-panel" aria-label="No saved devices">
            <p class="empty-copy">
              Add the headphones and speakers you want to play together. Audio
              Router remembers them.
            </p>
            <button
              type="button"
              class="outline-btn"
              onclick={() => {
                addDialogOpen = true;
              }}
            >
              Add device
            </button>
          </section>
        {:else}
          <section class="devices-board" aria-label="Output devices">
            <div class="cols" aria-hidden="true">
              <span class="silk">JACK</span>
              <span class="silk">DEVICE</span>
              <span class="silk">VOLUME</span>
              <span class="silk">OFFSET</span>
              <span></span>
              <span class="silk col-on">ON</span>
              <span></span>
            </div>

            <div class="rows">
              {#each routerState.devices as device, index (device.id)}
                <DeviceRow
                  {device}
                  {index}
                  profiles={routerState.profiles}
                  phase={routerState.phase}
                  soundOpen={soundOpenId === device.id}
                  onToggleSound={() => {
                    soundOpenId = soundOpenId === device.id ? null : device.id;
                  }}
                  onSoundChange={handleDeviceSoundChange}
                  onApplyProfile={(id, profileId) =>
                    api.applySoundProfile(id, profileId)}
                  onRevertSound={(id) => api.revertDeviceSound(id)}
                  onResetSound={(id) => api.resetDeviceSound(id)}
                  onSaveToProfile={(id) => api.saveDeviceSoundToProfile(id)}
                  onSaveAsProfile={(id, name) =>
                    api.saveDeviceSoundAsProfile(id, name)}
                  onVolume={(id, pct) =>
                    runAction(() => api.setDeviceVolume(id, pct))}
                  onMuted={(id, muted) =>
                    runAction(() => api.setDeviceMuted(id, muted))}
                  onOffset={(id, offsetMs) =>
                    runAction(() => api.setDeviceOffset(id, offsetMs))}
                  onIncluded={(id, included) =>
                    runAction(() => api.setDeviceIncluded(id, included))}
                  onTest={(id) => runAction(() => api.testDevice(id))}
                  onRemove={(id) => runAction(() => api.removeDevice(id))}
                />
              {/each}
            </div>
          </section>
        {/if}

        <footer class="home-footer">
          <div class="footer-note">
            {#if routerState.phase !== 'on'}
              <span>Turn Listen Together on to play the test tone</span>
            {/if}
          </div>
          <div class="footer-actions">
            <button
              type="button"
              class="outline-btn"
              class:active-tone={routerState.metronome}
              disabled={routerState.phase !== 'on'}
              onclick={() =>
                runAction(() => api.setMetronome(!routerState.metronome))}
            >
              {routerState.metronome ? 'Stop Test Tone' : 'Play Test Tone'}
            </button>
            {#if routerState.devices.length > 0}
              <button
                type="button"
                class="outline-btn"
                onclick={() => {
                  addDialogOpen = true;
                }}
              >
                Add device
              </button>
            {/if}
          </div>
        </footer>
      {:else if activePage === 'profiles'}
        <div class="page-scroll">
          <SoundProfilesView
            profiles={routerState.profiles}
            devices={routerState.devices}
            onRenameProfile={(id, name) => api.renameSoundProfile(id, name)}
            onDuplicateProfile={(id) => api.duplicateSoundProfile(id)}
            onDeleteProfile={(id) => api.deleteSoundProfile(id)}
          />
        </div>
      {:else}
        <div class="page-scroll">
          <SettingsView
            cable={routerState.cable}
            guardCommsMic={routerState.guardCommsMic}
            hideCableWhenOff={routerState.hideCableWhenOff}
            onHideCableWhenOff={(on) => runAction(() => api.setHideCableWhenOff(on))}
            onGuardCommsMic={(on) => runAction(() => api.setGuardCommsMic(on))}
            {info}
            onOpenConfigDir={() => runAction(() => api.openConfigDir())}
            onOpenUrl={(url) => runAction(() => api.openExternalUrl(url))}
            {update}
            onCheckUpdates={() =>
              runAction(async () => {
                await api.checkForUpdates();
              })}
            onInstallUpdate={requestUpdateInstall}
            onAutoUpdateCheck={(on) => runAction(() => api.setAutoUpdateCheck(on))}
          />
        </div>
      {/if}
    </div>
  </main>
</div>

<AddDeviceDialog
  open={addDialogOpen}
  available={routerState.available}
  onClose={() => {
    addDialogOpen = false;
  }}
  onAdd={(id) => runAction(() => api.addDevice(id))}
/>

<UpdateConfirmDialog
  open={updateConfirmOpen}
  version={update?.version ?? null}
  onCancel={() => {
    updateConfirmOpen = false;
  }}
  onConfirm={() => {
    updateConfirmOpen = false;
    void runAction(() => api.installUpdate(true));
  }}
/>

<style>
  .app-shell {
    display: flex;
    height: 100dvh;
    min-height: 0;
    overflow: hidden;
    background: var(--bg);
  }

  .main-area {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    padding: 20px 24px;
  }

  .main-inner {
    width: 100%;
    max-width: 1120px;
    margin-inline: auto;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }

  .home-top {
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .page-scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
  }

  .error-bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 12px;
    border-radius: 6px;
    border: 1px solid var(--error);
    background: var(--sidebar);
    color: var(--ink);
    font-size: 13px;
  }

  .error-dot {
    width: 8px;
    height: 8px;
    border-radius: 999px;
    background: var(--error);
    flex: 0 0 8px;
  }

  .error-text {
    flex: 1;
    min-width: 0;
  }

  .error-close {
    width: 24px;
    height: 24px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border-radius: 6px;
    border: 0;
    background: transparent;
    color: var(--muted);
    cursor: pointer;
    padding: 0;
  }

  .error-close:hover {
    color: var(--ink);
    background: var(--panel-2);
  }

  .empty-panel {
    background: var(--panel);
    border: 1px solid var(--rule);
    border-radius: 6px;
    padding: 32px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 16px;
    text-align: center;
  }

  .empty-copy {
    margin: 0;
    max-width: 440px;
    font-size: 14px;
    color: var(--silver);
  }

  .devices-board {
    --device-cols: 44px minmax(0, 1fr) 236px 126px 132px 42px 28px;
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overflow-x: hidden;
    overscroll-behavior: contain;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .cols {
    position: sticky;
    top: 0;
    z-index: 1;
    background: var(--bg);
    display: grid;
    grid-template-columns: var(--device-cols);
    column-gap: 10px;
    align-items: center;
    padding: 2px 16px 4px;
    flex-shrink: 0;
  }

  .col-on {
    text-align: center;
  }

  .rows {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .home-footer {
    flex-shrink: 0;
    margin-top: auto;
    padding-top: 4px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
  }

  .footer-note {
    font-size: 13px;
    color: var(--muted);
  }

  .footer-actions {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-shrink: 0;
  }

  .outline-btn {
    height: 36px;
    padding: 0 16px;
    border-radius: 6px;
    border: 1px solid var(--silver);
    background: transparent;
    color: var(--ink);
    font-size: 14px;
    font-weight: 600;
    cursor: pointer;
    transition: background-color var(--snap), border-color var(--snap), color var(--snap);
  }

  .outline-btn:hover:not(:disabled) {
    background: var(--panel-2);
  }

  .outline-btn:disabled {
    border-color: var(--rule);
    color: var(--muted);
    cursor: not-allowed;
  }

  .outline-btn.active-tone {
    border-color: var(--on);
    color: var(--on);
  }

  @media (max-width: 999px) {
    .main-area {
      padding: 16px;
    }

    .devices-board {
      --device-cols: 44px minmax(0, 1fr) 180px 114px 120px 40px 28px;
    }

    .cols {
      column-gap: 6px;
      padding: 2px 12px 4px;
    }
  }
</style>
