<script lang="ts">
  import TreeNodeItem from './TreeNodeItem.svelte';
  import { tabliauApi } from '../lib/api';
  import type { SearchHit, TreeNode } from '../lib/types';

  interface Props {
    tree: TreeNode[];
    activePath: string | null;
    collapsed: boolean;
    mobileOpen?: boolean;
    onToggleCollapse: () => void;
    onCloseMobile?: () => void;
    onSelectPage: (relPath: string) => void;
    onCreateNotebook: () => void;
    onCreateSection: (parentRel: string) => void;
    onCreatePage: (parentRel: string) => void;
    onToggleSync: (node: TreeNode) => void;
    onShareNode: (node: TreeNode) => void;
    onRenameNode: (node: TreeNode) => void;
    onDeleteNode: (node: TreeNode) => void;
    onExportNode: (node: TreeNode) => void;
  }

  let {
    tree,
    activePath,
    collapsed,
    mobileOpen = false,
    onToggleCollapse,
    onCloseMobile,
    onSelectPage,
    onCreateNotebook,
    onCreateSection,
    onCreatePage,
    onToggleSync,
    onShareNode,
    onRenameNode,
    onDeleteNode,
    onExportNode,
  }: Props = $props();

  let query = $state('');
  let hits = $state<SearchHit[]>([]);
  let searching = $state(false);
  let searchError = $state<string | null>(null);
  let searchTimer: ReturnType<typeof setTimeout> | undefined;
  let searchAbort: AbortController | undefined;
  let searchSeq = 0;

  $effect(() => {
    const q = query.trim();
    clearTimeout(searchTimer);
    searchAbort?.abort();
    searchAbort = undefined;

    if (!q) {
      searchSeq++;
      hits = [];
      searching = false;
      searchError = null;
      return;
    }

    const seq = ++searchSeq;
    searching = true;
    searchError = null;
    searchTimer = setTimeout(async () => {
      const controller = new AbortController();
      searchAbort = controller;
      try {
        const res = await tabliauApi.searchPages(q, 25, controller.signal);
        if (seq === searchSeq) hits = res;
      } catch (err) {
        if (err instanceof DOMException && err.name === 'AbortError') return;
        if (seq === searchSeq) {
          hits = [];
          searchError = err instanceof Error ? err.message : String(err);
        }
      } finally {
        if (seq === searchSeq) searching = false;
      }
    }, 180);

    return () => {
      clearTimeout(searchTimer);
      searchAbort?.abort();
    };
  });
</script>

{#if mobileOpen}
  <div
    class="drawer-backdrop"
    role="presentation"
    onclick={() => onCloseMobile?.()}
  ></div>
{/if}

{#if collapsed && !mobileOpen}
  <aside class="sidebar-collapsed">
    <button
      type="button"
      class="icon-btn"
      title="Ouvrir la barre latérale"
      onclick={onToggleCollapse}
    >
      ☰
    </button>
  </aside>
{:else}
  <aside class={['sidebar', mobileOpen && 'mobile-open']}>
    <div class="sidebar-header">
      <div class="brand">
        <span class="brand-badge">T</span>
        <strong>Tabliau</strong>
      </div>
      <div class="header-actions">
        <button
          type="button"
          class="icon-btn"
          title="Nouveau carnet"
          onclick={onCreateNotebook}
        >
          + Carnet
        </button>
        <button
          type="button"
          class="icon-btn desktop-only"
          title="Replier la barre"
          onclick={onToggleCollapse}
        >
          ⟨
        </button>
        {#if mobileOpen}
          <button
            type="button"
            class="icon-btn mobile-only"
            title="Fermer"
            onclick={() => onCloseMobile?.()}
          >
            ×
          </button>
        {/if}
      </div>
    </div>

    <div class="search-box">
      <input
        type="search"
        aria-label="Rechercher dans les notes"
        placeholder="Rechercher (FTS5)…"
        bind:value={query}
      />
    </div>

    <div class="sidebar-body">
      {#if query.trim()}
        <div class="section-label">
          {searching ? 'Recherche…' : `${hits.length} résultat(s)`}
        </div>
        {#if searchError}
          <p class="empty-hint">{searchError}</p>
        {:else if hits.length === 0 && !searching}
          <p class="empty-hint">Aucune page trouvée.</p>
        {:else}
          <div class="hits-list">
            {#each hits as hit (hit.rel_path)}
              <button
                type="button"
                class={['hit-item', activePath === hit.rel_path && 'active']}
                onclick={() => onSelectPage(hit.rel_path)}
              >
                <span class="hit-title">{hit.title || hit.rel_path}</span>
                {#if hit.snippet}
                  <span class="hit-snippet">{hit.snippet}</span>
                {/if}
              </button>
            {/each}
          </div>
        {/if}
      {:else if tree.length === 0}
        <p class="empty-hint">Coffre vide. Créez un carnet pour commencer.</p>
      {:else}
        <div class="tree-list">
          {#each tree as node (node.rel_path)}
            <TreeNodeItem
              {node}
              {activePath}
              {onSelectPage}
              {onCreateSection}
              {onCreatePage}
              {onToggleSync}
              {onShareNode}
              {onRenameNode}
              {onDeleteNode}
              {onExportNode}
            />
          {/each}
        </div>
      {/if}
    </div>
  </aside>
{/if}

<style>
  .drawer-backdrop {
    display: none;
  }

  .sidebar {
    width: 268px;
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg-sidebar);
    border-right: 1px solid var(--border-subtle);
    height: 100%;
    user-select: none;
  }

  .sidebar-collapsed {
    width: 44px;
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    padding-top: 0.65rem;
    background: var(--bg-sidebar);
    border-right: 1px solid var(--border-subtle);
  }

  .sidebar-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0.8rem 0.85rem;
    border-bottom: 1px solid var(--border-subtle);
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    font-size: 1rem;
  }

  .brand-badge {
    width: 22px;
    height: 22px;
    border-radius: 7px;
    background: var(--accent);
    color: var(--accent-fg);
    font-size: 0.78rem;
    font-weight: 700;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .header-actions {
    display: flex;
    align-items: center;
    gap: 0.35rem;
  }

  .mobile-only {
    display: none;
  }

  .icon-btn {
    border: 1px solid var(--border-subtle);
    background: var(--bg-surface);
    color: var(--text-primary);
    border-radius: 9px;
    padding: 0.28rem 0.55rem;
    font-size: 0.76rem;
    cursor: pointer;
  }

  .icon-btn:hover {
    border-color: var(--accent);
  }

  .search-box {
    padding: 0.65rem 0.8rem;
    border-bottom: 1px solid var(--border-subtle);
  }

  .search-box input {
    width: 100%;
    background: var(--bg-surface);
    color: var(--text-primary);
    border: 1px solid var(--border-subtle);
    border-radius: 10px;
    padding: 0.45rem 0.7rem;
    font-size: 0.84rem;
    outline: none;
  }

  .search-box input:focus {
    border-color: var(--accent);
  }

  .sidebar-body {
    flex: 1;
    overflow-y: auto;
    padding: 0.5rem 0;
  }

  .section-label {
    font-size: 0.72rem;
    color: var(--text-muted);
    padding: 0.25rem 0.85rem 0.4rem;
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }

  .empty-hint {
    font-size: 0.82rem;
    color: var(--text-muted);
    padding: 0.5rem 0.9rem;
    margin: 0;
  }

  .hits-list {
    display: flex;
    flex-direction: column;
    gap: 0.2rem;
    padding: 0 0.45rem;
  }

  .hit-item {
    display: flex;
    flex-direction: column;
    gap: 0.15rem;
    text-align: left;
    border: none;
    background: transparent;
    color: var(--text-primary);
    padding: 0.45rem 0.6rem;
    border-radius: 10px;
    cursor: pointer;
  }

  .hit-item:hover,
  .hit-item.active {
    background: var(--accent-soft);
  }

  .hit-item.active .hit-title {
    color: var(--accent);
  }

  .hit-title {
    font-size: 0.84rem;
    font-weight: 500;
  }

  .hit-snippet {
    font-size: 0.74rem;
    color: var(--text-muted);
    overflow: hidden;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
  }

  @media (max-width: 768px) {
    .drawer-backdrop {
      display: block;
      position: fixed;
      inset: 0;
      z-index: 90;
      background: rgba(14, 20, 16, 0.45);
    }

    .sidebar-collapsed {
      display: none;
    }

    .sidebar {
      position: fixed;
      inset: 0 auto 0 0;
      z-index: 100;
      width: min(82vw, 300px);
      transform: translateX(-100%);
      transition: transform 200ms ease;
      box-shadow: var(--shadow-card);
      padding-top: env(safe-area-inset-top);
      padding-bottom: env(safe-area-inset-bottom);
    }

    .sidebar.mobile-open {
      transform: translateX(0);
    }

    .desktop-only {
      display: none;
    }

    .mobile-only {
      display: inline-flex;
    }
  }
</style>
