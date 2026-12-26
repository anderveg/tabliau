<script lang="ts">
  import type { Snippet } from 'svelte';

  interface Props {
    id: string;
    x: number;
    y: number;
    w: number;
    h?: number | null;
    z: number;
    zoom: number;
    selected: boolean;
    label: string;
    resizeMode?: 'width' | 'both';
    minWidth?: number;
    minHeight?: number;
    onSelect: (id: string) => void;
    onMove: (id: string, x: number, y: number) => void;
    onResize: (id: string, w: number, h: number | null) => void;
    onCommit?: () => void;
    onDelete: (id: string) => void;
    onStartConnect?: (id: string) => void;
    connectSource?: boolean;
    connectActive?: boolean;
    headerActions?: Snippet;
    children: Snippet;
  }

  let {
    id,
    x,
    y,
    w,
    h = null,
    z,
    zoom,
    selected,
    label,
    resizeMode = 'width',
    minWidth = 220,
    minHeight = 120,
    onSelect,
    onMove,
    onResize,
    onCommit,
    onDelete,
    onStartConnect,
    connectSource = false,
    connectActive = false,
    headerActions,
    children,
  }: Props = $props();

  let activeDragCleanup: (() => void) | null = null;

  $effect(() => {
    return () => {
      activeDragCleanup?.();
      activeDragCleanup = null;
    };
  });

  function bindDrag(onStep: (dx: number, dy: number) => void) {
    return (event: PointerEvent) => {
      if (event.button !== 0) return;
      event.stopPropagation();
      onSelect(id);
      const sx = event.clientX;
      const sy = event.clientY;
      let moved = false;
      let rafId: number | null = null;
      let lastDx = 0;
      let lastDy = 0;

      const flushFrame = () => {
        rafId = null;
        onStep(lastDx, lastDy);
      };

      const onMoveEv = (ev: PointerEvent) => {
        lastDx = (ev.clientX - sx) / zoom;
        lastDy = (ev.clientY - sy) / zoom;
        if (lastDx !== 0 || lastDy !== 0) moved = true;
        if (rafId === null) rafId = requestAnimationFrame(flushFrame);
      };

      const cleanup = () => {
        if (rafId !== null) cancelAnimationFrame(rafId);
        rafId = null;
        window.removeEventListener('pointermove', onMoveEv);
        window.removeEventListener('pointerup', onUp);
        window.removeEventListener('pointercancel', onUp);
        activeDragCleanup = null;
      };

      const onUp = () => {
        if (rafId !== null) {
          cancelAnimationFrame(rafId);
          rafId = null;
          onStep(lastDx, lastDy);
        }
        cleanup();
        if (moved) onCommit?.();
      };

      activeDragCleanup?.();
      activeDragCleanup = cleanup;
      window.addEventListener('pointermove', onMoveEv);
      window.addEventListener('pointerup', onUp);
      window.addEventListener('pointercancel', onUp);
    };
  }

  function handleResizeKeydown(event: KeyboardEvent) {
    const step = event.shiftKey ? 32 : 16;
    let nextW = w;
    let nextH = h ?? 240;
    if (event.key === 'ArrowLeft') {
      nextW = Math.max(200, w - step);
    } else if (event.key === 'ArrowRight') {
      nextW = Math.min(1800, w + step);
    } else if (resizeMode === 'both' && event.key === 'ArrowUp') {
      nextH = Math.max(120, nextH - step);
    } else if (resizeMode === 'both' && event.key === 'ArrowDown') {
      nextH = Math.min(1800, nextH + step);
    } else {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    onResize(id, nextW, resizeMode === 'both' ? nextH : null);
    onCommit?.();
  }

  function startDrag(event: PointerEvent) {
    const origX = x;
    const origY = y;
    bindDrag((dx, dy) => onMove(id, Math.round(origX + dx), Math.round(origY + dy)))(event);
  }

  function startResize(event: PointerEvent) {
    const origW = w;
    const origH = h ?? 250;
    bindDrag((dx, dy) => {
      const nextW = Math.max(minWidth, Math.round(origW + dx));
      const nextH = resizeMode === 'both' ? Math.max(minHeight, Math.round(origH + dy)) : h;
      onResize(id, nextW, nextH);
    })(event);
  }
</script>

<article
  class={[
    'tabliau-block',
    selected && 'selected',
    connectSource && 'connect-source',
    connectActive && !connectSource && 'connect-target',
  ]}
  data-block-id={id}
  style={`transform: translate(${x}px, ${y}px); width: ${w}px; z-index: ${z};`}
  onpointerdown={(e) => {
    e.stopPropagation();
    onSelect(id);
  }}
>
  <header class="block-handle" role="group" aria-label={`Déplacer ${label}`} onpointerdown={startDrag}>
    <span class="handle-label">{label}</span>
    <div class="handle-actions" role="group" aria-label={`Actions ${label}`} onpointerdown={(e) => e.stopPropagation()}>
      {#if headerActions}
        {@render headerActions()}
      {/if}
      {#if onStartConnect}
        <button
          type="button"
          class={['connect-btn', connectSource && 'active']}
          aria-label="Relier par une flèche"
          title="Relier par une flèche"
          onclick={() => onStartConnect(id)}
        >
          ↗
        </button>
      {/if}
      <button type="button" class="del-btn" title="Supprimer le bloc" onclick={() => onDelete(id)}>×</button>
    </div>
  </header>

  {@render children()}

  <div
    class={resizeMode === 'both' ? 'resize-corner' : 'resize-edge'}
    role="slider"
    tabindex="0"
    aria-valuemin={200}
    aria-valuemax={1800}
    aria-valuenow={Math.round(w)}
    aria-orientation={resizeMode === 'both' ? undefined : 'vertical'}
    aria-label={`Redimensionner ${label}`}
    onpointerdown={startResize}
    onkeydown={handleResizeKeydown}
  ></div>
</article>

<style>
  .tabliau-block {
    position: absolute;
    top: 0;
    left: 0;
    background: var(--bg-surface);
    border: 1px solid var(--border-subtle);
    border-radius: 16px;
    box-shadow: var(--shadow-card);
    transition: border-color 120ms ease, box-shadow 120ms ease;
  }

  .tabliau-block.selected {
    border: 2px solid var(--accent);
  }

  .tabliau-block.connect-source {
    border: 2px dashed var(--accent);
    box-shadow: 0 0 0 4px var(--accent-soft), var(--shadow-card);
  }

  .tabliau-block.connect-target {
    cursor: crosshair;
  }

  .tabliau-block.connect-target:hover {
    border-color: var(--accent);
  }

  .connect-btn.active {
    background: var(--accent-soft) !important;
    color: var(--accent) !important;
  }

  .block-handle {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.4rem;
    padding: 0.42rem 0.75rem;
    min-height: 32px;
    border-bottom: 1px solid var(--border-subtle);
    background: transparent;
    cursor: grab;
    user-select: none;
    touch-action: none;
    border-radius: 16px 16px 0 0;
  }

  .block-handle:active {
    cursor: grabbing;
  }

  .handle-label {
    font-size: 0.7rem;
    font-weight: 600;
    color: var(--text-muted);
    text-transform: uppercase;
    letter-spacing: 0.05em;
  }

  .handle-actions {
    display: flex;
    align-items: center;
    gap: 0.3rem;
  }

  .handle-actions :global(button) {
    border: none;
    background: transparent;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 0.88rem;
    padding: 0.1rem 0.28rem;
    border-radius: 6px;
  }

  .handle-actions :global(button:hover) {
    color: var(--text-primary);
    background: var(--accent-soft);
  }

  .del-btn:hover {
    color: var(--danger) !important;
  }

  .resize-edge {
    position: absolute;
    top: 28px;
    right: -4px;
    bottom: 6px;
    width: 8px;
    cursor: ew-resize;
    touch-action: none;
  }

  .resize-corner {
    position: absolute;
    right: 2px;
    bottom: 2px;
    width: 12px;
    height: 12px;
    cursor: nwse-resize;
    touch-action: none;
    border-right: 2px solid var(--text-muted);
    border-bottom: 2px solid var(--text-muted);
    opacity: 0.5;
  }

  @media (pointer: coarse) {
    .resize-edge {
      width: 18px;
      right: -9px;
    }

    .resize-corner {
      width: 24px;
      height: 24px;
    }
  }
</style>
