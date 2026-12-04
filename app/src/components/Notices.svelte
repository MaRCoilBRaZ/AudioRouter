<script lang="ts">
  import { formatNoticeTime } from '../lib/format';
  import type { DeviceView, Notice, NoticeKind } from '../lib/types';
  import Icon from './Icon.svelte';
  import JackBadge from './JackBadge.svelte';

  interface Props {
    notices: Notice[];
    devices: DeviceView[];
    onDismiss: (id: number) => void;
    onAction: (deviceId: string) => void;
  }

  let { notices, devices, onDismiss, onAction }: Props = $props();

  function dotColor(kind: NoticeKind): string {
    switch (kind) {
      case 'defaultRestored':
        return 'var(--jack-2)';
      case 'recovered':
        return 'var(--on)';
      case 'cableMissing':
      case 'error':
        return 'var(--error)';
      case 'defaultOnCable':
      case 'info':
      default:
        return 'var(--silver)';
    }
  }
</script>

{#if notices.length > 0}
  <section class="notices" aria-label="Status notices">
    {#each notices as notice (notice.id)}
      {@const actionIdx = notice.action
        ? devices.findIndex((d) => d.id === notice.action!.deviceId)
        : -1}
      {@const actionDev = actionIdx >= 0 ? devices[actionIdx] : null}
      {@const devIdx = notice.deviceId
        ? devices.findIndex((d) => d.id === notice.deviceId)
        : -1}
      {@const matchedDev = devIdx >= 0 ? devices[devIdx] : null}
      <div class="notice">
        <div class="notice-left">
          {#if !actionDev && matchedDev}
            <JackBadge
              index={devIdx}
              size="sm"
              disconnected={!matchedDev.connected || matchedDev.status === 'disconnected'}
              error={matchedDev.status === 'error'}
            />
          {:else}
            <span
              class="notice-dot"
              style:background={dotColor(notice.kind)}
              aria-hidden="true"
            ></span>
          {/if}
          <span class="notice-msg">{notice.message}</span>
        </div>

        <div class="notice-right">
          {#if notice.action}
            <button
              type="button"
              class="notice-action"
              onclick={() => notice.action && onAction(notice.action.deviceId)}
            >
              {#if actionDev}
                <JackBadge
                  index={actionIdx}
                  size="xs"
                  disconnected={!actionDev.connected || actionDev.status === 'disconnected'}
                  error={actionDev.status === 'error'}
                />
              {/if}
              <span>{notice.action.label}</span>
            </button>
          {/if}
          <span class="notice-time">{formatNoticeTime(notice.atUnixMs)}</span>
          <button
            type="button"
            class="dismiss-btn"
            aria-label="Dismiss"
            onclick={() => onDismiss(notice.id)}
          >
            <Icon name="close" size={14} />
          </button>
        </div>
      </div>
    {/each}
  </section>
{/if}

<style>
  .notices {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .notice {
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

  .notice-left {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    flex: 1;
  }

  .notice-dot {
    width: 8px;
    height: 8px;
    border-radius: 999px;
    flex: 0 0 8px;
  }

  .notice-msg {
    min-width: 0;
    line-height: 1.35;
  }

  .notice-right {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-shrink: 0;
  }

  .notice-action {
    height: 28px;
    padding: 0 10px;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    border-radius: 6px;
    border: 1px solid var(--silver);
    background: var(--panel);
    color: var(--ink);
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
    transition: background-color var(--snap);
  }

  .notice-action:hover {
    background: var(--panel-2);
  }

  .notice-time {
    color: var(--muted);
    font-size: 13px;
    font-weight: 600;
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
