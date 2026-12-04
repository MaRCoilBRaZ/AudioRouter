<script lang="ts">
  import { jackColor, jackLetter } from '../lib/format';

  interface Props {
    index: number;
    size?: 'xs' | 'sm' | 'md';
    disconnected?: boolean;
    error?: boolean;
  }

  let {
    index,
    size = 'md',
    disconnected = false,
    error = false,
  }: Props = $props();

  const letter = $derived(jackLetter(index));
  const color = $derived(jackColor(index));
</script>

<span
  class="jack"
  class:xs={size === 'xs'}
  class:sm={size === 'sm'}
  class:dashed={disconnected}
  class:err={error}
  style:color={disconnected ? 'var(--muted)' : color}
  aria-hidden="true"
>
  {letter}
</span>

<style>
  .jack {
    width: 36px;
    height: 36px;
    flex: 0 0 36px;
    border-radius: 999px;
    border: 2px solid var(--silver);
    background: var(--sidebar);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    font-size: 15px;
    font-weight: 700;
    line-height: 1;
    transition: border-color var(--snap), color var(--snap);
  }

  .jack.xs {
    width: 16px;
    height: 16px;
    flex-basis: 16px;
    border-width: 1.5px;
    font-size: 9px;
  }

  .jack.sm {
    width: 18px;
    height: 18px;
    flex-basis: 18px;
    border-width: 1.5px;
    font-size: 10px;
  }

  .jack.dashed {
    border-style: dashed;
    border-color: var(--muted);
  }

  .jack.err {
    border-color: var(--error);
  }
</style>
