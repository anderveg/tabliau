<script lang="ts">
  import BookmarkBlock from './BookmarkBlock.svelte';
  import ImageBlock from './ImageBlock.svelte';
  import PdfBlock from './PdfBlock.svelte';
  import VideoBlock from './VideoBlock.svelte';
  import { generateBlockId, generateEdgeId, tabliauApi } from '../lib/api';
  import { renderPdfThumbnail } from '../lib/pdfThumb';
  import type { BlockBarPosition, CanvasBlock, CanvasEdge, PageDoc, Viewport } from '../lib/types';

  type TextBlockComponent = typeof import('./TextBlock.svelte').default;
  let TextBlockComp = $state<TextBlockComponent | null>(null);
  let textBlockLoading = false;
  let textBlockFailed = $state(false);

  function loadTextBlock() {
    if (TextBlockComp || textBlockLoading) return;
    textBlockLoading = true;
    textBlockFailed = false;
    void import('./TextBlock.svelte')
      .then((mod) => {
        TextBlockComp = mod.default;
      })
      .catch(() => {
        textBlockFailed = true;
      })
      .finally(() => {
        textBlockLoading = false;
      });
  }

  interface Props {
    pagePath: string;
    doc: PageDoc;
    blockBarPos?: BlockBarPosition;
    onChangeDoc: (next: PageDoc) => void;
    onOpenLightbox: (src: string, alt: string) => void;
    onOpenPdf: (src: string, title: string) => void;
    onError?: (msg: string) => void;
  }

  let { pagePath, doc, blockBarPos = 'top', onChangeDoc, onOpenLightbox, onOpenPdf, onError }: Props = $props();

  let stageEl: HTMLDivElement | undefined = $state();
  let fileInputEl: HTMLInputElement | undefined = $state();
  let selectedId = $state<string | null>(null);
  let selectedEdgeId = $state<string | null>(null);
  let connectMode = $state(false);
  let connectFromId = $state<string | null>(null);
  let connectCursor = $state<{ x: number; y: number } | null>(null);
  let edgeLabelDialog = $state<{ id: string; label: string } | null>(null);
  let edgeLabelInputEl = $state<HTMLInputElement | undefined>(undefined);
  let spaceHeld = $state(false);
  let panning = $state(false);
  let longPressPanning = $state(false);
  const LOD_ZOOM_THRESHOLD = 0.65;
  let prePlanViewport = $state<Viewport | null>(null);
  let focusBlockId = $state<string | null>(null);
  const selectedBlock = $derived(selectedId ? (doc.canvas.blocks[selectedId] ?? null) : null);
  const focusBlock = $derived(focusBlockId ? (doc.canvas.blocks[focusBlockId] ?? null) : null);
  let urlDialogOpen = $state(false);
  let urlInput = $state('');
  let urlError = $state<string | null>(null);
  let urlLoading = $state(false);
  let urlInputEl = $state<HTMLInputElement | undefined>(undefined);
  const activePointers = new Map<number, { x: number; y: number }>();
  let pinchState: { dist: number; zoom: number; vx: number; vy: number; cx: number; cy: number } | null = null;
  let liveVp = $state<Viewport | null>(null);
  let liveBlock = $state<{ id: string; x?: number; y?: number; w?: number; h?: number | null } | null>(null);
  let measuredSizes = $state<Record<string, { w: number; h: number }>>({});
  let wheelCommitTimer: ReturnType<typeof setTimeout> | undefined;

  $effect(() => {
    if (urlDialogOpen && urlInputEl) urlInputEl.focus();
  });

  $effect(() => {
    if (TextBlockComp || textBlockLoading || textBlockFailed) return;
    const hasText = Object.values(doc.canvas.blocks).some((b) => b.type === 'text');
    if (hasText) {
      loadTextBlock();
    }
  });

  $effect(() => {
    if (edgeLabelDialog && edgeLabelInputEl) edgeLabelInputEl.focus();
  });

  $effect(() => {
    void pagePath;
    liveVp = null;
    liveBlock = null;
    measuredSizes = {};
    selectedEdgeId = null;
    connectMode = false;
    connectFromId = null;
    connectCursor = null;
    edgeLabelDialog = null;
    clearTimeout(wheelCommitTimer);
  });

  $effect(() => {
    if (!stageEl || typeof ResizeObserver === 'undefined') return;
    // Ré-observer dès que la liste des blocs change ou que TextBlockComp se charge
    void Object.keys(doc.canvas.blocks).length;
    void TextBlockComp;
    const ro = new ResizeObserver((entries) => {
      let next: Record<string, { w: number; h: number }> | null = null;
      for (const entry of entries) {
        const el = entry.target as HTMLElement;
        const id = el.dataset.blockId;
        if (!id) continue;
        const w = el.offsetWidth;
        const h = el.offsetHeight;
        if (w <= 0 || h <= 0) continue;
        const prev = measuredSizes[id];
        if (!prev || prev.w !== w || prev.h !== h) {
          if (!next) next = { ...measuredSizes };
          next[id] = { w, h };
        }
      }
      if (next) measuredSizes = next;
    });
    for (const el of stageEl.querySelectorAll<HTMLElement>('[data-block-id]')) {
      ro.observe(el);
    }
    return () => ro.disconnect();
  });

  const viewport = $derived(liveVp ?? doc.canvas.viewport);
  const blockList = $derived(
    Object.entries(doc.canvas.blocks).map(([id, b]) => [id, effectiveBlock(id, b)] as const),
  );
  const blockMap = $derived(Object.fromEntries(blockList) as Record<string, CanvasBlock>);

  interface BlockRect {
    x: number;
    y: number;
    w: number;
    h: number;
  }

  interface EdgeGeom {
    d: string;
    midX: number;
    midY: number;
  }

  function getBlockRect(id: string): BlockRect | null {
    const block = blockMap[id];
    if (!block) return null;
    const measured = measuredSizes[id];
    const w = measured?.w && measured.w > 0 ? measured.w : block.w;
    const h = measured?.h && measured.h > 0 ? measured.h : (block.h ? block.h + 64 : 140);
    return { x: block.x, y: block.y, w, h };
  }

  function blockAnchors(r: BlockRect) {
    return [
      { x: r.x + r.w / 2, y: r.y, nx: 0, ny: -1 },
      { x: r.x + r.w, y: r.y + r.h / 2, nx: 1, ny: 0 },
      { x: r.x + r.w / 2, y: r.y + r.h, nx: 0, ny: 1 },
      { x: r.x, y: r.y + r.h / 2, nx: -1, ny: 0 },
    ];
  }

  function computeEdgePath(from: BlockRect, to: BlockRect): EdgeGeom {
    const fromAnchors = blockAnchors(from);
    const toAnchors = blockAnchors(to);

    let bestA = fromAnchors[1];
    let bestB = toAnchors[3];
    let bestScore = Infinity;

    for (const a of fromAnchors) {
      for (const b of toAnchors) {
        const vx = b.x - a.x;
        const vy = b.y - a.y;
        const dist = Math.hypot(vx, vy);
        const dirA = vx * a.nx + vy * a.ny;
        const dirB = -vx * b.nx - vy * b.ny;
        let penalty = 0;
        if (dirA < -4) penalty += 1000;
        if (dirB < -4) penalty += 1000;
        const score = dist + penalty;
        if (score < bestScore) {
          bestScore = score;
          bestA = a;
          bestB = b;
        }
      }
    }

    const x1 = bestA.x;
    const y1 = bestA.y;
    const x2 = bestB.x + bestB.nx * 4;
    const y2 = bestB.y + bestB.ny * 4;
    const cp = Math.max(40, Math.min(140, Math.hypot(x2 - x1, y2 - y1) * 0.35));
    const c1x = x1 + bestA.nx * cp;
    const c1y = y1 + bestA.ny * cp;
    const c2x = x2 + bestB.nx * cp;
    const c2y = y2 + bestB.ny * cp;

    const midX = Math.round(0.125 * x1 + 0.375 * c1x + 0.375 * c2x + 0.125 * x2);
    const midY = Math.round(0.125 * y1 + 0.375 * c1y + 0.375 * c2y + 0.125 * y2);
    return {
      d: `M ${Math.round(x1)} ${Math.round(y1)} C ${Math.round(c1x)} ${Math.round(c1y)}, ${Math.round(c2x)} ${Math.round(c2y)}, ${Math.round(x2)} ${Math.round(y2)}`,
      midX,
      midY,
    };
  }

  function computeDraftPath(from: BlockRect, cursor: { x: number; y: number }): string {
    return computeEdgePath(from, { x: cursor.x - 1, y: cursor.y - 1, w: 2, h: 2 }).d;
  }

  let edgePathCache = new Map<string, { sig: string; geom: EdgeGeom }>();

  const renderedEdges = $derived.by(() => {
    const out: Array<{ edge: CanvasEdge; geom: EdgeGeom }> = [];
    const nextCache = new Map<string, { sig: string; geom: EdgeGeom }>();
    for (const edge of doc.canvas.edges ?? []) {
      const r1 = getBlockRect(edge.from);
      const r2 = getBlockRect(edge.to);
      if (!r1 || !r2) continue;
      const sig = `${r1.x},${r1.y},${r1.w},${r1.h}|${r2.x},${r2.y},${r2.w},${r2.h}`;
      const hit = edgePathCache.get(edge.id);
      const geom = hit && hit.sig === sig ? hit.geom : computeEdgePath(r1, r2);
      nextCache.set(edge.id, { sig, geom });
      out.push({ edge, geom });
    }
    edgePathCache = nextCache;
    return out;
  });

  const selectedEdge = $derived(
    selectedEdgeId ? (doc.canvas.edges ?? []).find((e) => e.id === selectedEdgeId) ?? null : null,
  );

  const draftPath = $derived.by(() => {
    if (!connectMode || !connectFromId || !connectCursor) return null;
    const r = getBlockRect(connectFromId);
    return r ? computeDraftPath(r, connectCursor) : null;
  });

  function effectiveBlock<T extends CanvasBlock>(id: string, block: T): T {
    if (liveBlock && liveBlock.id === id) {
      const { id: _ignored, ...patch } = liveBlock;
      return { ...block, ...patch };
    }
    return block;
  }

  function commitLiveViewport() {
    clearTimeout(wheelCommitTimer);
    if (!liveVp) return;
    const committed = liveVp;
    liveVp = null;
    updateViewport(committed.x, committed.y, committed.zoom);
  }

  function stageLiveBlock(id: string, patch: { x?: number; y?: number; w?: number; h?: number | null }) {
    liveBlock = liveBlock && liveBlock.id === id ? { ...liveBlock, ...patch } : { id, ...patch };
  }

  function commitLiveBlock() {
    if (!liveBlock) return;
    const { id, ...patch } = liveBlock;
    liveBlock = null;
    const block = doc.canvas.blocks[id];
    const top = maxZ();
    if (block && block.z < top) {
      patchBlock(id, { ...patch, z: top + 1 });
    } else {
      patchBlock(id, patch);
    }
  }

  function maxZ(): number {
    let max = 0;
    for (const b of Object.values(doc.canvas.blocks)) {
      if (b.z > max) max = b.z;
    }
    return max;
  }

  function updateViewport(x: number, y: number, zoom: number) {
    clearTimeout(wheelCommitTimer);
    liveVp = null;
    onChangeDoc({ ...doc, canvas: { ...doc.canvas, viewport: { x, y, zoom } } });
  }

  function patchBlock(id: string, patch: Partial<CanvasBlock>) {
    const block = doc.canvas.blocks[id];
    if (!block) return;
    onChangeDoc({
      ...doc,
      canvas: {
        ...doc.canvas,
        blocks: { ...doc.canvas.blocks, [id]: { ...block, ...patch } as CanvasBlock },
      },
    });
  }

  function addBlock(block: CanvasBlock, md?: string) {
    let id = generateBlockId();
    while (id in doc.canvas.blocks) {
      id = generateBlockId();
    }
    selectedId = id;
    onChangeDoc({
      ...doc,
      canvas: { ...doc.canvas, blocks: { ...doc.canvas.blocks, [id]: block } },
      markdown_blocks: md !== undefined ? { ...doc.markdown_blocks, [id]: md } : doc.markdown_blocks,
    });
  }

  function cancelConnect() {
    connectMode = false;
    connectFromId = null;
    connectCursor = null;
  }

  function toggleConnectMode() {
    if (connectMode) {
      cancelConnect();
    } else {
      selectedEdgeId = null;
      connectMode = true;
      connectFromId = null;
      connectCursor = null;
    }
  }

  function startConnectFrom(id: string) {
    selectedEdgeId = null;
    selectedId = id;
    connectMode = true;
    connectFromId = id;
    connectCursor = null;
  }

  function createEdge(from: string, to: string) {
    if (from === to) return;
    const existing = (doc.canvas.edges ?? []).find((e) => e.from === from && e.to === to);
    if (existing) {
      selectedEdgeId = existing.id;
      return;
    }
    let id = generateEdgeId();
    const used = new Set((doc.canvas.edges ?? []).map((e) => e.id));
    while (used.has(id)) {
      id = generateEdgeId();
    }
    const nextEdge: CanvasEdge = { id, from, to, style: 'solid' };
    selectedEdgeId = id;
    selectedId = null;
    onChangeDoc({
      ...doc,
      canvas: { ...doc.canvas, edges: [...(doc.canvas.edges ?? []), nextEdge] },
    });
  }

  function deleteEdge(edgeId: string) {
    const nextEdges = (doc.canvas.edges ?? []).filter((e) => e.id !== edgeId);
    if (selectedEdgeId === edgeId) selectedEdgeId = null;
    onChangeDoc({ ...doc, canvas: { ...doc.canvas, edges: nextEdges } });
  }

  function toggleEdgeStyle(edgeId: string) {
    const nextEdges = (doc.canvas.edges ?? []).map((e) =>
      e.id === edgeId ? { ...e, style: (e.style === 'dashed' ? 'solid' : 'dashed') as 'solid' | 'dashed' } : e,
    );
    onChangeDoc({ ...doc, canvas: { ...doc.canvas, edges: nextEdges } });
  }

  function reverseEdge(edgeId: string) {
    const nextEdges = (doc.canvas.edges ?? []).map((e) =>
      e.id === edgeId ? { ...e, from: e.to, to: e.from } : e,
    );
    onChangeDoc({ ...doc, canvas: { ...doc.canvas, edges: nextEdges } });
  }

  function submitEdgeLabel(event: SubmitEvent) {
    event.preventDefault();
    if (!edgeLabelDialog) return;
    const { id, label } = edgeLabelDialog;
    edgeLabelDialog = null;
    const clean = label.trim();
    const nextEdges = (doc.canvas.edges ?? []).map((e) =>
      e.id === id ? { ...e, label: clean ? clean : null } : e,
    );
    onChangeDoc({ ...doc, canvas: { ...doc.canvas, edges: nextEdges } });
  }

  function selectBlock(id: string) {
    if (connectMode) {
      if (!connectFromId) {
        connectFromId = id;
        selectedId = id;
      } else if (connectFromId !== id) {
        createEdge(connectFromId, id);
        cancelConnect();
      } else {
        cancelConnect();
      }
      return;
    }
    selectedEdgeId = null;
    selectedId = id;
  }

  function deleteBlock(id: string) {
    const nextBlocks = { ...doc.canvas.blocks };
    delete nextBlocks[id];
    const nextMd = { ...doc.markdown_blocks };
    delete nextMd[id];
    const nextEdges = (doc.canvas.edges ?? []).filter((e) => e.from !== id && e.to !== id);
    if (selectedEdgeId && !nextEdges.some((e) => e.id === selectedEdgeId)) {
      selectedEdgeId = null;
    }
    if (selectedId === id) selectedId = null;
    if (connectFromId === id) cancelConnect();
    onChangeDoc({
      ...doc,
      canvas: { ...doc.canvas, blocks: nextBlocks, edges: nextEdges },
      markdown_blocks: nextMd,
    });
  }

  function screenToWorld(clientX: number, clientY: number): { x: number; y: number } {
    const rect = stageEl?.getBoundingClientRect();
    const sx = rect ? clientX - rect.left : clientX;
    const sy = rect ? clientY - rect.top : clientY;
    return {
      x: Math.round((sx - viewport.x) / viewport.zoom),
      y: Math.round((sy - viewport.y) / viewport.zoom),
    };
  }

  function viewportCenter(offsetX = 200, offsetY = 120): { x: number; y: number } {
    const rect = stageEl?.getBoundingClientRect();
    return screenToWorld(
      (rect?.left ?? 0) + (rect?.width ?? 600) / 2 - offsetX,
      (rect?.top ?? 0) + (rect?.height ?? 400) / 2 - offsetY,
    );
  }

  function addTextBlockAt(x: number, y: number) {
    addBlock({ type: 'text', x, y, w: 440, h: null, z: maxZ() + 1, bg: null }, '');
  }

  const MAX_CLIENT_MEDIA_BYTES = 50 * 1024 * 1024;

  async function ingestMediaFile(file: File, x: number, y: number) {
    if (file.size > MAX_CLIENT_MEDIA_BYTES) {
      onError?.(`Fichier trop volumineux (${Math.round(file.size / (1024 * 1024))} Mo, maximum 50 Mo).`);
      return;
    }
    const isPdf = file.type === 'application/pdf' || file.name.toLowerCase().endsWith('.pdf');
    const isVideo = file.type.startsWith('video/');
    const mimeExtMap: Record<string, string> = {
      'image/jpeg': 'jpg',
      'image/jpg': 'jpg',
      'image/png': 'png',
      'image/webp': 'webp',
      'image/gif': 'gif',
      'image/avif': 'avif',
      'image/x-icon': 'ico',
      'video/mp4': 'mp4',
      'video/webm': 'webm',
      'video/ogg': 'ogg',
      'application/pdf': 'pdf',
    };
    const nameExt = file.name.includes('.') ? file.name.split('.').pop()?.toLowerCase() : undefined;
    const ext = isPdf
      ? 'pdf'
      : mimeExtMap[file.type.toLowerCase()] || nameExt || (isVideo ? 'mp4' : 'png');
    const buf = new Uint8Array(await file.arrayBuffer());
    const asset = await tabliauApi.storePageAsset(pagePath, buf, ext);
    if (isPdf) {
      const thumb = await renderPdfThumbnail(buf);
      let thumbnail: string | null = null;
      if (thumb) {
        try {
          thumbnail = await tabliauApi.storePageAsset(pagePath, thumb.pngBytes, 'png');
        } catch {
          thumbnail = null;
        }
      } else {
        onError?.('Miniature PDF indisponible (le document reste consultable).');
      }
      addBlock({
        type: 'pdf',
        x,
        y,
        w: 320,
        h: 360,
        z: maxZ() + 1,
        asset,
        title: file.name || 'Document.pdf',
        thumbnail,
        page_count: thumb?.pageCount ?? null,
      });
    } else if (isVideo) {
      addBlock({
        type: 'video',
        x,
        y,
        w: 480,
        h: 270,
        z: maxZ() + 1,
        source: 'local',
        provider: 'local',
        video_id: null,
        url: null,
        embed_url: null,
        title: file.name || 'Vidéo locale',
        thumbnail: null,
        asset,
      });
    } else {
      addBlock({
        type: 'image',
        x,
        y,
        w: 380,
        h: 260,
        z: maxZ() + 1,
        asset,
        alt: file.name || 'Image',
        caption: null,
      });
    }
  }

  async function ingestUrlAt(rawUrl: string, x: number, y: number) {
    const trimmed = rawUrl.trim();
    if (!/^https?:\/\//i.test(trimmed)) {
      throw new Error('Seules les URL http:// ou https:// sont acceptées');
    }
    const kind = await tabliauApi.enrichUrl(pagePath, trimmed);
    const isVideo = kind.type === 'video';
    addBlock({ ...kind, x, y, w: isVideo ? 480 : 360, h: isVideo ? 270 : null, z: maxZ() + 1 });
  }

  async function refreshBookmark(id: string, url: string) {
    const existing = doc.canvas.blocks[id];
    if (!existing) return;
    try {
      const kind = await tabliauApi.enrichUrl(pagePath, url);
      if (kind.type !== 'bookmark') return;
      patchBlock(id, kind);
    } catch (err) {
      reportError(err);
    }
  }

  function reportError(err: unknown) {
    const msg = err instanceof Error ? err.message : String(err);
    onError?.(msg);
    return msg;
  }

  let activePanCleanup: (() => void) | null = null;
  let longPressCleanup: (() => void) | null = null;

  $effect(() => {
    return () => {
      activePanCleanup?.();
      activePanCleanup = null;
      longPressCleanup?.();
      longPressCleanup = null;
    };
  });

  function centerOnBlock(id: string, targetZoom = Math.min(viewport.zoom, 1)) {
    const blk = doc.canvas.blocks[id];
    if (!blk || !stageEl) return;
    const rect = stageEl.getBoundingClientRect();
    const bw = blk.w;
    const bh = blk.h ?? 180;
    const nextX = Math.round(rect.width / 2 - (blk.x + bw / 2) * targetZoom);
    const nextY = Math.round(rect.height / 2 - (blk.y + bh / 2) * targetZoom);
    updateViewport(nextX, nextY, targetZoom);
  }

  const isSemanticOverview = $derived(viewport.zoom < LOD_ZOOM_THRESHOLD);

  function togglePlanView() {
    if (isSemanticOverview) {
      if (prePlanViewport) {
        updateViewport(prePlanViewport.x, prePlanViewport.y, prePlanViewport.zoom);
        prePlanViewport = null;
      } else {
        updateViewport(0, 0, 1);
      }
      return;
    }
    prePlanViewport = { ...viewport };
    const entries = Object.values(doc.canvas.blocks);
    const planZoom = 0.5;
    if (entries.length === 0 || !stageEl) {
      updateViewport(0, 0, planZoom);
      return;
    }
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    for (const blk of entries) {
      minX = Math.min(minX, blk.x);
      minY = Math.min(minY, blk.y);
      maxX = Math.max(maxX, blk.x + blk.w);
      maxY = Math.max(maxY, blk.y + (blk.h ?? 160));
    }
    const rect = stageEl.getBoundingClientRect();
    const cx = (minX + maxX) / 2;
    const cy = (minY + maxY) / 2;
    updateViewport(
      Math.round(rect.width / 2 - cx * planZoom),
      Math.round(rect.height / 2 - cy * planZoom),
      planZoom,
    );
  }

  function openFocusEditor(id: string) {
    const blk = doc.canvas.blocks[id];
    if (!blk || blk.type !== 'text') return;
    loadTextBlock();
    selectedId = id;
    focusBlockId = id;
  }

  function semanticSummary(id: string, blk: CanvasBlock): { icon: string; badge: string; title: string; subtitle: string } {
    switch (blk.type) {
      case 'text': {
        const raw = doc.markdown_blocks[id] ?? '';
        const lines = raw
          .split(/\r?\n/)
          .map((l) => l.trim())
          .filter(Boolean);
        const first = (lines[0] ?? 'Note texte')
          .replace(/^#{1,6}\s+/, '')
          .replace(/^[-*+]\s+/, '')
          .replace(/^\d+\.\s+/, '');
        const title = first.length > 52 ? `${first.slice(0, 51)}…` : first;
        return {
          icon: '📝',
          badge: 'Texte',
          title,
          subtitle: lines.length > 1 ? `${lines.length} lignes · glisser ou toucher ✎` : 'Glisser ou toucher ✎',
        };
      }
      case 'image':
        return {
          icon: '🖼️',
          badge: 'Image',
          title: blk.caption || blk.alt || 'Image',
          subtitle: 'Glisser pour déplacer',
        };
      case 'bookmark':
        return {
          icon: '🔗',
          badge: 'Lien',
          title: blk.title || blk.site_name || blk.url,
          subtitle: blk.site_name || blk.url,
        };
      case 'video':
        return {
          icon: '🎬',
          badge: 'Vidéo',
          title: blk.title || blk.provider || 'Vidéo',
          subtitle: blk.provider || 'Vidéo locale',
        };
      case 'pdf':
        return {
          icon: '📄',
          badge: 'PDF',
          title: blk.title || 'Document.pdf',
          subtitle: blk.page_count ? `${blk.page_count} page(s)` : 'Document PDF',
        };
    }
  }

  const semanticSummaries = $derived.by(() => {
    const out: Record<string, { icon: string; badge: string; title: string; subtitle: string }> = {};
    if (isSemanticOverview) {
      for (const [id, blk] of blockList) {
        out[id] = semanticSummary(id, blk);
      }
    }
    return out;
  });

  function startSemanticTileDrag(id: string, blk: CanvasBlock, event: PointerEvent) {
    if (event.button !== 0) return;
    event.stopPropagation();
    if (connectMode) {
      selectBlock(id);
      return;
    }
    const sx = event.clientX;
    const sy = event.clientY;
    const origX = blk.x;
    const origY = blk.y;
    let moved = false;
    let rafId: number | null = null;
    let latestX = origX;
    let latestY = origY;

    const flushFrame = () => {
      rafId = null;
      stageLiveBlock(id, { x: latestX, y: latestY });
    };

    const onMove = (ev: PointerEvent) => {
      const dx = (ev.clientX - sx) / viewport.zoom;
      const dy = (ev.clientY - sy) / viewport.zoom;
      if (Math.hypot(ev.clientX - sx, ev.clientY - sy) > 5) moved = true;
      latestX = Math.round(origX + dx);
      latestY = Math.round(origY + dy);
      if (rafId === null) rafId = requestAnimationFrame(flushFrame);
    };

    const onUp = () => {
      if (rafId !== null) {
        cancelAnimationFrame(rafId);
        rafId = null;
        if (moved) stageLiveBlock(id, { x: latestX, y: latestY });
      }
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onUp);
      if (moved) {
        commitLiveBlock();
      } else {
        selectBlock(id);
      }
    };

    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onUp);
  }

  function blockTypeLabel(blk: CanvasBlock): string {
    switch (blk.type) {
      case 'text':
        return 'Texte';
      case 'image':
        return 'Image';
      case 'bookmark':
        return 'Lien';
      case 'video':
        return 'Vidéo';
      case 'pdf':
        return 'PDF';
    }
  }

  async function openSelectedImage(blk: CanvasBlock) {
    if (blk.type !== 'image') return;
    const src = await tabliauApi.resolveAssetUrl(pagePath, blk.asset);
    onOpenLightbox(src, blk.alt ?? 'Image');
  }

  async function openSelectedPdf(blk: CanvasBlock) {
    if (blk.type !== 'pdf') return;
    const src = await tabliauApi.resolveAssetUrl(pagePath, blk.asset);
    onOpenPdf(src, blk.title ?? 'Document.pdf');
  }

  function startTouchLongPressPan(event: PointerEvent) {
    const targetEl = event.target as HTMLElement | null;
    if (targetEl?.closest('button, input, textarea, select, a, .block-action-bar, .floating-controls')) {
      return;
    }
    longPressCleanup?.();
    const pointerId = event.pointerId;
    const sx = event.clientX;
    const sy = event.clientY;
    const ox = viewport.x;
    const oy = viewport.y;
    let active = false;
    let moved = false;
    let rafId: number | null = null;
    let latestVp: Viewport | null = null;

    const flushFrame = () => {
      rafId = null;
      if (latestVp) {
        liveVp = latestVp;
        latestVp = null;
      }
    };

    const timer = setTimeout(() => {
      if (activePointers.size > 0) return;
      active = true;
      longPressPanning = true;
      panning = true;
      navigator.vibrate?.(18);
      (document.activeElement as HTMLElement | null)?.blur?.();
      window.getSelection()?.removeAllRanges();
    }, 420);

    const onMove = (ev: PointerEvent) => {
      if (ev.pointerId !== pointerId) return;
      const dx = ev.clientX - sx;
      const dy = ev.clientY - sy;
      if (!active) {
        if (Math.hypot(dx, dy) > 10 || activePointers.size > 0) {
          cleanup();
        }
        return;
      }
      moved = true;
      latestVp = {
        x: Math.round(ox + dx),
        y: Math.round(oy + dy),
        zoom: viewport.zoom,
      };
      if (rafId === null) rafId = requestAnimationFrame(flushFrame);
    };

    const cleanup = () => {
      clearTimeout(timer);
      if (rafId !== null) cancelAnimationFrame(rafId);
      rafId = null;
      if (active) {
        panning = false;
        longPressPanning = false;
      }
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onEnd);
      window.removeEventListener('pointercancel', onEnd);
      longPressCleanup = null;
    };

    const onEnd = (ev: PointerEvent) => {
      if (ev.pointerId !== pointerId) return;
      const wasActive = active;
      if (wasActive && latestVp) {
        liveVp = latestVp;
        latestVp = null;
      }
      cleanup();
      if (wasActive && moved) {
        commitLiveViewport();
      } else if (wasActive) {
        liveVp = null;
      }
    };

    longPressCleanup = cleanup;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onEnd);
    window.addEventListener('pointercancel', onEnd);
  }

  function handleStagePointerDown(event: PointerEvent) {
    const onBg = event.target === stageEl || (event.target as HTMLElement)?.dataset?.canvasLayer === 'true';
    const trackTouch = event.pointerType === 'touch' && (onBg || activePointers.size > 0);
    if (!onBg && !trackTouch && event.button !== 1 && !spaceHeld) {
      if (event.pointerType === 'touch' && activePointers.size === 0) {
        startTouchLongPressPan(event);
      }
      return;
    }
    longPressCleanup?.();

    if (trackTouch) {
      activePointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
      if (activePointers.size === 2) {
        const pts = Array.from(activePointers.values());
        const dist = Math.hypot(pts[1].x - pts[0].x, pts[1].y - pts[0].y);
        pinchState = {
          dist: Math.max(1, dist),
          zoom: viewport.zoom,
          vx: viewport.x,
          vy: viewport.y,
          cx: (pts[0].x + pts[1].x) / 2,
          cy: (pts[0].y + pts[1].y) / 2,
        };
        return;
      }
    }
    if (onBg) {
      selectedId = null;
      selectedEdgeId = null;
    }

    panning = true;
    let sx = event.clientX;
    let sy = event.clientY;
    let ox = viewport.x;
    let oy = viewport.y;
    let moved = false;
    let rafId: number | null = null;
    let latestVp: Viewport | null = null;

    const flushFrame = () => {
      rafId = null;
      if (latestVp) {
        liveVp = latestVp;
        latestVp = null;
      }
    };

    const onMove = (ev: PointerEvent) => {
      if (ev.pointerType === 'touch' && activePointers.has(ev.pointerId)) {
        activePointers.set(ev.pointerId, { x: ev.clientX, y: ev.clientY });
        if (activePointers.size === 2 && pinchState) {
          const pts = Array.from(activePointers.values());
          const dist = Math.hypot(pts[1].x - pts[0].x, pts[1].y - pts[0].y);
          const nextZoom = Math.min(3.0, Math.max(0.25, Number((pinchState.zoom * (dist / pinchState.dist)).toFixed(2))));
          const rect = stageEl?.getBoundingClientRect();
          const sxp = pinchState.cx - (rect?.left ?? 0);
          const syp = pinchState.cy - (rect?.top ?? 0);
          const ratio = nextZoom / pinchState.zoom;
          moved = true;
          latestVp = {
            x: Math.round(sxp - (sxp - pinchState.vx) * ratio),
            y: Math.round(syp - (syp - pinchState.vy) * ratio),
            zoom: nextZoom,
          };
          if (rafId === null) rafId = requestAnimationFrame(flushFrame);
          return;
        }
      }
      if (!pinchState) {
        const dx = ev.clientX - sx;
        const dy = ev.clientY - sy;
        if (dx !== 0 || dy !== 0) moved = true;
        latestVp = {
          x: Math.round(ox + dx),
          y: Math.round(oy + dy),
          zoom: viewport.zoom,
        };
        if (rafId === null) rafId = requestAnimationFrame(flushFrame);
      }
    };

    const cleanup = () => {
      if (rafId !== null) cancelAnimationFrame(rafId);
      rafId = null;
      panning = false;
      activePointers.clear();
      pinchState = null;
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onUp);
      activePanCleanup = null;
    };

    const onUp = (ev: PointerEvent) => {
      activePointers.delete(ev.pointerId);
      if (activePointers.size < 2 && pinchState) {
        pinchState = null;
        if (activePointers.size === 1) {
          const remaining = Array.from(activePointers.values())[0];
          const cur = latestVp ?? liveVp ?? viewport;
          sx = remaining.x;
          sy = remaining.y;
          ox = cur.x;
          oy = cur.y;
          return;
        }
      }
      if (activePointers.size === 0) {
        if (latestVp) {
          liveVp = latestVp;
          latestVp = null;
        }
        cleanup();
        if (moved) {
          commitLiveViewport();
        } else {
          liveVp = null;
        }
      }
    };

    activePanCleanup?.();
    activePanCleanup = cleanup;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onUp);
  }

  let lastWheelTarget: EventTarget | null = null;
  let lastWheelScrollable = false;

  function canScrollTarget(target: EventTarget | null, deltaY: number): boolean {
    if (target && target === lastWheelTarget && !lastWheelScrollable) {
      return false;
    }
    let el = target as HTMLElement | null;
    let hasScrollable = false;
    while (el && el !== stageEl) {
      const style = getComputedStyle(el);
      if (/(auto|scroll)/.test(style.overflowY) && el.scrollHeight > el.clientHeight) {
        hasScrollable = true;
        if (deltaY < 0 && el.scrollTop > 0) {
          lastWheelTarget = target;
          lastWheelScrollable = true;
          return true;
        }
        if (deltaY > 0 && el.scrollTop + el.clientHeight < el.scrollHeight - 1) {
          lastWheelTarget = target;
          lastWheelScrollable = true;
          return true;
        }
      }
      el = el.parentElement;
    }
    lastWheelTarget = target;
    lastWheelScrollable = hasScrollable;
    return false;
  }

  function handleWheel(event: WheelEvent) {
    if (event.ctrlKey || event.metaKey) {
      event.preventDefault();
      const rect = stageEl?.getBoundingClientRect();
      const sx = rect ? event.clientX - rect.left : event.clientX;
      const sy = rect ? event.clientY - rect.top : event.clientY;
      const nextZoom = Math.min(3.0, Math.max(0.25, Number((viewport.zoom * (event.deltaY < 0 ? 1.1 : 0.9)).toFixed(2))));
      const ratio = nextZoom / viewport.zoom;
      liveVp = {
        x: Math.round(sx - (sx - viewport.x) * ratio),
        y: Math.round(sy - (sy - viewport.y) * ratio),
        zoom: nextZoom,
      };
    } else {
      if (canScrollTarget(event.target, event.deltaY)) return;
      liveVp = {
        x: Math.round(viewport.x - event.deltaX),
        y: Math.round(viewport.y - event.deltaY),
        zoom: viewport.zoom,
      };
    }
    clearTimeout(wheelCommitTimer);
    wheelCommitTimer = setTimeout(commitLiveViewport, 150);
  }

  async function handlePaste(event: ClipboardEvent) {
    const active = document.activeElement as HTMLElement | null;
    const inEditable = active?.tagName === 'INPUT' || active?.tagName === 'TEXTAREA' || Boolean(active?.isContentEditable);

    try {
      for (const item of event.clipboardData?.items ?? []) {
        if (item.type.startsWith('image/')) {
          const file = item.getAsFile();
          if (!file) continue;
          event.preventDefault();
          const c = viewportCenter(190, 130);
          await ingestMediaFile(file, c.x, c.y);
          return;
        }
      }

      if (!inEditable) {
        const text = event.clipboardData?.getData('text/plain')?.trim() ?? '';
        if (/^https?:\/\/\S+$/i.test(text)) {
          event.preventDefault();
          const c = viewportCenter(200, 120);
          await ingestUrlAt(text, c.x, c.y);
        }
      }
    } catch (err) {
      reportError(err);
    }
  }

  async function handleDrop(event: DragEvent) {
    event.preventDefault();
    const files = event.dataTransfer?.files;
    if (!files?.length) return;
    const pos = screenToWorld(event.clientX, event.clientY);
    let offset = 0;
    try {
      for (const file of files) {
        const isPdf = file.type === 'application/pdf' || file.name.toLowerCase().endsWith('.pdf');
        if (file.type.startsWith('image/') || file.type.startsWith('video/') || isPdf) {
          await ingestMediaFile(file, pos.x + offset, pos.y + offset);
          offset += 28;
        }
      }
    } catch (err) {
      reportError(err);
    }
  }

  async function handleFileInput(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    if (!file) return;
    const c = viewportCenter(190, 130);
    try {
      await ingestMediaFile(file, c.x, c.y);
    } catch (err) {
      reportError(err);
    } finally {
      input.value = '';
    }
  }

  async function submitUrlDialog(event: SubmitEvent) {
    event.preventDefault();
    if (urlLoading || !urlInput.trim()) return;
    urlLoading = true;
    urlError = null;
    try {
      const c = viewportCenter(200, 120);
      await ingestUrlAt(urlInput, c.x, c.y);
      urlInput = '';
      urlDialogOpen = false;
    } catch (err) {
      urlError = reportError(err);
    } finally {
      urlLoading = false;
    }
  }
</script>

<svelte:window
  onkeydown={(e) => {
    const target = e.target as HTMLElement | null;
    const inEditable = target?.tagName === 'INPUT' || target?.tagName === 'TEXTAREA' || Boolean(target?.isContentEditable);
    if (e.code === 'Space' && !inEditable) {
      spaceHeld = true;
    }
    if (e.key === 'Escape') {
      focusBlockId = null;
      edgeLabelDialog = null;
      cancelConnect();
      selectedEdgeId = null;
    }
    if ((e.key === 'Delete' || e.key === 'Backspace') && !inEditable && selectedEdgeId) {
      e.preventDefault();
      deleteEdge(selectedEdgeId);
    }
  }}
  onkeyup={(e) => {
    if (e.code === 'Space') spaceHeld = false;
  }}
  onpaste={handlePaste}
/>

<div
  class={['canvas-stage', (panning || spaceHeld) && 'panning']}
  bind:this={stageEl}
  role="application"
  aria-label="Toile infinie Tabliau"
  style={`background-position: ${viewport.x}px ${viewport.y}px; background-size: ${Math.max(12, 24 * viewport.zoom)}px ${Math.max(12, 24 * viewport.zoom)}px;`}
  onpointerdown={handleStagePointerDown}
  onpointermove={(e) => {
    if (connectMode && connectFromId && e.pointerType !== 'touch') {
      connectCursor = screenToWorld(e.clientX, e.clientY);
    }
  }}
  onwheel={handleWheel}
  ondblclick={(e) => {
    const t = e.target as HTMLElement;
    if (t !== stageEl && t?.dataset?.canvasLayer !== 'true') return;
    const p = screenToWorld(e.clientX, e.clientY);
    addTextBlockAt(p.x, p.y);
  }}
  ondragover={(e) => e.preventDefault()}
  ondrop={handleDrop}
>
  <div
    class="world"
    data-canvas-layer="true"
    style={`transform: translate(${viewport.x}px, ${viewport.y}px) scale(${viewport.zoom});`}
  >
    <svg class="edges-layer" aria-label="Connecteurs entre blocs">
      <defs>
        <marker id="tabliau-arrow" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6.5" markerHeight="6.5" orient="auto-start-reverse">
          <path d="M 0 1.5 L 9 5 L 0 8.5 z" class="arrow-head" />
        </marker>
        <marker id="tabliau-arrow-selected" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6.5" markerHeight="6.5" orient="auto-start-reverse">
          <path d="M 0 1.5 L 9 5 L 0 8.5 z" class="arrow-head selected" />
        </marker>
      </defs>
      {#each renderedEdges as { edge, geom } (edge.id)}
        <path
          class="edge-hit"
          d={geom.d}
          role="button"
          tabindex="0"
          aria-label={edge.label ? `Flèche : ${edge.label}` : 'Sélectionner la flèche'}
          onpointerdown={(e) => {
            e.stopPropagation();
            selectedId = null;
            selectedEdgeId = edge.id;
          }}
          onkeydown={(e) => {
            if (e.key === 'Enter' || e.key === ' ') {
              e.preventDefault();
              selectedEdgeId = edge.id;
            }
          }}
        />
        <path
          class={['edge-line', selectedEdgeId === edge.id && 'selected', edge.style === 'dashed' && 'dashed']}
          d={geom.d}
          marker-end={selectedEdgeId === edge.id ? 'url(#tabliau-arrow-selected)' : 'url(#tabliau-arrow)'}
        />
      {/each}
      {#if draftPath}
        <path class="edge-draft" d={draftPath} marker-end="url(#tabliau-arrow-selected)" />
      {/if}
    </svg>

    {#each renderedEdges as { edge, geom } (edge.id)}
      {#if edge.label}
        <button
          type="button"
          class={['edge-label', selectedEdgeId === edge.id && 'selected']}
          style={`transform: translate(${geom.midX}px, ${geom.midY}px) translate(-50%, -50%);`}
          onclick={(e) => {
            e.stopPropagation();
            selectedEdgeId = edge.id;
            edgeLabelDialog = { id: edge.id, label: edge.label ?? '' };
          }}
        >
          {edge.label}
        </button>
      {/if}
    {/each}

    {#each blockList as [id, block] (id)}
      {#if isSemanticOverview}
        <div
          class={[
            'semantic-tile',
            selectedId === id && 'selected',
            connectMode && connectFromId === id && 'connect-source',
            connectMode && connectFromId !== id && 'connect-target',
          ]}
          data-block-id={id}
          role="button"
          tabindex="0"
          style={`transform: translate(${block.x}px, ${block.y}px); width: ${block.w}px; min-height: ${block.h ?? 130}px; z-index: ${block.z};`}
          onpointerdown={(e) => startSemanticTileDrag(id, block, e)}
          ondblclick={(e) => {
            e.stopPropagation();
            if (block.type === 'text') openFocusEditor(id);
            else centerOnBlock(id, 1);
          }}
          onkeydown={(e) => {
            if (e.key === 'Enter' || e.key === ' ') {
              e.preventDefault();
              selectBlock(id);
            }
          }}
        >
          <div class="semantic-head">
            <span class="semantic-icon">{semanticSummaries[id]?.icon}</span>
            <span class="semantic-badge">{semanticSummaries[id]?.badge}</span>
          </div>
          <div class="semantic-title">{semanticSummaries[id]?.title}</div>
          <div class="semantic-sub">{semanticSummaries[id]?.subtitle}</div>
        </div>
      {:else if block.type === 'text'}
        {#if TextBlockComp}
          <TextBlockComp
            {id}
            {block}
            markdown={doc.markdown_blocks[id] ?? ''}
            zoom={viewport.zoom}
            selected={selectedId === id}
            fullscreen={focusBlockId === id}
            onExitFocus={() => (focusBlockId = null)}
            onSelect={selectBlock}
            onMove={(bid, x, y) => stageLiveBlock(bid, { x, y })}
            onResizeWidth={(bid, w) => stageLiveBlock(bid, { w })}
            onCommit={commitLiveBlock}
            onChangeMarkdown={(bid, md) => onChangeDoc({ ...doc, markdown_blocks: { ...doc.markdown_blocks, [bid]: md } })}
            onDelete={deleteBlock}
            onStartConnect={startConnectFrom}
            connectSource={connectMode && connectFromId === id}
            connectActive={connectMode}
          />
        {:else}
          <div
            class="text-loading-stub"
            style={`transform: translate(${block.x}px, ${block.y}px); width: ${block.w}px;`}
          >
            {#if textBlockFailed}
              <span>Échec du chargement de l'éditeur.</span>
              <button type="button" onclick={loadTextBlock}>Réessayer</button>
            {:else}
              Chargement de l'éditeur…
            {/if}
          </div>
        {/if}
      {:else if block.type === 'image'}
        <ImageBlock
          {id}
          {pagePath}
          {block}
          zoom={viewport.zoom}
          selected={selectedId === id}
          onSelect={selectBlock}
          onMove={(bid, x, y) => stageLiveBlock(bid, { x, y })}
          onResize={(bid, w, h) => stageLiveBlock(bid, { w, h })}
          onCommit={commitLiveBlock}
          onCaptionChange={(bid, caption) => patchBlock(bid, { caption: caption || null })}
          {onOpenLightbox}
          onDelete={deleteBlock}
          onStartConnect={startConnectFrom}
          connectSource={connectMode && connectFromId === id}
          connectActive={connectMode}
        />
      {:else if block.type === 'bookmark'}
        <BookmarkBlock
          {id}
          {pagePath}
          {block}
          zoom={viewport.zoom}
          selected={selectedId === id}
          onSelect={selectBlock}
          onMove={(bid, x, y) => stageLiveBlock(bid, { x, y })}
          onResizeWidth={(bid, w) => stageLiveBlock(bid, { w })}
          onCommit={commitLiveBlock}
          onRefresh={refreshBookmark}
          onDelete={deleteBlock}
          onStartConnect={startConnectFrom}
          connectSource={connectMode && connectFromId === id}
          connectActive={connectMode}
        />
      {:else if block.type === 'video'}
        <VideoBlock
          {id}
          {pagePath}
          {block}
          zoom={viewport.zoom}
          selected={selectedId === id}
          onSelect={selectBlock}
          onMove={(bid, x, y) => stageLiveBlock(bid, { x, y })}
          onResize={(bid, w, h) => stageLiveBlock(bid, { w, h })}
          onCommit={commitLiveBlock}
          onDelete={deleteBlock}
          onStartConnect={startConnectFrom}
          connectSource={connectMode && connectFromId === id}
          connectActive={connectMode}
        />
      {:else if block.type === 'pdf'}
        <PdfBlock
          {id}
          {pagePath}
          {block}
          zoom={viewport.zoom}
          selected={selectedId === id}
          onSelect={selectBlock}
          onMove={(bid, x, y) => stageLiveBlock(bid, { x, y })}
          onResize={(bid, w, h) => stageLiveBlock(bid, { w, h })}
          onCommit={commitLiveBlock}
          {onOpenPdf}
          onDelete={deleteBlock}
          onStartConnect={startConnectFrom}
          connectSource={connectMode && connectFromId === id}
          connectActive={connectMode}
        />
      {/if}
    {/each}
  </div>

  {#if longPressPanning}
    <div class="mode-banner" role="status">
      <span>Déplacement de la toile — glissez puis relâchez</span>
    </div>
  {:else if isSemanticOverview && !connectMode && !selectedEdge && !selectedId}
    <div class="mode-banner" role="status">
      <span>Vue Plan ({Math.round(viewport.zoom * 100)} %) — glissez les tuiles allégées</span>
    </div>
  {:else if connectMode}
    <div class="mode-banner" role="status">
      <span>{connectFromId ? 'Touchez ou cliquez sur le bloc cible pour tracer la flèche' : 'Touchez ou cliquez sur le bloc de départ'}</span>
      <button type="button" onclick={cancelConnect}>Annuler</button>
    </div>
  {:else if selectedEdge}
    <div class="mode-banner edge-bar" role="toolbar" aria-label="Actions sur la flèche">
      <button type="button" onclick={() => (edgeLabelDialog = { id: selectedEdge.id, label: selectedEdge.label ?? '' })}>
        {selectedEdge.label ? 'Modifier texte' : '+ Texte'}
      </button>
      <button type="button" onclick={() => toggleEdgeStyle(selectedEdge.id)}>
        {selectedEdge.style === 'dashed' ? 'Trait plein' : 'Pointillés'}
      </button>
      <button type="button" onclick={() => reverseEdge(selectedEdge.id)}>⇄ Inverser</button>
      <button type="button" class="danger" onclick={() => deleteEdge(selectedEdge.id)}>Supprimer</button>
    </div>
  {:else if blockBarPos !== 'off' && selectedId && selectedBlock}
    <div
      class={['block-action-bar', blockBarPos === 'bottom' ? 'pos-bottom' : 'pos-top']}
      role="toolbar"
      aria-label="Actions sur le bloc sélectionné"
    >
      <span class="bar-label">{blockTypeLabel(selectedBlock)}</span>
      {#if selectedBlock.type === 'text'}
        <button type="button" class="primary-chip" onclick={() => selectedId && openFocusEditor(selectedId)}>✎ Éditer</button>
      {/if}
      <button type="button" onclick={() => selectedId && startConnectFrom(selectedId)}>↗ Flèche</button>
      {#if selectedBlock.type === 'image'}
        <button type="button" onclick={() => void openSelectedImage(selectedBlock)}>⤢ Agrandir</button>
      {:else if selectedBlock.type === 'pdf'}
        <button type="button" onclick={() => void openSelectedPdf(selectedBlock)}>⤢ Ouvrir</button>
      {:else if selectedBlock.type === 'bookmark' && selectedBlock.url}
        <button type="button" onclick={() => selectedId && selectedBlock.type === 'bookmark' && void refreshBookmark(selectedId, selectedBlock.url)}>↻ Actualiser</button>
      {/if}
      <button type="button" onclick={() => selectedId && centerOnBlock(selectedId)}>◎ Recentrer</button>
      <button type="button" class="danger" onclick={() => selectedId && deleteBlock(selectedId)}>Supprimer</button>
      <button type="button" aria-label="Fermer la barre du bloc" onclick={() => (selectedId = null)}>✕</button>
    </div>
  {/if}

  <div class="floating-controls">
    <button type="button" class="primary" onclick={() => { const c = viewportCenter(220, 80); addTextBlockAt(c.x, c.y); }}>+ Texte</button>
    <button type="button" onclick={() => fileInputEl?.click()}>+ Média</button>
    <button type="button" onclick={() => { urlError = null; urlDialogOpen = true; }}>+ Lien</button>
    <button type="button" class={connectMode ? 'active' : undefined} onclick={toggleConnectMode}>↗ Flèche</button>
    <button type="button" class={isSemanticOverview ? 'active' : undefined} onclick={togglePlanView} title="Basculer entre la vue Plan allégée et le zoom normal">⊞ Plan</button>
    <span class="divider"></span>
    <button type="button" onclick={() => updateViewport(viewport.x, viewport.y, Math.max(0.25, Number((viewport.zoom - 0.1).toFixed(2))))}>−</button>
    <button type="button" onclick={() => updateViewport(0, 0, 1)}>{Math.round(viewport.zoom * 100)}%</button>
    <button type="button" onclick={() => updateViewport(viewport.x, viewport.y, Math.min(3.0, Number((viewport.zoom + 0.1).toFixed(2))))}>+</button>
  </div>

  <input bind:this={fileInputEl} type="file" accept="image/*,video/mp4,video/webm,video/ogg,application/pdf,.pdf" hidden onchange={handleFileInput} />

  {#if urlDialogOpen}
    <div
      class="tabliau-modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Ajouter un lien ou une vidéo"
      tabindex="-1"
      onclick={(e) => { if (e.target === e.currentTarget && !urlLoading) urlDialogOpen = false; }}
      onkeydown={(e) => { if (e.key === 'Escape' && !urlLoading) urlDialogOpen = false; }}
    >
      <form class="tabliau-modal-card" onsubmit={submitUrlDialog}>
        <h3>Ajouter un lien ou une vidéo</h3>
        <input bind:this={urlInputEl} type="url" placeholder="https://…" required bind:value={urlInput} />
        {#if urlError}
          <p class="url-error">{urlError}</p>
        {/if}
        <div class="tabliau-modal-actions">
          <button type="button" disabled={urlLoading} onclick={() => (urlDialogOpen = false)}>Annuler</button>
          <button type="submit" class="primary" disabled={urlLoading}>{urlLoading ? 'Récupération…' : 'Ajouter'}</button>
        </div>
      </form>
    </div>
  {/if}

  {#if edgeLabelDialog}
    <div
      class="tabliau-modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Étiquette de la flèche"
      tabindex="-1"
      onclick={(e) => { if (e.target === e.currentTarget) edgeLabelDialog = null; }}
      onkeydown={(e) => { if (e.key === 'Escape') edgeLabelDialog = null; }}
    >
      <form class="tabliau-modal-card" onsubmit={submitEdgeLabel}>
        <h3>Étiquette de la flèche</h3>
        <input bind:this={edgeLabelInputEl} type="text" placeholder="Texte optionnel…" bind:value={edgeLabelDialog.label} />
        <div class="tabliau-modal-actions">
          <button type="button" onclick={() => (edgeLabelDialog = null)}>Annuler</button>
          <button type="submit" class="primary">Enregistrer</button>
        </div>
      </form>
    </div>
  {/if}
</div>

<style>
  .canvas-stage {
    position: relative;
    flex: 1;
    overflow: hidden;
    touch-action: none;
    background-color: var(--bg-canvas);
    background-image: radial-gradient(circle, var(--border-subtle) 1px, transparent 1px);
    cursor: default;
  }

  .canvas-stage.panning {
    cursor: grab;
  }

  .world {
    position: absolute;
    top: 0;
    left: 0;
    transform-origin: 0 0;
    width: 1px;
    height: 1px;
  }

  .edges-layer {
    position: absolute;
    top: 0;
    left: 0;
    width: 1px;
    height: 1px;
    overflow: visible;
    pointer-events: none;
  }

  .edge-hit {
    fill: none;
    stroke: transparent;
    stroke-width: 22px;
    pointer-events: stroke;
    cursor: pointer;
  }

  .edge-line {
    fill: none;
    stroke: var(--text-muted);
    stroke-width: 2.2px;
    pointer-events: none;
    transition: stroke 120ms ease, stroke-width 120ms ease;
  }

  .edge-line.dashed {
    stroke-dasharray: 7 5;
  }

  .edge-line.selected {
    stroke: var(--accent);
    stroke-width: 3px;
  }

  .edge-draft {
    fill: none;
    stroke: var(--accent);
    stroke-width: 2.2px;
    stroke-dasharray: 6 4;
    pointer-events: none;
  }

  .arrow-head {
    fill: var(--text-muted);
  }

  .arrow-head.selected {
    fill: var(--accent);
  }

  .edge-label {
    position: absolute;
    top: 0;
    left: 0;
    border: 1px solid var(--border-subtle);
    background: var(--bg-surface);
    color: var(--text-primary);
    font-size: 0.74rem;
    padding: 0.16rem 0.5rem;
    border-radius: 999px;
    box-shadow: var(--shadow-card);
    cursor: pointer;
    white-space: nowrap;
    z-index: 2;
  }

  .edge-label.selected {
    border-color: var(--accent);
    color: var(--accent);
  }

  .mode-banner {
    position: absolute;
    top: 0.75rem;
    left: 50%;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 0.45rem;
    padding: 0.42rem 0.7rem;
    background: var(--bg-surface);
    border: 1px solid var(--accent);
    border-radius: 999px;
    box-shadow: var(--shadow-card);
    font-size: 0.78rem;
    z-index: 20;
    max-width: calc(100vw - 2rem);
  }

  .mode-banner button {
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-primary);
    border-radius: 999px;
    padding: 0.22rem 0.55rem;
    font-size: 0.75rem;
    cursor: pointer;
  }

  .mode-banner button.danger,
  .block-action-bar button.danger {
    color: var(--danger);
    border-color: var(--danger);
  }

  .block-action-bar {
    position: absolute;
    left: 50%;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 0.35rem;
    padding: 0.38rem 0.65rem;
    background: var(--bg-surface);
    border: 1px solid var(--border-subtle);
    border-radius: 999px;
    box-shadow: var(--shadow-card);
    font-size: 0.78rem;
    z-index: 20;
    max-width: calc(100vw - 1.5rem);
    overflow-x: auto;
    white-space: nowrap;
  }

  .block-action-bar.pos-top {
    top: 0.75rem;
  }

  .block-action-bar.pos-bottom {
    bottom: calc(max(1rem, env(safe-area-inset-bottom)) + 3.4rem);
  }

  .block-action-bar .bar-label {
    font-size: 0.7rem;
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--text-muted);
    padding: 0 0.25rem;
  }

  .block-action-bar button {
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-primary);
    border-radius: 999px;
    padding: 0.24rem 0.58rem;
    font-size: 0.75rem;
    cursor: pointer;
    flex-shrink: 0;
  }

  .floating-controls {
    position: absolute;
    right: 1rem;
    bottom: max(1rem, env(safe-area-inset-bottom));
    display: flex;
    align-items: center;
    gap: 0.35rem;
    padding: 0.42rem;
    background: var(--bg-surface);
    border: 1px solid var(--border-subtle);
    border-radius: 16px;
    box-shadow: var(--shadow-card);
  }

  .floating-controls button {
    border: none;
    background: var(--bg-canvas);
    color: var(--text-primary);
    font-size: 0.82rem;
    font-weight: 500;
    padding: 0.44rem 0.75rem;
    border-radius: 11px;
    cursor: pointer;
  }

  .floating-controls button:hover {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .floating-controls button.primary {
    background: var(--accent);
    color: var(--accent-fg);
    font-weight: 600;
  }

  .floating-controls button.active {
    background: var(--accent-soft);
    color: var(--accent);
    outline: 1px solid var(--accent);
  }

  .divider {
    width: 1px;
    height: 18px;
    background: var(--border-subtle);
  }

  .url-error {
    margin: 0;
    font-size: 0.8rem;
    color: var(--danger);
  }

  .text-loading-stub {
    position: absolute;
    left: 0;
    top: 0;
    padding: 0.9rem 1rem;
    border: 1px dashed var(--border-subtle);
    border-radius: 14px;
    background: var(--bg-surface);
    color: var(--text-muted);
    font-size: 0.82rem;
  }

  .semantic-tile {
    position: absolute;
    left: 0;
    top: 0;
    border: 2px solid var(--border-subtle);
    border-radius: 18px;
    background: var(--bg-surface);
    box-shadow: var(--shadow-card);
    padding: 0.95rem 1.05rem;
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: 0.35rem;
    cursor: grab;
    user-select: none;
  }

  .semantic-tile:active {
    cursor: grabbing;
  }

  .semantic-tile.selected {
    border-color: var(--accent);
    box-shadow: 0 0 0 4px var(--accent-soft), var(--shadow-card);
  }

  .semantic-tile.connect-source {
    border-color: var(--accent);
    border-style: dashed;
  }

  .semantic-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
  }

  .semantic-icon {
    font-size: 1.55rem;
    line-height: 1;
  }

  .semantic-badge {
    font-size: 0.8rem;
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--accent);
    background: var(--accent-soft);
    padding: 0.18rem 0.55rem;
    border-radius: 999px;
  }

  .semantic-title {
    font-size: 1.25rem;
    font-weight: 800;
    line-height: 1.25;
    color: var(--text-primary);
    overflow-wrap: anywhere;
  }

  .semantic-sub {
    font-size: 0.88rem;
    color: var(--text-muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .block-action-bar button.primary-chip {
    background: var(--accent);
    color: var(--accent-fg);
    border-color: var(--accent);
    font-weight: 600;
  }

  .focus-sheet {
    position: fixed;
    inset: 0;
    z-index: 60;
    display: flex;
    flex-direction: column;
    background: var(--bg-surface);
    padding-top: env(safe-area-inset-top);
    padding-bottom: env(safe-area-inset-bottom);
  }

  .focus-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0.65rem 0.9rem;
    border-bottom: 1px solid var(--border-subtle);
    background: var(--bg-surface);
  }

  .focus-back,
  .focus-done {
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-primary);
    border-radius: 10px;
    padding: 0.4rem 0.75rem;
    font-size: 0.86rem;
    font-weight: 600;
    cursor: pointer;
  }

  .focus-done {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-fg);
  }

  .focus-body {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }

  .focus-loading {
    padding: 1.2rem;
    color: var(--text-muted);
  }

  @media (max-width: 768px) {
    .floating-controls {
      left: 0.75rem;
      right: 0.75rem;
      justify-content: space-around;
    }

    .floating-controls button {
      min-height: 40px;
      padding: 0.45rem 0.6rem;
    }

    .divider {
      display: none;
    }
  }
</style>
