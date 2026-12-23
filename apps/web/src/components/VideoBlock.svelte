<script lang="ts">
  import BlockFrame from './BlockFrame.svelte';
  import { tabliauApi } from '../lib/api';
  import type { CanvasBlock, VideoBlockData } from '../lib/types';

  interface Props {
    id: string;
    pagePath: string;
    block: CanvasBlock & VideoBlockData;
    zoom: number;
    selected: boolean;
    onSelect: (id: string) => void;
    onMove: (id: string, x: number, y: number) => void;
    onResize: (id: string, w: number, h: number | null) => void;
    onCommit?: () => void;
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
    onDelete,
    onStartConnect,
    connectSource = false,
    connectActive = false,
  }: Props = $props();

  let localSrc = $state<string | null>(null);
  let thumbSrc = $state<string | null>(null);
  let playingRemote = $state(false);
  let offlineNotice = $state(false);

  $effect(() => {
    let cancelled = false;
    localSrc = null;
    if (block.source === 'local' && block.asset) {
      tabliauApi.resolveAssetUrl(pagePath, block.asset).then((u) => {
        if (!cancelled) localSrc = u;
      }).catch(() => {});
    }
    return () => { cancelled = true; };
  });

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

  function handlePlayRemote() {
    if (typeof navigator !== 'undefined' && navigator.onLine === false) {
      offlineNotice = true;
      return;
    }
    offlineNotice = false;
    playingRemote = true;
  }
</script>

<BlockFrame
  {id}
  x={block.x}
  y={block.y}
  w={block.w}
  h={block.h ?? 270}
  z={block.z}
  {zoom}
  {selected}
  label={`vidéo · ${block.source === 'local' ? 'locale' : block.provider || 'web'}`}
  resizeMode="both"
  minWidth={280}
  minHeight={160}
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
    {#if playingRemote}
      <button type="button" title="Fermer le lecteur" onclick={() => (playingRemote = false)}>■</button>
    {/if}
  {/snippet}

  <div class="video-stage" style={`height: ${block.h ?? 270}px;`}>
    {#if block.source === 'local'}
      {#if localSrc}
        <!-- svelte-ignore a11y_media_has_caption -->
        <video src={localSrc} controls preload="metadata"></video>
      {:else}
        <div class="video-placeholder">Chargement de la vidéo locale…</div>
      {/if}
    {:else if playingRemote && block.embed_url}
      {#if block.provider === 'direct'}
        <!-- svelte-ignore a11y_media_has_caption -->
        <video src={block.embed_url} controls preload="metadata"></video>
      {:else}
        <iframe
          src={block.embed_url}
          title={block.title || 'Lecteur vidéo Tabliau'}
          allow="accelerometer; autoplay; clipboard-write; encrypted-media; gyroscope; picture-in-picture; web-share"
          allowfullscreen
          referrerpolicy="strict-origin-when-cross-origin"
          sandbox="allow-scripts allow-same-origin allow-presentation allow-popups"
        ></iframe>
      {/if}
    {:else}
      <div class="facade">
        {#if thumbSrc}
          <img class="facade-thumb" src={thumbSrc} alt={block.title || 'Miniature vidéo'} draggable="false" loading="lazy" decoding="async" />
        {/if}
        <div class="facade-overlay">
          <button type="button" class="play-btn" onclick={handlePlayRemote} disabled={!block.embed_url}>
            ▶ Lire
          </button>
          {#if offlineNotice}
            <span class="offline-msg">Hors-ligne — lecture distante indisponible</span>
          {/if}
        </div>
      </div>
    {/if}
  </div>

  <footer class="video-footer">
    <span class="video-title">{block.title || block.url || block.asset || 'Vidéo'}</span>
    {#if block.url}
      <a href={block.url} target="_blank" rel="noopener noreferrer">Ouvrir ↗</a>
    {/if}
  </footer>
</BlockFrame>

<style>
  .video-stage {
    width: 100%;
    background: #07090d;
    position: relative;
  }

  .video-stage video,
  .video-stage iframe {
    width: 100%;
    height: 100%;
    border: none;
    display: block;
  }

  .video-placeholder {
    height: 100%;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--text-muted);
    font-size: 0.82rem;
  }

  .facade {
    position: relative;
    width: 100%;
    height: 100%;
    overflow: hidden;
  }

  .facade-thumb {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
    filter: brightness(0.75);
  }

  .facade-overlay {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 0.5rem;
    background: radial-gradient(circle, rgba(0, 0, 0, 0.25), rgba(0, 0, 0, 0.55));
  }

  .play-btn {
    border: 1px solid rgba(255, 255, 255, 0.25);
    background: rgba(15, 17, 23, 0.86);
    color: #ffffff;
    font-size: 0.92rem;
    font-weight: 600;
    padding: 0.5rem 1.15rem;
    border-radius: 999px;
    cursor: pointer;
    transition: transform 120ms ease, border-color 120ms ease;
  }

  .play-btn:hover:not(:disabled) {
    transform: scale(1.04);
    border-color: var(--accent);
  }

  .play-btn:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }

  .offline-msg {
    font-size: 0.75rem;
    color: #ffffff;
    background: rgba(14, 20, 16, 0.85);
    padding: 0.24rem 0.65rem;
    border-radius: 8px;
  }

  .video-footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
    padding: 0.4rem 0.65rem;
    border-top: 1px solid var(--border-subtle);
    font-size: 0.78rem;
  }

  .video-title {
    color: var(--text-primary);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .video-footer a {
    color: var(--accent);
    text-decoration: none;
    flex-shrink: 0;
  }
</style>
