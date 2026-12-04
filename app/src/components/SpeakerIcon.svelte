<script lang="ts">
  interface Props {
    muted: boolean;
  }

  let { muted }: Props = $props();
</script>

{#if muted}
  <svg
    class="icon"
    viewBox="0 0 20 20"
    width="16"
    height="16"
    fill="none"
    stroke="currentColor"
    stroke-width="1.8"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d="M9 4.5L5 8H2.5v4H5l4 3.5V4.5z" />
    <path d="M13 7.5l4 5" />
    <path d="M17 7.5l-4 5" />
  </svg>
{:else}
  <svg
    class="icon"
    viewBox="0 0 20 20"
    width="16"
    height="16"
    fill="none"
    stroke="currentColor"
    stroke-width="1.8"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d="M9 4.5L5 8H2.5v4H5l4 3.5V4.5z" />
    <path d="M12.5 7.2a4 4 0 0 1 0 5.6" />
    <path d="M15 5a7 7 0 0 1 0 10" />
  </svg>
{/if}

<style>
  .icon {
    display: block;
    flex-shrink: 0;
  }
</style>
