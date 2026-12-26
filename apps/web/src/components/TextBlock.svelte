<script lang="ts">
  import { untrack } from 'svelte';
  import { Editor } from '@tiptap/core';
  import StarterKit from '@tiptap/starter-kit';
  import BlockFrame from './BlockFrame.svelte';
  import { htmlToMarkdown, markdownToHtml } from '../lib/markdown';
  import { isSafeHref, parseVideoUrl, TabliauLink, TabliauVideo } from '../lib/tiptapMedia';
  import type { CanvasBlock } from '../lib/types';

  interface Props {
    id: string;
    block: CanvasBlock;
    markdown: string;
    zoom: number;
    selected: boolean;
    fullscreen?: boolean;
    onExitFocus?: () => void;
    onSelect: (id: string) => void;
    onMove: (id: string, x: number, y: number) => void;
    onResizeWidth: (id: string, w: number) => void;
    onCommit?: () => void;
    onChangeMarkdown: (id: string, md: string) => void;
    onDelete: (id: string) => void;
    onStartConnect?: (id: string) => void;
    connectSource?: boolean;
    connectActive?: boolean;
  }

  let {
    id,
    block,
    markdown,
    zoom,
    selected,
    fullscreen = false,
    onExitFocus,
    onSelect,
    onMove,
    onResizeWidth,
    onCommit,
    onChangeMarkdown,
    onDelete,
    onStartConnect,
    connectSource = false,
    connectActive = false,
  }: Props = $props();

  function portalToBody(node: HTMLElement) {
    const placeholder = document.createComment('tabliau-focus-portal');
    if (node.parentNode) {
      node.parentNode.insertBefore(placeholder, node);
      document.body.appendChild(node);
    }
    return () => {
      if (placeholder.parentNode) {
        placeholder.parentNode.insertBefore(node, placeholder);
        placeholder.remove();
      }
    };
  }

  let editorHost: HTMLDivElement | undefined = $state();
  let editor: Editor | undefined = $state();
  let focused = $state(false);
  let txTick = $state(0);
  let insertMode = $state<'link' | 'video' | null>(null);
  let insertUrl = $state('');
  let insertLabel = $state('');
  let insertError = $state<string | null>(null);
  let insertInputEl = $state<HTMLInputElement | undefined>(undefined);
  let lastEmittedMd = '';
  let mountedId = '';

  $effect(() => {
    if (insertMode && insertInputEl) insertInputEl.focus();
  });

  const activeMarks = $derived.by(() => {
    void txTick;
    return {
      bold: editor?.isActive('bold') ?? false,
      italic: editor?.isActive('italic') ?? false,
      h2: editor?.isActive('heading', { level: 2 }) ?? false,
      bullet: editor?.isActive('bulletList') ?? false,
      code: editor?.isActive('codeBlock') ?? false,
      link: editor?.isActive('link') ?? false,
    };
  });

  $effect(() => {
    if (!editorHost) return;
    const initialId = untrack(() => id);
    const initialMd = untrack(() => markdown);
    mountedId = initialId;
    lastEmittedMd = initialMd;

    let mdCommitTimer: ReturnType<typeof setTimeout> | undefined;
    let mdDirty = false;
    const flushMdCommit = (ed: Editor) => {
      clearTimeout(mdCommitTimer);
      mdCommitTimer = undefined;
      if (!mdDirty) return;
      mdDirty = false;
      const nextMd = htmlToMarkdown(ed.getHTML());
      lastEmittedMd = nextMd;
      onChangeMarkdown(mountedId, nextMd);
    };

    const instance = new Editor({
      element: editorHost,
      extensions: [StarterKit, TabliauLink, TabliauVideo],
      content: markdownToHtml(initialMd),
      editorProps: {
        handleClick: (_view, _pos, event) => {
          const target = event.target as HTMLElement | null;
          const anchor = target?.closest('a.tabliau-inline-link') as HTMLAnchorElement | null;
          if (anchor && (event.ctrlKey || event.metaKey)) {
            const href = anchor.getAttribute('href');
            if (href && isSafeHref(href)) {
              event.preventDefault();
              window.open(href, '_blank', 'noopener,noreferrer');
              return true;
            }
          }
          return false;
        },
        handlePaste: (_view, event) => {
          const text = event.clipboardData?.getData('text/plain')?.trim() ?? '';
          if (!/^https?:\/\/\S+$/i.test(text) || !isSafeHref(text)) return false;
          event.preventDefault();
          const { from, to } = instance.state.selection;
          if (from !== to) {
            instance.chain().focus().setMark('link', { href: text }).run();
            return true;
          }
          const video = parseVideoUrl(text);
          if (video) {
            instance
              .chain()
              .focus()
              .insertContent({
                type: 'tabliauVideo',
                attrs: {
                  src: video.canonicalUrl,
                  embedUrl: video.embedUrl,
                  provider: video.provider,
                  title: '',
                },
              })
              .run();
            return true;
          }
          instance
            .chain()
            .focus()
            .insertContent({
              type: 'text',
              text,
              marks: [{ type: 'link', attrs: { href: text } }],
            })
            .run();
          return true;
        },
      },
      onFocus: () => {
        focused = true;
        txTick++;
        onSelect(mountedId);
      },
      onBlur: ({ editor: ed }) => {
        focused = false;
        flushMdCommit(ed);
      },
      onTransaction: () => {
        txTick++;
      },
      onUpdate: ({ editor: ed }) => {
        mdDirty = true;
        clearTimeout(mdCommitTimer);
        mdCommitTimer = setTimeout(() => flushMdCommit(ed), 180);
      },
    });
    editor = instance;
    return () => {
      flushMdCommit(instance);
      clearTimeout(mdCommitTimer);
      instance.destroy();
      editor = undefined;
    };
  });

  $effect(() => {
    if (!editor) return;
    if (id !== mountedId || markdown !== lastEmittedMd) {
      mountedId = id;
      lastEmittedMd = markdown;
      editor.commands.setContent(markdownToHtml(markdown), false);
    }
  });

  function openInsert(mode: 'link' | 'video') {
    insertError = null;
    insertUrl = '';
    insertLabel = '';
    insertMode = insertMode === mode ? null : mode;
  }

  function submitInsert(event: SubmitEvent) {
    event.preventDefault();
    if (!editor || !insertMode) return;
    const raw = insertUrl.trim();
    if (!isSafeHref(raw)) {
      insertError = 'URL http(s):// requise';
      return;
    }

    if (insertMode === 'video') {
      const video = parseVideoUrl(raw);
      if (!video) {
        insertError = 'Lien vidéo non reconnu (YouTube, Vimeo, PeerTube, Dailymotion, .mp4/.webm)';
        return;
      }
      editor
        .chain()
        .focus()
        .insertContent({
          type: 'tabliauVideo',
          attrs: {
            src: video.canonicalUrl,
            embedUrl: video.embedUrl,
            provider: video.provider,
            title: insertLabel.trim(),
          },
        })
        .run();
    } else {
      const label = insertLabel.trim();
      const { from, to } = editor.state.selection;
      if (from !== to && !label) {
        editor.chain().focus().setMark('link', { href: raw }).run();
      } else {
        editor
          .chain()
          .focus()
          .insertContent({
            type: 'text',
            text: label || raw,
            marks: [{ type: 'link', attrs: { href: raw } }],
          })
          .run();
      }
    }

    insertMode = null;
    insertUrl = '';
    insertLabel = '';
    insertError = null;
  }
</script>

{#snippet formatToolbar()}
  <div class={['toolbar', fullscreen && 'fullscreen-toolbar']} role="toolbar" aria-label="Mise en forme">
    <button type="button" aria-label="Gras" aria-pressed={activeMarks.bold} class={activeMarks.bold ? 'active' : undefined} onmousedown={(e) => e.preventDefault()} onclick={() => editor?.chain().focus().toggleBold().run()}>G</button>
    <button type="button" aria-label="Italique" aria-pressed={activeMarks.italic} class={activeMarks.italic ? 'active' : undefined} onmousedown={(e) => e.preventDefault()} onclick={() => editor?.chain().focus().toggleItalic().run()}>I</button>
    <button type="button" aria-label="Titre niveau 2" aria-pressed={activeMarks.h2} class={activeMarks.h2 ? 'active' : undefined} onmousedown={(e) => e.preventDefault()} onclick={() => editor?.chain().focus().toggleHeading({ level: 2 }).run()}>H2</button>
    <button type="button" aria-label="Liste à puces" aria-pressed={activeMarks.bullet} class={activeMarks.bullet ? 'active' : undefined} onmousedown={(e) => e.preventDefault()} onclick={() => editor?.chain().focus().toggleBulletList().run()}>•</button>
    <button type="button" aria-label="Bloc de code" aria-pressed={activeMarks.code} class={activeMarks.code ? 'active' : undefined} onmousedown={(e) => e.preventDefault()} onclick={() => editor?.chain().focus().toggleCodeBlock().run()}>{'</>'}</button>
    <button type="button" aria-label="Insérer un lien" title="Insérer un lien" aria-pressed={activeMarks.link || insertMode === 'link'} class={activeMarks.link || insertMode === 'link' ? 'active' : undefined} onmousedown={(e) => e.preventDefault()} onclick={() => openInsert('link')}>🔗</button>
    <button type="button" aria-label="Insérer une vidéo" title="Insérer une vidéo" aria-pressed={insertMode === 'video'} class={insertMode === 'video' ? 'active' : undefined} onmousedown={(e) => e.preventDefault()} onclick={() => openInsert('video')}>▶</button>
  </div>
{/snippet}

{#snippet insertForm()}
  {#if insertMode}
    <form class="insert-bar" onsubmit={submitInsert}>
      <input
        bind:this={insertInputEl}
        type="url"
        placeholder={insertMode === 'video' ? 'URL vidéo (YouTube, Vimeo, .mp4…)' : 'https://…'}
        required
        bind:value={insertUrl}
      />
      <input
        type="text"
        placeholder={insertMode === 'video' ? 'Titre (optionnel)' : 'Texte du lien (optionnel)'}
        bind:value={insertLabel}
      />
      <button type="submit" class="ins-ok">Insérer</button>
      <button type="button" onclick={() => (insertMode = null)}>×</button>
    </form>
    {#if insertError}
      <p class="insert-err">{insertError}</p>
    {/if}
  {/if}
{/snippet}

{#if fullscreen}
  <div class="focus-sheet" role="dialog" aria-modal="true" aria-label="Édition du bloc texte" {@attach portalToBody}>
    <header class="focus-head">
      <button type="button" class="focus-back" onclick={() => onExitFocus?.()}>← Toile</button>
      <strong>Édition Focus</strong>
      <button type="button" class="focus-done" onclick={() => onExitFocus?.()}>OK</button>
    </header>
    <div class="focus-body">
      <div class="text-focus-wrap">
        <div class="editor-host fullscreen-host" bind:this={editorHost}></div>
        {@render insertForm()}
        {#if editor}
          {@render formatToolbar()}
        {/if}
      </div>
    </div>
  </div>
{:else}
  <BlockFrame
    {id}
    x={block.x}
    y={block.y}
    w={block.w}
    z={block.z}
    {zoom}
    selected={selected || focused}
    label="texte"
    resizeMode="width"
    minWidth={220}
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
      {#if (focused || insertMode !== null) && editor}
        {@render formatToolbar()}
      {/if}
    {/snippet}

    {@render insertForm()}

    <div class="editor-host" bind:this={editorHost}></div>
  </BlockFrame>
{/if}

<style>
  .focus-sheet {
    position: fixed;
    inset: 0;
    z-index: 95;
    background: var(--bg-surface);
    display: flex;
    flex-direction: column;
    padding-top: env(safe-area-inset-top);
    padding-bottom: env(safe-area-inset-bottom);
  }

  .focus-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.75rem;
    padding: 0.6rem 0.9rem;
    border-bottom: 1px solid var(--border-subtle);
    background: var(--bg-surface);
  }

  .focus-back,
  .focus-done {
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-primary);
    border-radius: 10px;
    padding: 0.38rem 0.75rem;
    font-size: 0.85rem;
    cursor: pointer;
  }

  .focus-done {
    border-color: var(--accent);
    background: var(--accent);
    color: var(--accent-fg);
    font-weight: 600;
  }

  .focus-body {
    flex: 1;
    min-height: 0;
    overflow: hidden;
  }

  .text-focus-wrap {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }

  .fullscreen-host {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 1rem 1.1rem;
  }

  .fullscreen-host :global(.ProseMirror) {
    min-height: 100%;
    font-size: 1rem;
    line-height: 1.6;
  }

  .toolbar {
    display: flex;
    align-items: center;
    gap: 0.2rem;
  }

  .toolbar.fullscreen-toolbar {
    gap: 0.4rem;
    padding: 0.5rem 0.75rem;
    border-top: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    overflow-x: auto;
    flex-shrink: 0;
  }

  .toolbar button {
    font-size: 0.72rem;
    padding: 0.1rem 0.35rem;
    border-radius: 4px;
  }

  .toolbar.fullscreen-toolbar button {
    border: 1px solid var(--border-subtle);
    background: var(--bg-surface);
    color: var(--text-primary);
    font-size: 0.84rem;
    padding: 0.38rem 0.7rem;
    border-radius: 10px;
    flex-shrink: 0;
  }

  .toolbar button.active {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }

  .editor-host {
    padding: 0.8rem 1rem;
  }

  .editor-host :global(.ProseMirror) {
    outline: none;
    min-height: 44px;
    line-height: 1.55;
    font-size: 0.92rem;
  }

  .editor-host :global(.ProseMirror h1),
  .editor-host :global(.ProseMirror h2),
  .editor-host :global(.ProseMirror h3) {
    margin: 0.25rem 0 0.4rem;
  }

  .editor-host :global(.ProseMirror p) {
    margin: 0.35rem 0;
  }

  .editor-host :global(.ProseMirror pre) {
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    border-radius: 6px;
    padding: 0.5rem 0.65rem;
    overflow-x: auto;
    font-size: 0.82rem;
  }

  .insert-bar {
    display: grid;
    grid-template-columns: 1.2fr 1fr auto auto;
    gap: 0.35rem;
    padding: 0.45rem 0.7rem;
    border-bottom: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
  }

  .insert-bar input {
    min-width: 0;
    border: 1px solid var(--border-subtle);
    background: var(--bg-surface);
    color: var(--text-primary);
    border-radius: 8px;
    padding: 0.28rem 0.5rem;
    font-size: 0.78rem;
    outline: none;
  }

  .insert-bar input:focus {
    border-color: var(--accent);
  }

  .insert-bar button {
    border: 1px solid var(--border-subtle);
    background: var(--bg-surface);
    color: var(--text-primary);
    border-radius: 8px;
    padding: 0.28rem 0.55rem;
    font-size: 0.76rem;
    cursor: pointer;
  }

  .insert-bar button.ins-ok {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-fg);
    font-weight: 600;
  }

  .insert-err {
    margin: 0;
    padding: 0.25rem 0.7rem;
    font-size: 0.74rem;
    color: var(--danger);
    border-bottom: 1px solid var(--border-subtle);
  }

  .editor-host :global(a.tabliau-inline-link) {
    color: var(--accent);
    text-decoration: underline;
    text-underline-offset: 2px;
    cursor: pointer;
  }

  .editor-host :global(.tabliau-inline-video) {
    margin: 0.5rem 0;
    border: 1px solid var(--border-subtle);
    border-radius: 12px;
    background: var(--bg-canvas);
    overflow: hidden;
  }

  .editor-host :global(.viv-head) {
    display: flex;
    align-items: center;
    gap: 0.45rem;
    padding: 0.38rem 0.55rem;
    font-size: 0.78rem;
  }

  .editor-host :global(.viv-badge) {
    font-size: 0.68rem;
    font-weight: 600;
    text-transform: uppercase;
    padding: 0.1rem 0.4rem;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent);
    flex-shrink: 0;
  }

  .editor-host :global(.viv-link) {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-primary);
    text-decoration: none;
  }

  .editor-host :global(.viv-link:hover) {
    color: var(--accent);
  }

  .editor-host :global(.viv-btn) {
    border: 1px solid var(--border-subtle);
    background: var(--bg-surface);
    color: var(--text-primary);
    border-radius: 8px;
    padding: 0.15rem 0.45rem;
    font-size: 0.74rem;
    cursor: pointer;
    flex-shrink: 0;
  }

  .editor-host :global(.viv-del:hover) {
    color: var(--danger);
    border-color: var(--danger);
  }

  .editor-host :global(.viv-stage) {
    width: 100%;
    aspect-ratio: 16 / 9;
    background: #07090d;
    border-top: 1px solid var(--border-subtle);
  }

  .editor-host :global(.viv-stage video),
  .editor-host :global(.viv-stage iframe) {
    width: 100%;
    height: 100%;
    border: none;
    display: block;
  }
</style>
