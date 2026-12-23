<script lang="ts">
  import BlockFrame from './BlockFrame.svelte';
  import { tabliauApi } from '../lib/api';
  import type { CanvasBlock, PdfBlockData } from '../lib/types';

  interface Props {
    id: string;
    pagePath: string;
    block: CanvasBlock & PdfBlockData;
    zoom: number;
    selected: boolean;
    onSelect: (id: string) => void;
    onMove: (id: string, x: number, y: number) => void;
    onResize: (id: string, w: number, h: number | null) => void;
    onCommit?: () => void;
    onOpenPdf: (src: string, title: string) => void;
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
    onOpenPdf,
    onDelete,
    onStartConnect,
    connectSource = false,
    connectActive = false,
  }: Props = $props();

  let pdfUrl = $state('');
  let thumbSrc = $state<string | null>(null);
  let thumbError = $state(false);

  $effect(() => {
    let cancelled = false;
    pdfUrl = '';
    tabliauApi
      .resolveAssetUrl(pagePath, block.asset)
      .then((url) => {
        if (!cancelled) pdfUrl = url;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  });

  $effect(() => {
    let cancelled = false;
    thumbSrc = null;
    thumbError = false;
    if (block.thumbnail) {
      tabliauApi
        .resolveAssetUrl(pagePath, block.thumbnail)
        .then((url) => {
          if (!cancelled) thumbSrc = url;
        })
        .catch(() => {
          if (!cancelled) thumbError = true;
        });
    }
    return () => {
      cancelled = true;
    };
  });

  function openViewer() {
    if (!pdfUrl) return;
    onOpenPdf(pdfUrl, block.title || 'Document PDF');
  }
</script>

<BlockFrame
  {id}
  x={block.x}
  y={block.y}
  w={block.w}
  h={block.h ?? 320}
  z={block.z}
  {zoom}
  {selected}
  label="pdf"
  resizeMode="both"
  minWidth={220}
  minHeight={180}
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
    {#if pdfUrl}
      <button type="button" title="Ouvrir le PDF" aria-label="Ouvrir le PDF" onclick={openViewer}>⤢</button>
    {/if}
  {/snippet}

  <button
    type="button"
    class="pdf-preview"
    style={`height: ${Math.max(120, (block.h ?? 320) - 44)}px;`}
    onclick={openViewer}
    disabled={!pdfUrl}
  >
    {#if thumbSrc && !thumbError}
      <img src={thumbSrc} alt={block.title || 'Miniature PDF'} draggable="false" loading="lazy" decoding="async" />
    {:else}
      <div class="pdf-fallback">
        <span class="pdf-badge">PDF</span>
        <span class="pdf-hint">Cliquer pour ouvrir</span>
      </div>
    {/if}
  </button>

  <footer class="pdf-footer">
    <span class="pdf-title" title={block.title || block.asset}>{block.title || block.asset}</span>
    {#if block.page_count}
      <span class="pdf-pages">{block.page_count} p.</span>
    {/if}
    {#if pdfUrl}
      <a href={pdfUrl} target="_blank" rel="noopener noreferrer">↗</a>
    {/if}
  </footer>
</BlockFrame>

<style>
  .pdf-preview {
    width: 100%;
    border: none;
    padding: 0;
    background: var(--bg-media);
    display: flex;
    align-items: center;
    justify-content: center;
    overflow: hidden;
    cursor: pointer;
  }

  .pdf-preview img {
    width: 100%;
    height: 100%;
    object-fit: contain;
    display: block;
    background: #ffffff;
  }

  .pdf-fallback {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 0.4rem;
    color: var(--text-muted);
  }

  .pdf-badge {
    font-size: 0.95rem;
    font-weight: 700;
    letter-spacing: 0.08em;
    padding: 0.35rem 0.75rem;
    border-radius: 10px;
    background: var(--accent-soft);
    color: var(--accent);
    border: 1px solid var(--accent);
  }

  .pdf-hint {
    font-size: 0.76rem;
  }

  .pdf-footer {
    display: flex;
    align-items: center;
    gap: 0.45rem;
    padding: 0.42rem 0.65rem;
    border-top: 1px solid var(--border-subtle);
    font-size: 0.78rem;
  }

  .pdf-title {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-primary);
    font-weight: 500;
  }

  .pdf-pages {
    font-size: 0.7rem;
    color: var(--text-muted);
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    border-radius: 999px;
    padding: 0.05rem 0.4rem;
    flex-shrink: 0;
  }

  .pdf-footer a {
    color: var(--accent);
    text-decoration: none;
    flex-shrink: 0;
  }
</style>
