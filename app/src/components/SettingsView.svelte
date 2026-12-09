<script lang="ts">
  import { EXTERNAL_URLS } from '../lib/format';
  import type { AppInfo, CableStatus } from '../lib/types';

  interface Props {
    cable: CableStatus;
    guardCommsMic: boolean;
    onGuardCommsMic: (on: boolean) => void;
    hideCableWhenOff: boolean;
    onHideCableWhenOff: (on: boolean) => void;
    info: AppInfo | null;
    onOpenConfigDir: () => void;
    onOpenUrl: (url: string) => void;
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
  }: Props = $props();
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

  .outline-btn:hover {
    background: var(--panel-2);
  }
</style>
