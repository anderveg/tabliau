<script lang="ts">
  import BlockFrame from './BlockFrame.svelte';
  import { tabliauApi } from '../lib/api';
  import type { BookmarkBlockData, CanvasBlock } from '../lib/types';

  interface Props {
    id: string;
    pagePath: string;
    block: CanvasBlock & BookmarkBlockData;
    zoom: number;
    selected: boolean;
    onSelect: (id: string) => void;
    onMove: (id: string, x: number, y: number) => void;
    onResizeWidth: (id: string, w: number) => void;
    onCommit?: () => void;
    onRefresh: (id: string, url: string) => Promise<void>;
    onDelete: (id: string) => void;
    onStartConnect?: (id: string) => void;
    connectSource?: boolean;
    connectActive?: boolean;
  }

  let {
    id,
    pagePath,
    block,
    zoom,
    selected,
    onSelect,
    onMove,
    onResizeWidth,
    onCommit,
    onRefresh,
    onDelete,
    onStartConnect,
    connectSource = false,
    connectActive = false,
  }: Props = $props();

  let thumbSrc = $state<string | null>(null);
  let favSrc = $state<string | null>(null);
  let refreshing = $state(false);

  $effect(() => {
    let cancelled = false;
    thumbSrc = null;
    if (block.thumbnail) {
      tabliauApi.resolveAssetUrl(pagePath, block.thumbnail).then((u) => {
        if (!cancelled) thumbSrc = u;
      }).catch(() => {});
    }
    return () => { cancelled = true; };
  });

  $effect(() => {
    let cancelled = false;
    favSrc = null;
    if (block.favicon) {
      tabliauApi.resolveAssetUrl(pagePath, block.favicon).then((u) => {
        if (!cancelled) favSrc = u;
      }).catch(() => {});
    }
    return () => { cancelled = true; };
  });

  async function handleRefresh() {
    if (refreshing) return;
    refreshing = true;
    try {
      await onRefresh(id, block.url);
    } finally {
      refreshing = false;
    }
  }
</script>

<BlockFrame
  {id}
  x={block.x}
  y={block.y}
  w={block.w}
  z={block.z}
  {zoom}
  {selected}
  label="lien"
  resizeMode="width"
  minWidth={260}
  {onSelect}
  {onMove}
  onResize={(bid, w) => onResizeWidth(bid, w)}
  {onCommit}
  {onDelete}
  {onStartConnect}
  {connectSource}
  {connectActive}
>
  {#snippet headerActions()}
    <button type="button" title="Actualiser les métadonnées" disabled={refreshing} onclick={handleRefresh}>
      {refreshing ? '…' : '↻'}
    </button>
  {/snippet}

  <a class="card-link" href={block.url} target="_blank" rel="noopener noreferrer">
    {#if thumbSrc}
      <div class="thumb-wrap">
        <img src={thumbSrc} alt={block.title || block.url} draggable="false" loading="lazy" decoding="async" />
      </div>
    {/if}
    <div class="card-body">
      <div class="site-row">
        {#if favSrc}
          <img class="favicon" src={favSrc} alt="" draggable="false" loading="lazy" decoding="async" />
        {/if}
        <span class="site-name">{block.site_name || block.url}</span>
      </div>
      <div class="card-title">{block.title || block.url}</div>
      {#if block.description}
        <p class="card-desc">{block.description}</p>
      {/if}
    </div>
  </a>
</BlockFrame>

<style>
  .card-link {
    display: block;
    text-decoration: none;
    color: inherit;
    overflow: hidden;
    border-radius: 0 0 16px 16px;
  }

  .card-link:hover .card-title {
    color: var(--accent);
  }

  .thumb-wrap {
    width: 100%;
    max-height: 180px;
    overflow: hidden;
    background: var(--bg-media);
    border-bottom: 1px solid var(--border-subtle);
  }

  .thumb-wrap img {
    display: block;
    width: 100%;
    height: 100%;
    max-height: 180px;
    object-fit: cover;
  }

  .card-body {
    padding: 0.7rem 0.85rem;
    display: flex;
    flex-direction: column;
    gap: 0.32rem;
  }

  .site-row {
    display: flex;
    align-items: center;
    gap: 0.4rem;
  }

  .favicon {
    width: 14px;
    height: 14px;
    border-radius: 3px;
    object-fit: contain;
  }

  .site-name {
    font-size: 0.72rem;
    color: var(--text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .card-title {
    font-size: 0.92rem;
    font-weight: 600;
    line-height: 1.35;
    transition: color 120ms ease;
  }

  .card-desc {
    margin: 0;
    font-size: 0.8rem;
    color: var(--text-muted);
    line-height: 1.4;
    overflow: hidden;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
  }
</style>
