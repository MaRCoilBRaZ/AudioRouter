<script lang="ts">
  import type { UpdateView } from '../lib/types';
  import Icon from './Icon.svelte';

  interface Props {
    view: UpdateView | null;
    /** Version the user chose to be reminded about later (this session only). */
    laterVersion: string | null;
    onInstall: () => void;
    onDownload: () => void;
    onLater: (version: string) => void;
    onDismissUpdated: () => void;
  }

  let { view, laterVersion, onInstall, onDownload, onLater, onDismissUpdated }: Props =
    $props();

  type Line = {
    message: string;
    action: 'install' | 'download' | null;
    dismiss: 'later' | 'updated' | null;
  };

  const line = $derived.by((): Line | null => {
    if (!view) return null;
    const version = view.version ?? '';
    if (view.status === 'installing') {
      return { message: `Installing Audio Router ${version}…`, action: null, dismiss: null };
    }
    if (view.status === 'ready' && view.version !== laterVersion) {
      return {
        message: `Audio Router ${version} is ready to install.`,
        action: 'install',
        dismiss: 'later',
      };
    }
    if (view.status === 'available' && !view.canInstall && view.version !== laterVersion) {
      return {
        message: `Audio Router ${version} is available.`,
        action: 'download',
        dismiss: 'later',
      };
    }
    if (view.updatedTo) {
      return {
        message: `Audio Router was updated to ${view.updatedTo}.`,
        action: null,
        dismiss: 'updated',
      };
    }
    return null;
  });
</script>

{#if line}
  <section class="update-line" aria-label="Update">
    <div class="left">
      <span class="dot" aria-hidden="true"></span>
      <span class="msg">{line.message}</span>
    </div>
    <div class="right">
      {#if line.action === 'install'}
        <button type="button" class="line-action" onclick={onInstall}>
          Restart to update
        </button>
      {:else if line.action === 'download'}
        <button type="button" class="line-action" onclick={onDownload}>Download</button>
      {/if}
      {#if line.dismiss}
        <button
          type="button"
          class="dismiss-btn"
          aria-label={line.dismiss === 'later' ? 'Remind me later' : 'Dismiss'}
          title={line.dismiss === 'later' ? 'Remind me later' : undefined}
          onclick={() =>
            line?.dismiss === 'later' && view?.version
              ? onLater(view.version)
              : onDismissUpdated()}
        >
          <Icon name="close" size={14} />
        </button>
      {/if}
    </div>
  </section>
{/if}

<style>
  .update-line {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 8px 12px;
    background: var(--sidebar);
    border: 1px solid var(--rule);
    border-radius: 6px;
    font-size: 13px;
    color: var(--silver);
  }

  .left {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    flex: 1;
  }

  .dot {
    width: 8px;
    height: 8px;
    border-radius: 999px;
    flex: 0 0 8px;
    background: var(--silver);
  }

  .msg {
    min-width: 0;
    line-height: 1.35;
  }

  .right {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-shrink: 0;
  }

  .line-action {
    height: 28px;
    padding: 0 10px;
    display: inline-flex;
    align-items: center;
    border-radius: 6px;
    border: 1px solid var(--silver);
    background: var(--panel);
    color: var(--ink);
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
    transition: background-color var(--snap);
  }

  .line-action:hover {
    background: var(--panel-2);
  }

  .dismiss-btn {
    width: 24px;
    height: 24px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border-radius: 6px;
    border: 1px solid transparent;
    background: transparent;
    color: var(--muted);
    cursor: pointer;
    padding: 0;
    transition: color var(--snap), background-color var(--snap);
  }

  .dismiss-btn:hover {
    color: var(--ink);
    background: var(--panel-2);
  }
</style>
