<script lang="ts">
  import { EXTERNAL_URLS } from '../lib/format';
  import type { AppInfo, CableStatus, UpdateView } from '../lib/types';

  interface Props {
    cable: CableStatus;
    guardCommsMic: boolean;
    onGuardCommsMic: (on: boolean) => void;
    hideCableWhenOff: boolean;
    onHideCableWhenOff: (on: boolean) => void;
    info: AppInfo | null;
    onOpenConfigDir: () => void;
    onOpenUrl: (url: string) => void;
    update: UpdateView | null;
    onCheckUpdates: () => void;
    onInstallUpdate: () => void;
    onAutoUpdateCheck: (on: boolean) => void;
  }

  let {
    cable,
    guardCommsMic,
    onGuardCommsMic,
    hideCableWhenOff,
    onHideCableWhenOff,
    info,
    onOpenConfigDir,
    onOpenUrl,
    update,
    onCheckUpdates,
    onInstallUpdate,
    onAutoUpdateCheck,
  }: Props = $props();

  function updateStatusText(v: UpdateView): string {
    const version = v.version ?? '';
    switch (v.status) {
      case 'checking':
        return 'Checking for updates…';
      case 'downloading':
        return v.downloadedPct !== null
          ? `Downloading version ${version}… ${Math.round(v.downloadedPct)}%`
          : `Downloading version ${version}…`;
      case 'ready':
        return `Version ${version} is ready to install.`;
      case 'available':
        return `Version ${version} is available.`;
      case 'installing':
        return `Installing version ${version}…`;
      case 'upToDate':
        return 'Audio Router is up to date.';
      case 'error':
        return v.error ?? 'Could not check for updates.';
      case 'idle':
      default:
        return 'Not checked yet.';
    }
  }

  function formatCheckedAt(ms: number): string {
    const d = new Date(ms);
    const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false });
    if (d.toDateString() === new Date().toDateString()) {
      return `today at ${time}`;
    }
    return `${d.toLocaleDateString([], { day: 'numeric', month: 'short' })} at ${time}`;
  }

  const updateBusy = $derived(
    update?.status === 'checking' ||
      update?.status === 'downloading' ||
      update?.status === 'installing',
  );
</script>

<section class="page" aria-labelledby="settings-title">
  <h1 id="settings-title" class="page-title">Settings</h1>

  <div class="sections">
    <section class="card" aria-labelledby="sec-cable">
      <h2 id="sec-cable" class="silk">VB-CABLE</h2>
      <div class="row-between">
        <div class="status-line">
          <span
            class="dot"
            class:ready={cable === 'ready'}
            class:missing={cable === 'missing'}
            aria-hidden="true"
          ></span>
          <span>{cable === 'ready' ? 'Ready' : 'Missing'}</span>
        </div>
        <button
          type="button"
          class="outline-btn"
          onclick={() => onOpenUrl(EXTERNAL_URLS.vbCable)}
        >
          Get VB-CABLE
        </button>
      </div>
      <div class="row-between">
        <p class="body-copy setting-copy" id="cable-hide-desc">
          Turn off CABLE Input and CABLE Output while Listen Together is off, so
          Windows and your apps don't list them and Windows can't pick them as
          the default output. They come back when you turn Listen Together on.
          Turn this off if you use VB-CABLE with other apps.
        </p>
        <label class="sw-label">
          <input
            type="checkbox"
            {...({ switch: '' } as Record<string, unknown>)}
            role="switch"
            aria-checked={hideCableWhenOff}
            checked={hideCableWhenOff}
            aria-label="Hide VB-CABLE while Listen Together is off"
            aria-describedby="cable-hide-desc"
            onchange={(e) => onHideCableWhenOff((e.currentTarget as HTMLInputElement).checked)}
          />
        </label>
      </div>
    </section>

    <section class="card" aria-labelledby="sec-windows">
      <h2 id="sec-windows" class="silk">Windows output</h2>
      <p class="body-copy">
        While Listen Together is on, Windows plays into CABLE Input and Audio
        Router sends that sound to your devices. When you turn it off, your
        previous output comes back.
      </p>
    </section>

    <section class="card" aria-labelledby="sec-mic">
      <h2 id="sec-mic" class="silk">Microphone</h2>
      <div class="row-between">
        <p class="body-copy setting-copy" id="mic-guard-desc">
          When Bluetooth headphones connect, Windows often makes their headset
          microphone the communications microphone, which drops the headphones
          to call quality in chat apps. Switch it back to your previous
          microphone automatically.
        </p>
        <label class="sw-label">
          <input
            type="checkbox"
            {...({ switch: '' } as Record<string, unknown>)}
            role="switch"
            aria-checked={guardCommsMic}
            checked={guardCommsMic}
            aria-label="Keep my communications microphone"
            aria-describedby="mic-guard-desc"
            onchange={(e) => onGuardCommsMic((e.currentTarget as HTMLInputElement).checked)}
          />
        </label>
      </div>
    </section>

    <section class="card" aria-labelledby="sec-updates">
      <h2 id="sec-updates" class="silk">Updates</h2>
      <div class="row-between">
        <div class="update-status" aria-live="polite">
          <div class="status-line">
            {#if update?.status === 'error'}
              <span class="dot missing" aria-hidden="true"></span>
            {/if}
            <span class:status-error={update?.status === 'error'}>
              {update ? updateStatusText(update) : 'Loading…'}
            </span>
          </div>
          {#if update?.status === 'error' && update.errorDetail}
            <div class="status-sub status-detail">{update.errorDetail}</div>
          {/if}
          {#if update?.lastCheckedUnixMs && !updateBusy}
            <div class="status-sub">Last checked {formatCheckedAt(update.lastCheckedUnixMs)}</div>
          {/if}
        </div>
        {#if update?.status === 'ready' && update.canInstall}
          <button type="button" class="outline-btn" onclick={onInstallUpdate}>
            Restart to update
          </button>
        {:else if update?.status === 'available' && !update.canInstall}
          <button
            type="button"
            class="outline-btn"
            onclick={() => onOpenUrl(EXTERNAL_URLS.releases)}
          >
            Download
          </button>
        {:else}
          <button
            type="button"
            class="outline-btn"
            disabled={!update || updateBusy}
            onclick={onCheckUpdates}
          >
            Check now
          </button>
        {/if}
      </div>
      <div class="row-between">
        <p class="body-copy setting-copy" id="update-auto-desc">
          {#if update && !update.canInstall}
            This is the portable copy, so it can't update itself. Audio Router
            tells you when a new version is out; install it from the release page
            to get updates automatically.
          {:else}
            Look for a new version on GitHub when Audio Router starts and once a
            day, and download it in the background. It installs only when you
            choose Restart to update.
          {/if}
        </p>
        <label class="sw-label">
          <input
            type="checkbox"
            {...({ switch: '' } as Record<string, unknown>)}
            role="switch"
            aria-checked={update?.autoCheck ?? true}
            checked={update?.autoCheck ?? true}
            disabled={!update}
            aria-label="Check for updates automatically"
            aria-describedby="update-auto-desc"
            onchange={(e) => onAutoUpdateCheck((e.currentTarget as HTMLInputElement).checked)}
          />
        </label>
      </div>
    </section>

    <section class="card" aria-labelledby="sec-data">
      <h2 id="sec-data" class="silk">Data folder</h2>
      <div class="row-between">
        <code class="path-box">{info?.configDir ?? 'Loading…'}</code>
        <button type="button" class="outline-btn" onclick={onOpenConfigDir}>
          Open folder
        </button>
      </div>
    </section>

    <section class="card" aria-labelledby="sec-about">
      <h2 id="sec-about" class="silk">About</h2>
      <div class="about-body">
        <div class="about-line">Version {info?.version ?? '0.1.0'}</div>
        <div class="about-note">Free software under GPL-3.0</div>
        <div>
          <button
            type="button"
            class="outline-btn"
            onclick={() => onOpenUrl(EXTERNAL_URLS.github)}
          >
            GitHub repository
          </button>
        </div>
      </div>
    </section>
  </div>
</section>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }

  .page-title {
    margin: 0;
    font-size: 20px;
    font-weight: 700;
    color: var(--ink);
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

  .row-between {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    flex-wrap: wrap;
  }

  .status-line {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 14px;
    font-weight: 600;
    color: var(--ink);
  }

  .dot {
    width: 8px;
    height: 8px;
    border-radius: 999px;
  }

  .dot.ready {
    background: var(--on);
  }

  .dot.missing {
    background: var(--error);
  }

  .body-copy {
    margin: 0;
    font-size: 14px;
    color: var(--silver);
    line-height: 1.5;
  }

  .setting-copy {
    flex: 1;
    min-width: 0;
    max-width: 60ch;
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

  .path-box {
    flex: 1;
    min-width: 0;
    padding: 8px 12px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    color: var(--silver);
    font-family: inherit;
    font-size: 13px;
    overflow-wrap: anywhere;
  }

  .about-body {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .about-line {
    font-size: 14px;
    font-weight: 600;
    color: var(--ink);
  }

  .about-note {
    font-size: 13px;
    color: var(--muted);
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
    flex-shrink: 0;
    transition: background-color var(--snap);
  }

  .outline-btn:hover:not(:disabled) {
    background: var(--panel-2);
  }

  .outline-btn:disabled {
    border-color: var(--rule);
    color: var(--muted);
    cursor: not-allowed;
  }

  .update-status {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .update-status .status-line {
    align-items: baseline;
  }

  .update-status .dot {
    flex: 0 0 8px;
    align-self: center;
  }

  .status-error {
    color: var(--ink);
    overflow-wrap: anywhere;
  }

  .status-sub {
    font-size: 13px;
    color: var(--muted);
  }

  .status-detail {
    overflow-wrap: anywhere;
    user-select: text;
  }

  .sw-label input[type='checkbox']:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }
</style>
