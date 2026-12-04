<script lang="ts">
  import type { CableStatus } from '../lib/types';

  export type PageId = 'home' | 'profiles' | 'settings';

  interface Props {
    activePage: PageId;
    cable: CableStatus;
    onNavigate: (page: PageId) => void;
  }

  let { activePage, cable, onNavigate }: Props = $props();

  const items: { id: PageId; label: string }[] = [
    { id: 'home', label: 'Home' },
    { id: 'profiles', label: 'Sound Profiles' },
    { id: 'settings', label: 'Settings' },
  ];
</script>

<aside class="sidebar">
  <div class="top">
    <div class="brand">Audio Router</div>
    <nav aria-label="Primary">
      <ul class="nav-list">
        {#each items as item (item.id)}
          <li>
            <button
              type="button"
              class="nav-btn"
              class:active={activePage === item.id}
              aria-current={activePage === item.id ? 'page' : undefined}
              onclick={() => onNavigate(item.id)}
            >
              {item.label}
            </button>
          </li>
        {/each}
      </ul>
    </nav>
  </div>

  <div class="vbc-status">
    <span
      class="vbc-dot"
      class:ready={cable === 'ready'}
      class:missing={cable === 'missing'}
      aria-hidden="true"
    ></span>
    <span>{cable === 'ready' ? 'VB-CABLE ready' : 'VB-CABLE missing'}</span>
  </div>
</aside>

<style>
  .sidebar {
    width: 200px;
    flex: 0 0 200px;
    background: var(--sidebar);
    border-right: 1px solid var(--rule);
    padding: 24px 16px;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    gap: 16px;
  }

  .brand {
    margin: 0 0 24px;
    font-size: 15px;
    font-weight: 700;
    letter-spacing: 0.04em;
    color: var(--ink);
  }

  .nav-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .nav-btn {
    width: 100%;
    text-align: left;
    padding: 10px 12px;
    border-radius: 6px;
    font-size: 14px;
    font-weight: 600;
    color: var(--muted);
    background: transparent;
    border: 1px solid transparent;
    cursor: pointer;
    transition: background-color var(--snap), color var(--snap), border-color var(--snap);
  }

  .nav-btn:hover {
    color: var(--ink);
    background: var(--panel-2);
  }

  .nav-btn.active {
    background: var(--panel);
    color: var(--ink);
    border-color: var(--rule);
  }

  .vbc-status {
    padding: 10px 12px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    background: var(--bg);
    font-size: 13px;
    color: var(--silver);
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .vbc-dot {
    width: 8px;
    height: 8px;
    border-radius: 999px;
    flex: 0 0 8px;
  }

  .vbc-dot.ready {
    background: var(--on);
  }

  .vbc-dot.missing {
    background: var(--error);
  }
</style>
