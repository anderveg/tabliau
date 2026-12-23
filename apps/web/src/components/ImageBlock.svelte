<script lang="ts">
  import BlockFrame from './BlockFrame.svelte';
  import { tabliauApi } from '../lib/api';
  import type { CanvasBlock, ImageBlockData } from '../lib/types';

  interface Props {
    id: string;
    pagePath: string;
    block: CanvasBlock & ImageBlockData;
    zoom: number;
    selected: boolean;
    onSelect: (id: string) => void;
    onMove: (id: string, x: number, y: number) => void;
    onResize: (id: string, w: number, h: number | null) => void;
    onCommit?: () => void;
    onCaptionChange: (id: string, caption: string) => void;
    onOpenLightbox: (src: string, alt: string) => void;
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
    onResize,
    onCommit,
    onCaptionChange,
    onOpenLightbox,
    onDelete,
    onStartConnect,
    connectSource = false,
    connectActive = false,
  }: Props = $props();

  let src = $state('');
  let loadError = $state(false);

  $effect(() => {
    let cancelled = false;
    loadError = false;
    tabliauApi
      .resolveAssetUrl(pagePath, block.asset)
      .then((url) => {
        if (!cancelled) src = url;
      })
      .catch(() => {
        if (!cancelled) loadError = true;
      });
    return () => {
      cancelled = true;
    };
  });
</script>

<BlockFrame
  {id}
  x={block.x}
  y={block.y}
  w={block.w}
  h={block.h ?? 240}
  z={block.z}
  {zoom}
  {selected}
  label="image"
  resizeMode="both"
  minWidth={160}
  minHeight={100}
  {onSelect}
  {onMove}
  {onResize}
  {onCommit}
  {onDelete}
  {onStartConnect}
  {connectSource}
  {connectActive}
>
  {#snippet headerActions()}
    {#if src}
      <button type="button" title="Agrandir" onclick={() => onOpenLightbox(src, block.alt || block.caption || 'Image')}>⤢</button>
    {/if}
  {/snippet}

  <div class="image-frame" style={block.h ? `height: ${block.h}px;` : undefined}>
    {#if loadError}
      <div class="img-fallback">Image introuvable ({block.asset})</div>
    {:else if src}
      <button type="button" class="img-click" onclick={() => onOpenLightbox(src, block.alt || block.caption || 'Image')}>
        <img {src} alt={block.alt || 'Image Tabliau'} draggable="false" loading="lazy" decoding="async" />
      </button>
    {:else}
      <div class="img-fallback">Chargement…</div>
    {/if}
  </div>

  <input
    class="caption-input"
    type="text"
    placeholder="Légende optionnelle…"
    value={block.caption ?? ''}
    oninput={(e) => onCaptionChange(id, (e.currentTarget as HTMLInputElement).value)}
  />
</BlockFrame>

<style>
  .image-frame {
    width: 100%;
    background: var(--bg-media);
    display: flex;
    align-items: center;
    justify-content: center;
    overflow: hidden;
  }

  .img-click {
    border: none;
    background: transparent;
    padding: 0;
    width: 100%;
    height: 100%;
    cursor: zoom-in;
    display: block;
  }

  .img-click img {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }

  .img-fallback {
    padding: 1.5rem;
    font-size: 0.8rem;
    color: var(--text-muted);
  }

  .caption-input {
    width: 100%;
    border: none;
    border-top: 1px solid var(--border-subtle);
    background: transparent;
    color: var(--text-muted);
    padding: 0.35rem 0.6rem;
    font-size: 0.78rem;
    outline: none;
  }

  .caption-input:focus {
    color: var(--text-primary);
  }
</style>
