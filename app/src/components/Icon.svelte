<script lang="ts">
  interface Props {
    name: 'close' | 'minus' | 'plus' | 'trash' | 'eq';
    size?: number;
  }

  let { name, size = 15 }: Props = $props();
</script>

<svg
  class="icon"
  viewBox="0 0 16 16"
  width={size}
  height={size}
  fill="none"
  stroke="currentColor"
  stroke-width="1.75"
  stroke-linecap="round"
  stroke-linejoin="round"
  aria-hidden="true"
>
  {#if name === 'close'}
    <path d="M4 4l8 8" />
    <path d="M12 4l-8 8" />
  {:else if name === 'minus'}
    <path d="M3.5 8h9" />
  {:else if name === 'plus'}
    <path d="M8 3.5v9" />
    <path d="M3.5 8h9" />
  {:else if name === 'eq'}
    <path d="M3.5 2.5v11" />
    <path d="M2 5.5h3" />
    <path d="M8 2.5v11" />
    <path d="M6.5 10.5h3" />
    <path d="M12.5 2.5v11" />
    <path d="M11 6.5h3" />
  {:else}
    <path d="M2.5 4h11" />
    <path d="M6 4V2.5h4V4" />
    <path d="M4 4l.7 9.5h6.6L12 4" />
  {/if}
</svg>

<style>
  .icon {
    display: block;
    flex-shrink: 0;
  }
</style>
