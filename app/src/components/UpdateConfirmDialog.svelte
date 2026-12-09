<script lang="ts">
  interface Props {
    open: boolean;
    version: string | null;
    onCancel: () => void;
    onConfirm: () => void;
  }

  let { open, version, onCancel, onConfirm }: Props = $props();

  let dialogEl: HTMLDialogElement | undefined = $state();
  let confirmed = false;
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
      confirmed = false;
      el.showModal();
      el.querySelector<HTMLElement>('[data-initial-focus]')?.focus();
    } else if (!open && el.open) {
      el.close();
    }
  });

  function handleClose() {
    if (confirmed) {
      onConfirm();
    } else {
      onCancel();
    }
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
  class="confirm-dialog"
  closedby="any"
  aria-labelledby="update-confirm-title"
  aria-describedby="update-confirm-desc"
  onclose={handleClose}
  onpointerdown={handlePointerDown}
  onpointerup={handlePointerUp}
>
  <h1 id="update-confirm-title" class="dialog-title">Restart to update?</h1>
  <p id="update-confirm-desc" class="dialog-copy">
    Listen Together stops for a few seconds while Audio Router installs
    {version ? `version ${version}` : 'the update'}. It turns back on when Audio
    Router reopens.
  </p>
  <div class="dialog-foot">
    <button
      type="button"
      class="outline-btn"
      data-initial-focus
      onclick={() => dialogEl?.close()}
    >
      Cancel
    </button>
    <button
      type="button"
      class="outline-btn"
      onclick={() => {
        confirmed = true;
        dialogEl?.close();
      }}
    >
      Restart to update
    </button>
  </div>
</dialog>

<style>
  .confirm-dialog {
    width: min(440px, calc(100vw - 32px));
    margin: auto;
    padding: 20px 24px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--panel);
    color: var(--ink);
  }

  .confirm-dialog[open] {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }

  .dialog-title {
    margin: 0;
    font-size: 20px;
    font-weight: 700;
    color: var(--ink);
  }

  .dialog-copy {
    margin: 0;
    font-size: 14px;
    line-height: 1.5;
    color: var(--silver);
  }

  .dialog-foot {
    display: flex;
    justify-content: flex-end;
    gap: 12px;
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
