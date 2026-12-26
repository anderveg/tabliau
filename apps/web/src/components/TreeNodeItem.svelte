<script lang="ts">
  import TreeNodeItem from './TreeNodeItem.svelte';
  import type { TreeNode } from '../lib/types';

  interface Props {
    node: TreeNode;
    depth?: number;
    activePath: string | null;
    onSelectPage: (relPath: string) => void;
    onCreateSection: (parentRel: string) => void;
    onCreatePage: (parentRel: string) => void;
    onToggleSync: (node: TreeNode) => void;
    onShareNode: (node: TreeNode) => void;
    onRenameNode: (node: TreeNode) => void;
    onDeleteNode: (node: TreeNode) => void;
    onExportNode: (node: TreeNode) => void;
  }

  let {
    node,
    depth = 0,
    activePath,
    onSelectPage,
    onCreateSection,
    onCreatePage,
    onToggleSync,
    onShareNode,
    onRenameNode,
    onDeleteNode,
    onExportNode,
  }: Props = $props();

  let expanded = $state(true);

  const isActive = $derived(node.kind === 'page' && activePath === node.rel_path);
  const hasChildren = $derived(node.children.length > 0);
  const safeColor = $derived(
    node.color && /^#[0-9a-fA-F]{3,8}$/.test(node.color.trim())
      ? node.color.trim()
      : 'var(--accent)',
  );
</script>

<div class="tree-item">
  <div
    class={['tree-row', isActive && 'active']}
    style={`padding-left: ${10 + depth * 14}px`}
  >
    {#if hasChildren}
      <button
        type="button"
        class="chev"
        aria-expanded={expanded}
        aria-label={expanded ? 'Replier' : 'Déplier'}
        onclick={() => (expanded = !expanded)}
      >
        {expanded ? '▾' : '▸'}
      </button>
    {:else}
      <span class="chev chev-leaf" aria-hidden="true">·</span>
    {/if}

    <button
      type="button"
      class="node-btn"
      aria-expanded={node.kind !== 'page' && hasChildren ? expanded : undefined}
      onclick={() => {
        if (node.kind === 'page') {
          onSelectPage(node.rel_path);
        } else {
          expanded = !expanded;
        }
      }}
    >
      {#if node.kind === 'notebook'}
        <span class="swatch" style={`background: ${safeColor}`}></span>
      {:else}
        <span class="kind-badge" data-kind={node.kind}>
          {#if node.kind === 'section'}S{:else}P{/if}
        </span>
      {/if}
      <span class="node-title">{node.title}</span>
      {#if !node.effective_sync}
        <span class="local-badge" title="Stocké uniquement en local">Local</span>
      {/if}
      {#if (node.shared_with?.length ?? 0) > 0}
        <span class="local-badge" title="Partagé avec d'autres utilisateurs">Partagé</span>
      {/if}
    </button>

    <div class="row-actions">
      {#if node.kind === 'notebook'}
        <button
          type="button"
          class="mini-btn"
          aria-label={`Exporter ${node.title}`}
          title="Exporter ce carnet"
          onclick={() => onExportNode(node)}
        >
          ⤓
        </button>
      {/if}
      {#if node.access !== 'read'}
        {#if node.kind === 'notebook'}
          <button
            type="button"
            class="mini-btn"
            title="Nouvelle section"
            onclick={() => onCreateSection(node.rel_path)}
          >
            +S
          </button>
        {/if}
        <button
          type="button"
          class="mini-btn"
          title={node.kind === 'page' ? 'Nouvelle sous-page' : 'Nouvelle page'}
          onclick={() => onCreatePage(node.rel_path)}
        >
          +P
        </button>
        <button
          type="button"
          class={['mini-btn', !node.effective_sync && 'local-active']}
          aria-label={node.effective_sync ? 'Passer en local uniquement' : 'Activer la synchronisation'}
          title={node.effective_sync ? 'Synchronisé (cliquer pour garder en local)' : 'Local uniquement (cliquer pour synchroniser)'}
          onclick={() => onToggleSync(node)}
        >
          {node.effective_sync ? '☁' : '⊘'}
        </button>
        <button
          type="button"
          class={['mini-btn', (node.shared_with?.length ?? 0) > 0 && 'local-active']}
          aria-label={`Partager ${node.title}`}
          title="Partager"
          onclick={() => onShareNode(node)}
        >
          👥
        </button>
        <button
          type="button"
          class="mini-btn"
          aria-label={`Renommer ${node.title}`}
          title="Renommer"
          onclick={() => onRenameNode(node)}
        >
          ✎
        </button>
        <button
          type="button"
          class="mini-btn danger"
          aria-label={`Supprimer ${node.title}`}
          title="Supprimer"
          onclick={() => onDeleteNode(node)}
        >
          ×
        </button>
      {/if}
    </div>
  </div>

  {#if expanded && hasChildren}
    <div class="tree-children">
      {#each node.children as child (child.rel_path)}
        <TreeNodeItem
          node={child}
          depth={depth + 1}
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

<style>
  .tree-row {
    display: flex;
    align-items: center;
    gap: 0.25rem;
    padding-right: 0.45rem;
    min-height: 32px;
    border-radius: 10px;
    margin: 2px 6px;
    transition: background 120ms ease;
  }

  .tree-row:hover {
    background: var(--accent-soft);
  }

  .tree-row.active {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }

  .chev {
    width: 18px;
    height: 24px;
    border: none;
    background: transparent;
    color: var(--text-muted);
    cursor: pointer;
    padding: 0;
    font-size: 0.72rem;
    flex-shrink: 0;
  }

  .chev-leaf {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: default;
    opacity: 0.45;
  }

  .node-btn {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 0.45rem;
    border: none;
    background: transparent;
    color: inherit;
    cursor: pointer;
    text-align: left;
    padding: 0.25rem 0;
    font-size: 0.86rem;
    font-weight: inherit;
  }

  .swatch {
    width: 8px;
    height: 8px;
    border-radius: 999px;
    flex-shrink: 0;
  }

  .kind-badge {
    font-size: 0.65rem;
    font-weight: 600;
    width: 16px;
    height: 16px;
    border-radius: 5px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex-shrink: 0;
    background: var(--accent-soft);
    color: var(--accent);
  }

  .kind-badge[data-kind='section'] {
    background: transparent;
    border: 1px solid var(--border-subtle);
    color: var(--text-muted);
  }

  .node-title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .row-actions {
    display: flex;
    gap: 0.2rem;
    opacity: 0;
    pointer-events: none;
    transition: opacity 120ms ease;
  }

  .tree-row:hover .row-actions,
  .tree-row:focus-within .row-actions {
    opacity: 1;
    pointer-events: auto;
  }

  @media (hover: none) {
    .row-actions {
      opacity: 1;
      pointer-events: auto;
    }
  }

  .mini-btn {
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-muted);
    font-size: 0.66rem;
    padding: 0.08rem 0.24rem;
    border-radius: 4px;
    cursor: pointer;
  }

  .mini-btn:hover {
    color: var(--text-primary);
    border-color: var(--accent);
  }

  .mini-btn.local-active {
    color: var(--accent);
    border-color: var(--accent);
  }

  .mini-btn.danger:hover {
    color: var(--danger);
    border-color: var(--danger);
  }

  .local-badge {
    font-size: 0.62rem;
    font-weight: 600;
    padding: 0.05rem 0.35rem;
    border-radius: 999px;
    border: 1px solid var(--border-subtle);
    color: var(--text-muted);
    background: var(--bg-canvas);
    flex-shrink: 0;
  }
</style>
