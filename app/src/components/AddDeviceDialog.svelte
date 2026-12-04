<script lang="ts">
  import { deviceKindLabel } from '../lib/format';
  import type { AvailableDevice } from '../lib/types';
  import Icon from './Icon.svelte';

  interface Props {
    open: boolean;
    available: AvailableDevice[];
    onClose: () => void;
    onAdd: (deviceId: string) => void;
  }

  let { open, available, onClose, onAdd }: Props = $props();

  let dialogEl: HTMLDialogElement | undefined = $state();
  let pressedOutside = false;

  function isOutsideDialog(e: PointerEvent, el: HTMLDialogElement): boolean {
    const r = el.getBoundingClientRect();
    return (
      e.clientX < r.left ||
      e.clientX > r.right ||
      e.clientY < r.top ||
      e.clientY > r.bottom
    );
  }

  $effect(() => {
    const el = dialogEl;
    if (!el) return;
    if (open && !el.open) {
      el.showModal();
      const focusTarget = el.querySelector<HTMLElement>('[data-initial-focus]');
      focusTarget?.focus();
    } else if (!open && el.open) {
      el.close();
    }
  });

  function handleClose() {
    if (dialogEl) {
      dialogEl.returnValue = '';
    }
    onClose();
  }

  function handlePointerDown(e: PointerEvent) {
    if (!dialogEl || 'closedBy' in HTMLDialogElement.prototype) return;
    pressedOutside = isOutsideDialog(e, dialogEl);
  }

  function handlePointerUp(e: PointerEvent) {
    if (!dialogEl || 'closedBy' in HTMLDialogElement.prototype) return;
    if (pressedOutside && isOutsideDialog(e, dialogEl)) {
      dialogEl.close();
    }
    pressedOutside = false;
  }
</script>

<dialog
  bind:this={dialogEl}
  class="add-dialog"
  closedby="any"
  aria-labelledby="add-device-title"
  onclose={handleClose}
  onpointerdown={handlePointerDown}
  onpointerup={handlePointerUp}
>
  <div class="dialog-head">
    <h1 id="add-device-title" class="dialog-title">Add a device</h1>
    <button
      type="button"
      class="close-btn"
      aria-label="Close"
      onclick={() => dialogEl?.close()}
    >
      <Icon name="close" size={14} />
    </button>
  </div>

  {#if available.length > 0}
    <ul class="avail-list">
      {#each available as dev, idx (dev.id)}
        <li>
          <button
            type="button"
            class="avail-btn"
            data-initial-focus={idx === 0 ? '' : undefined}
            onclick={() => {
              onAdd(dev.id);
              dialogEl?.close();
            }}
          >
            <span class="avail-name">{dev.name}</span>
            <span class="avail-kind">{deviceKindLabel(dev.kind)}</span>
          </button>
        </li>
      {/each}
    </ul>
  {:else}
    <p class="empty-msg">No other outputs are connected.</p>
  {/if}

  <p class="dialog-note">
    Your devices are remembered even when they are disconnected.
  </p>

  <div class="dialog-foot">
    <button
      type="button"
      class="outline-btn"
      data-initial-focus={available.length === 0 ? '' : undefined}
      onclick={() => dialogEl?.close()}
    >
      Close
    </button>
  </div>
</dialog>

<style>
  .add-dialog {
    width: min(480px, calc(100vw - 32px));
    max-height: calc(100dvh - 48px);
    margin: auto;
    padding: 20px 24px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--panel);
    color: var(--ink);
  }

  .add-dialog[open] {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }

  .dialog-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }

  .dialog-title {
    margin: 0;
    font-size: 20px;
    font-weight: 700;
    color: var(--ink);
  }

  .close-btn {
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

  .close-btn:hover {
    background: var(--panel-2);
    color: var(--ink);
  }

  .avail-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
    overflow-y: auto;
    max-height: 300px;
  }

  .avail-btn {
    width: 100%;
    padding: 12px 14px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    color: var(--ink);
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    text-align: left;
    cursor: pointer;
    transition: background-color var(--snap), border-color var(--snap);
  }

  .avail-btn:hover {
    background: var(--panel-2);
    border-color: var(--silver);
  }

  .avail-name {
    font-size: 15px;
    font-weight: 600;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .avail-kind {
    font-size: 13px;
    color: var(--muted);
    flex-shrink: 0;
  }

  .empty-msg {
    margin: 0;
    padding: 16px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--sidebar);
    color: var(--muted);
    font-size: 14px;
  }

  .dialog-note {
    margin: 0;
    font-size: 13px;
    color: var(--muted);
  }

  .dialog-foot {
    display: flex;
    justify-content: flex-end;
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
    transition: background-color var(--snap);
  }

  .outline-btn:hover {
    background: var(--panel-2);
  }
</style>
