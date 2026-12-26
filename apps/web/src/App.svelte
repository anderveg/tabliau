<script lang="ts">
  import { onMount, type Component } from 'svelte';
  import Canvas from './components/Canvas.svelte';
  import SettingsModal from './components/SettingsModal.svelte';
  import Sidebar from './components/Sidebar.svelte';
  import { ConflictError, getWebToken, setWebToken, UnauthorizedError, tabliauApi } from './lib/api';
  import { focusTrap } from './lib/focusTrap';
  import type { BlockBarPosition, MeInfo, PageDoc, SettingsTab, ShareAccess, ShareEntry, SyncReport, TreeNode } from './lib/types';

  type SaveStatus = 'saved' | 'saving' | 'error';

  function initialTheme(): 'light' | 'dark' {
    if (typeof localStorage !== 'undefined') {
      const saved = localStorage.getItem('tabliau.theme');
      if (saved === 'light' || saved === 'dark') return saved;
    }
    if (typeof window !== 'undefined' && window.matchMedia?.('(prefers-color-scheme: dark)').matches) {
      return 'dark';
    }
    return 'light';
  }

  function initialAccent(): string {
    if (typeof localStorage !== 'undefined') {
      const saved = localStorage.getItem('tabliau.accent');
      if (saved && /^#[0-9a-fA-F]{6}$/.test(saved)) return saved;
    }
    return '#3d7a5a';
  }

  function hexToRgba(hex: string, alpha: number): string {
    const clean = hex.replace('#', '');
    const r = parseInt(clean.slice(0, 2), 16) || 61;
    const g = parseInt(clean.slice(2, 4), 16) || 122;
    const b = parseInt(clean.slice(4, 6), 16) || 90;
    return `rgba(${r}, ${g}, ${b}, ${alpha})`;
  }

  function initialBlockBarPos(): BlockBarPosition {
    if (typeof localStorage !== 'undefined') {
      const saved = localStorage.getItem('tabliau.blockBarPos');
      if (saved === 'top' || saved === 'bottom' || saved === 'off') return saved;
    }
    return 'top';
  }

  let tree = $state<TreeNode[]>([]);
  let activePath = $state<string | null>(null);
  let activeDoc = $state<PageDoc | null>(null);
  let sidebarCollapsed = $state(false);
  let mobileDrawerOpen = $state(false);
  let theme = $state<'light' | 'dark'>(initialTheme());
  let accent = $state<string>(initialAccent());
  let blockBarPos = $state<BlockBarPosition>(initialBlockBarPos());
  let me = $state<MeInfo | null>(null);
  let saveStatus = $state<SaveStatus>('saved');
  let errorMsg = $state<string | null>(null);

  let settingsOpen = $state(false);
  let settingsTab = $state<SettingsTab>('colors');
  let shareDialog = $state<{
    node: TreeNode;
    entries: ShareEntry[];
    newUser: string;
    newAccess: ShareAccess;
  } | null>(null);
  let shareUsers = $state<Array<{ username: string; display_name: string }>>([]);

  let lightbox = $state<{ src: string; alt: string } | null>(null);
  let pdfViewer = $state<{ src: string; title: string } | null>(null);
  let createDialog = $state<{ kind: 'notebook' | 'section' | 'page'; parentRel: string | null; title: string } | null>(null);
  let createInputEl = $state<HTMLInputElement | undefined>(undefined);
  let renameDialog = $state<{ node: TreeNode; title: string } | null>(null);
  let renameInputEl = $state<HTMLInputElement | undefined>(undefined);
  let deleteDialog = $state<TreeNode | null>(null);
  let exportDialog = $state<{ paths: string[] } | null>(null);
  let importOpen = $state(false);
  let ExportModalComp = $state<Component<{
    open: boolean;
    tree: TreeNode[];
    initialSelectedPaths?: string[];
    onClose: () => void;
    onFlushSave: () => Promise<void>;
  }> | null>(null);
  let ImportModalComp = $state<Component<{
    open: boolean;
    onClose: () => void;
    onImported: () => Promise<void>;
  }> | null>(null);

  $effect(() => {
    if (exportDialog !== null && !ExportModalComp) {
      void import('./components/ExportModal.svelte')
        .then((m) => {
          ExportModalComp = m.default;
        })
        .catch((err) => {
          handleError(err);
          exportDialog = null;
        });
    }
  });

  $effect(() => {
    if (importOpen && !ImportModalComp) {
      void import('./components/ImportModal.svelte')
        .then((m) => {
          ImportModalComp = m.default;
        })
        .catch((err) => {
          handleError(err);
          importOpen = false;
        });
    }
  });

  let syncUrl = $state(typeof localStorage !== 'undefined' ? (localStorage.getItem('tabliau.syncUrl') ?? 'http://127.0.0.1:3030') : 'http://127.0.0.1:3030');
  let syncToken = $state(typeof localStorage !== 'undefined' ? (localStorage.getItem('tabliau.syncToken') ?? '') : '');
  let syncRunning = $state(false);
  let syncReport = $state<SyncReport | null>(null);
  let syncError = $state<string | null>(null);
  let authOpen = $state(false);
  let authMode = $state<'password' | 'token'>('password');
  let authUsername = $state('');
  let authPassword = $state('');
  let authInput = $state(getWebToken());
  let authBusy = $state(false);
  let authError = $state<string | null>(null);

  let saveTimer: ReturnType<typeof setTimeout> | undefined;
  let titleIpcTimer: ReturnType<typeof setTimeout> | undefined;
  let saveSeq = 0;
  let openSeq = 0;
  let pendingSaveId = 0;
  let titleDirty = false;
  let pendingSave: Promise<void> | null = null;

  $effect(() => {
    if (typeof document !== 'undefined') {
      document.documentElement.dataset.theme = theme;
      document.documentElement.style.setProperty('--accent', accent);
      document.documentElement.style.setProperty('--accent-soft', hexToRgba(accent, theme === 'dark' ? 0.18 : 0.12));
    }
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem('tabliau.theme', theme);
      localStorage.setItem('tabliau.accent', accent);
      localStorage.setItem('tabliau.blockBarPos', blockBarPos);
    }
    if (tabliauApi.isDesktopWindow()) {
      void import('@tauri-apps/api/window')
        .then(({ getCurrentWindow }) => getCurrentWindow().setTheme(theme))
        .catch(() => {});
    }
  });

  $effect(() => {
    const pageTitle = activeDoc?.title?.trim();
    if (!tabliauApi.isDesktopWindow()) return;
    clearTimeout(titleIpcTimer);
    titleIpcTimer = setTimeout(() => {
      void import('@tauri-apps/api/window')
        .then(({ getCurrentWindow }) =>
          getCurrentWindow().setTitle(pageTitle ? `${pageTitle} — Tabliau` : 'Tabliau'),
        )
        .catch(() => {});
    }, 250);
    return () => clearTimeout(titleIpcTimer);
  });

  $effect(() => {
    if (createDialog && createInputEl) createInputEl.focus();
  });

  $effect(() => {
    if (renameDialog && renameInputEl) renameInputEl.focus();
  });

  function findAncestors(nodes: TreeNode[], targetPath: string, acc: string[] = []): string[] | null {
    for (const node of nodes) {
      if (node.rel_path === targetPath) return acc;
      const found = findAncestors(node.children, targetPath, [...acc, node.title]);
      if (found) return found;
    }
    return null;
  }

  const breadcrumb = $derived(
    activePath ? (findAncestors(tree, activePath)?.join(' › ') ?? '') : '',
  );

  function clearSession() {
    clearTimeout(saveTimer);
    saveTimer = undefined;
    saveSeq++;
    openSeq++;
    pendingSaveId++;
    pendingSave = null;
    titleDirty = false;
    me = null;
    tree = [];
    activeDoc = null;
    activePath = null;
    settingsOpen = false;
    shareDialog = null;
    shareUsers = [];
    syncReport = null;
    syncError = null;
    lightbox = null;
    pdfViewer = null;
    createDialog = null;
    renameDialog = null;
    deleteDialog = null;
    exportDialog = null;
    importOpen = false;
    authUsername = '';
    authPassword = '';
    authError = null;
    authInput = '';
    authOpen = true;
  }

  function handleError(err: unknown) {
    if (err instanceof UnauthorizedError) {
      setWebToken('');
      clearSession();
      errorMsg = 'Authentification requise';
      return;
    }
    if (err instanceof ConflictError) {
      errorMsg = err.message;
      return;
    }
    errorMsg = err instanceof Error ? err.message : String(err);
  }

  function findFirstPage(nodes: TreeNode[]): string | null {
    for (const node of nodes) {
      if (node.kind === 'page') return node.rel_path;
      const nested = findFirstPage(node.children);
      if (nested) return nested;
    }
    return null;
  }

  async function refreshTree() {
    tree = await tabliauApi.listTree();
  }

  async function flushSave(relPath: string, doc: PageDoc, refreshSidebar: boolean, durable = false) {
    if (pendingSave) {
      await pendingSave;
    }
    const seq = ++saveSeq;
    const token = ++pendingSaveId;
    saveStatus = 'saving';
    const run = (async () => {
      try {
        const saved = await tabliauApi.savePage(relPath, doc, durable);
        if (seq === saveSeq) {
          saveStatus = 'saved';
          errorMsg = null;
          if (
            activePath === relPath &&
            activeDoc?.meta &&
            saved.meta?.title &&
            activeDoc.meta.title !== saved.meta.title
          ) {
            activeDoc.meta.title = saved.meta.title;
          }
        }
        if (refreshSidebar) void refreshTree().catch(() => {});
      } catch (err) {
        if (seq === saveSeq) {
          saveStatus = 'error';
          handleError(err);
        }
      } finally {
        if (pendingSaveId === token) {
          pendingSave = null;
        }
      }
    })();
    pendingSave = run;
    await run;
  }

  function flushPendingNow(durable = false) {
    if (saveTimer && activePath && activeDoc) {
      clearTimeout(saveTimer);
      saveTimer = undefined;
      const dirtyTitle = titleDirty;
      titleDirty = false;
      void flushSave(activePath, activeDoc, dirtyTitle, durable);
    }
  }

  async function flushPendingAndAwait() {
    while ((saveTimer && activePath && activeDoc) || pendingSave) {
      if (saveTimer && activePath && activeDoc) {
        clearTimeout(saveTimer);
        saveTimer = undefined;
        const dirtyTitle = titleDirty;
        titleDirty = false;
        await flushSave(activePath, activeDoc, dirtyTitle);
      } else if (pendingSave) {
        await pendingSave;
      }
    }
  }

  async function openPage(relPath: string) {
    mobileDrawerOpen = false;
    while ((saveTimer && activePath && activeDoc) || pendingSave) {
      if (saveTimer && activePath && activeDoc) {
        clearTimeout(saveTimer);
        saveTimer = undefined;
        const dirtyTitle = titleDirty;
        titleDirty = false;
        await flushSave(activePath, activeDoc, dirtyTitle);
      } else if (pendingSave) {
        await pendingSave;
      }
    }
    try {
      const seq = ++openSeq;
      errorMsg = null;
      const doc = await tabliauApi.loadPage(relPath);
      if (seq !== openSeq) return;
      activePath = relPath;
      activeDoc = doc;
      saveStatus = 'saved';
      titleDirty = false;
    } catch (err) {
      handleError(err);
    }
  }

  function handleDocChange(next: PageDoc, isTitleEdit = false) {
    activeDoc = next;
    if (isTitleEdit) titleDirty = true;
    const path = activePath;
    if (!path) return;
    saveSeq++;
    saveStatus = 'saving';
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      saveTimer = undefined;
      const dirtyTitle = titleDirty;
      titleDirty = false;
      void flushSave(path, next, dirtyTitle);
    }, 500);
  }

  function handleTitleInput(nextTitle: string) {
    if (!activeDoc) return;
    const nextMeta = activeDoc.meta ? { ...activeDoc.meta, title: nextTitle } : null;
    handleDocChange({ ...activeDoc, title: nextTitle, meta: nextMeta }, true);
  }

  async function submitCreateDialog(event: SubmitEvent) {
    event.preventDefault();
    if (!createDialog) return;
    const title = createDialog.title.trim();
    if (!title) return;
    const { kind, parentRel } = createDialog;
    createDialog = null;
    try {
      if (kind === 'notebook' || kind === 'section') {
        await tabliauApi.createContainer(parentRel, title);
        await refreshTree();
      } else {
        if (saveTimer && activePath && activeDoc) {
          clearTimeout(saveTimer);
          saveTimer = undefined;
          const dirtyTitle = titleDirty;
          titleDirty = false;
          await flushSave(activePath, activeDoc, dirtyTitle);
        } else if (pendingSave) {
          await pendingSave;
        }
        const created = await tabliauApi.createPage(parentRel ?? '', title);
        await refreshTree();
        activePath = created.rel_path;
        activeDoc = created.doc;
        saveStatus = 'saved';
        titleDirty = false;
        mobileDrawerOpen = false;
      }
    } catch (err) {
      handleError(err);
    }
  }

  async function handleToggleSync(node: TreeNode) {
    try {
      await tabliauApi.setNodeSync(node.rel_path, !node.effective_sync);
      await refreshTree();
    } catch (err) {
      handleError(err);
    }
  }

  async function openShareDialog(node: TreeNode) {
    shareDialog = {
      node,
      entries: (node.shared_with ?? []).map((e) => ({ ...e })),
      newUser: '',
      newAccess: 'read',
    };
    if (!tabliauApi.isDesktop()) {
      try {
        shareUsers = await tabliauApi.listShareableUsers(node.rel_path);
      } catch {
        shareUsers = [];
      }
    }
  }

  function addShareEntry() {
    if (!shareDialog) return;
    const uname = shareDialog.newUser.trim().toLowerCase();
    if (!uname) return;
    const filtered = shareDialog.entries.filter((e) => e.username !== uname);
    shareDialog = {
      ...shareDialog,
      entries: [...filtered, { username: uname, access: shareDialog.newAccess }],
      newUser: '',
    };
  }

  function removeShareEntry(username: string) {
    if (!shareDialog) return;
    shareDialog = {
      ...shareDialog,
      entries: shareDialog.entries.filter((e) => e.username !== username),
    };
  }

  async function saveShareDialog(event: SubmitEvent) {
    event.preventDefault();
    if (!shareDialog) return;
    const target = shareDialog.node;
    const entries = shareDialog.entries;
    shareDialog = null;
    try {
      await tabliauApi.setNodeSharing(target.rel_path, entries);
      await refreshTree();
    } catch (err) {
      handleError(err);
    }
  }

  async function submitRenameDialog(event: SubmitEvent) {
    event.preventDefault();
    if (!renameDialog) return;
    const title = renameDialog.title.trim();
    if (!title) return;
    const target = renameDialog.node;
    renameDialog = null;
    try {
      const cleanTitle = await tabliauApi.renameNode(target.rel_path, title);
      await refreshTree();
      if (activePath === target.rel_path && activeDoc) {
        activeDoc = {
          ...activeDoc,
          title: cleanTitle,
          meta: activeDoc.meta ? { ...activeDoc.meta, title: cleanTitle } : activeDoc.meta,
        };
      }
    } catch (err) {
      handleError(err);
    }
  }

  async function confirmDeleteDialog() {
    if (!deleteDialog) return;
    const target = deleteDialog;
    deleteDialog = null;
    try {
      if (saveTimer && activePath && (activePath === target.rel_path || activePath.startsWith(`${target.rel_path}/`))) {
        clearTimeout(saveTimer);
        saveTimer = undefined;
        titleDirty = false;
      }
      if (pendingSave) {
        await pendingSave;
      }
      await tabliauApi.deleteNode(target.rel_path);
      await refreshTree();
      if (activePath === target.rel_path || activePath?.startsWith(`${target.rel_path}/`)) {
        const nextPage = findFirstPage(tree);
        if (nextPage) {
          await openPage(nextPage);
        } else {
          activePath = null;
          activeDoc = null;
        }
      }
    } catch (err) {
      handleError(err);
    }
  }

  async function submitAuth(event: SubmitEvent) {
    event.preventDefault();
    if (authBusy) return;
    authError = null;
    authBusy = true;
    try {
      if (authMode === 'password') {
        const res = await tabliauApi.login(authUsername.trim(), authPassword);
        setWebToken(res.token);
        authPassword = '';
      } else {
        setWebToken(authInput);
      }
      if (!tabliauApi.isDesktop()) {
        me = await tabliauApi.getMe();
      }
      await refreshTree();
      authOpen = false;
      errorMsg = null;
      const first = activePath ?? findFirstPage(tree);
      if (first) await openPage(first);
    } catch (err) {
      if (err instanceof UnauthorizedError) {
        authError = authMode === 'password' ? 'Identifiant ou mot de passe invalide' : 'Jeton invalide';
      } else {
        authError = err instanceof Error ? err.message : String(err);
      }
    } finally {
      authBusy = false;
    }
  }

  async function runSync() {
    if (syncRunning || !syncUrl.trim()) return;
    syncRunning = true;
    syncError = null;
    syncReport = null;
    try {
      if (typeof localStorage !== 'undefined') {
        localStorage.setItem('tabliau.syncUrl', syncUrl.trim());
        localStorage.setItem('tabliau.syncToken', syncToken);
      }
      syncReport = await tabliauApi.syncWithServer(syncUrl.trim(), syncToken);
      await refreshTree();
      if (activePath) await openPage(activePath);
    } catch (err) {
      syncError = err instanceof Error ? err.message : String(err);
    } finally {
      syncRunning = false;
    }
  }

  onMount(async () => {
    try {
      if (!tabliauApi.isDesktop()) {
        me = await tabliauApi.getMe();
      }
      await refreshTree();
      const first = findFirstPage(tree);
      if (first) await openPage(first);
    } catch (err) {
      handleError(err);
    }
  });
</script>

<svelte:window
  onpagehide={() => flushPendingNow(true)}
  onvisibilitychange={() => {
    if (typeof document !== 'undefined' && document.visibilityState === 'hidden') {
      flushPendingNow(true);
    }
  }}
  onkeydown={(e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
      e.preventDefault();
      if (activePath && activeDoc) {
        clearTimeout(saveTimer);
        saveTimer = undefined;
        const dirtyTitle = titleDirty;
        titleDirty = false;
        void flushSave(activePath, activeDoc, dirtyTitle, true);
      }
    }
    if (e.key === 'Escape') {
      lightbox = null;
      pdfViewer = null;
      createDialog = null;
      renameDialog = null;
      deleteDialog = null;
      shareDialog = null;
      if (!syncRunning) {
        settingsOpen = false;
      }
      mobileDrawerOpen = false;
    }
  }}
/>

<div class="workspace">
  <Sidebar
    {tree}
    {activePath}
    collapsed={sidebarCollapsed}
    mobileOpen={mobileDrawerOpen}
    onToggleCollapse={() => (sidebarCollapsed = !sidebarCollapsed)}
    onCloseMobile={() => (mobileDrawerOpen = false)}
    onSelectPage={openPage}
    onCreateNotebook={() => (createDialog = { kind: 'notebook', parentRel: null, title: '' })}
    onCreateSection={(parentRel) => (createDialog = { kind: 'section', parentRel, title: '' })}
    onCreatePage={(parentRel) => (createDialog = { kind: 'page', parentRel, title: '' })}
    onToggleSync={handleToggleSync}
    onShareNode={openShareDialog}
    onRenameNode={(node) => (renameDialog = { node, title: node.title })}
    onDeleteNode={(node) => (deleteDialog = node)}
    onExportNode={(node) => (exportDialog = { paths: [node.rel_path] })}
  />

  <main class="main-area">
    <header class="topbar">
      <button
        type="button"
        class="menu-btn"
        aria-label="Ouvrir la navigation"
        onclick={() => (mobileDrawerOpen = true)}
      >
        ☰
      </button>

      <div class="title-col">
        {#if breadcrumb}
          <div class="crumb">{breadcrumb}</div>
        {/if}
        {#if activeDoc}
          <input
            class="page-title-input"
            type="text"
            value={activeDoc.title ?? ''}
            placeholder="Titre de la page…"
            oninput={(e) => handleTitleInput((e.currentTarget as HTMLInputElement).value)}
          />
        {:else}
          <span class="placeholder-title">Aucune page sélectionnée</span>
        {/if}
      </div>

      <div class="topbar-right">
        <button
          type="button"
          class="chip-btn"
          aria-label={theme === 'light' ? 'Passer au thème sombre' : 'Passer au thème clair'}
          title={theme === 'light' ? 'Passer au thème sombre' : 'Passer au thème clair'}
          onclick={() => (theme = theme === 'light' ? 'dark' : 'light')}
        >
          {theme === 'light' ? '☾' : '☀'}
        </button>
        {#if tabliauApi.isDesktop()}
          <button type="button" class="chip-btn" onclick={() => { syncError = null; settingsTab = 'server'; settingsOpen = true; }}>
            ⇄ Synchro
          </button>
        {/if}
        <button
          type="button"
          class="chip-btn"
          aria-label="Ouvrir les réglages"
          title="Réglages"
          onclick={() => { settingsTab = 'colors'; settingsOpen = true; }}
        >
          ⚙
        </button>
        {#if errorMsg}
          <span class="status error" title={errorMsg}>Erreur</span>
        {:else if !activeDoc}
          <span class="status">Prêt</span>
        {:else if saveStatus === 'saving'}
          <span class="status saving">Sauvegarde…</span>
        {:else}
          <span class="status saved">Enregistré</span>
        {/if}
      </div>
    </header>

    {#if activePath && activeDoc}
      <Canvas
        pagePath={activePath}
        doc={activeDoc}
        {blockBarPos}
        onChangeDoc={(next) => handleDocChange(next, false)}
        onOpenLightbox={(src, alt) => (lightbox = { src, alt })}
        onOpenPdf={(src, title) => (pdfViewer = { src, title })}
        onError={(msg) => (errorMsg = msg)}
      />
    {:else}
      <div class="empty-stage">
        <p>Sélectionnez ou créez une page dans la barre latérale.</p>
      </div>
    {/if}
  </main>
</div>

{#if lightbox}
  <div
    class="tabliau-modal-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label={lightbox.alt}
    tabindex="-1"
    onclick={(e) => { if (e.target === e.currentTarget) lightbox = null; }}
    onkeydown={(e) => { if (e.key === 'Escape') lightbox = null; }}
  >
    <button
      type="button"
      class="lightbox-close"
      aria-label="Fermer l'aperçu"
      onclick={() => (lightbox = null)}
    >
      ×
    </button>
    <img class="lightbox-img" src={lightbox.src} alt={lightbox.alt} />
  </div>
{/if}

{#if pdfViewer}
  <div
    class="tabliau-modal-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label={pdfViewer.title}
    tabindex="-1"
    onclick={(e) => { if (e.target === e.currentTarget) pdfViewer = null; }}
    onkeydown={(e) => { if (e.key === 'Escape') pdfViewer = null; }}
  >
    <div class="tabliau-modal-card pdf-modal">
      <header class="pdf-modal-head">
        <strong>{pdfViewer.title}</strong>
        <div class="pdf-modal-actions">
          <a href={pdfViewer.src} target="_blank" rel="noopener noreferrer">Ouvrir ↗</a>
          <button type="button" aria-label="Fermer le lecteur PDF" onclick={() => (pdfViewer = null)}>×</button>
        </div>
      </header>
      <iframe class="pdf-frame" src={pdfViewer.src} title={pdfViewer.title}></iframe>
    </div>
  </div>
{/if}

{#if createDialog}
  <div
    class="tabliau-modal-backdrop"
    role="dialog"
    aria-modal="true"
    tabindex="-1"
    onclick={(e) => { if (e.target === e.currentTarget) createDialog = null; }}
    onkeydown={(e) => { if (e.key === 'Escape') createDialog = null; }}
  >
    <form class="tabliau-modal-card" {@attach focusTrap} onsubmit={submitCreateDialog}>
      <h3>{createDialog.kind === 'notebook' ? 'Nouveau carnet' : createDialog.kind === 'section' ? 'Nouvelle section' : 'Nouvelle page'}</h3>
      <input bind:this={createInputEl} type="text" placeholder="Nom…" bind:value={createDialog.title} />
      <div class="tabliau-modal-actions">
        <button type="button" onclick={() => (createDialog = null)}>Annuler</button>
        <button type="submit" class="primary">Créer</button>
      </div>
    </form>
  </div>
{/if}

{#if renameDialog}
  <div
    class="tabliau-modal-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label="Renommer"
    tabindex="-1"
    onclick={(e) => { if (e.target === e.currentTarget) renameDialog = null; }}
    onkeydown={(e) => { if (e.key === 'Escape') renameDialog = null; }}
  >
    <form class="tabliau-modal-card" {@attach focusTrap} onsubmit={submitRenameDialog}>
      <h3>Renommer</h3>
      <input bind:this={renameInputEl} type="text" placeholder="Nouveau nom…" bind:value={renameDialog.title} />
      <div class="tabliau-modal-actions">
        <button type="button" onclick={() => (renameDialog = null)}>Annuler</button>
        <button type="submit" class="primary">Enregistrer</button>
      </div>
    </form>
  </div>
{/if}

{#if deleteDialog}
  <div
    class="tabliau-modal-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label="Confirmer la suppression"
    tabindex="-1"
    onclick={(e) => { if (e.target === e.currentTarget) deleteDialog = null; }}
    onkeydown={(e) => { if (e.key === 'Escape') deleteDialog = null; }}
  >
    <div class="tabliau-modal-card" {@attach focusTrap}>
      <h3>Supprimer « {deleteDialog.title} » ?</h3>
      <p class="sync-hint">Cette action supprime l'élément et son contenu sur disque.</p>
      <div class="tabliau-modal-actions">
        <button type="button" onclick={() => (deleteDialog = null)}>Annuler</button>
        <button type="button" class="danger-btn" onclick={confirmDeleteDialog}>Supprimer</button>
      </div>
    </div>
  </div>
{/if}

{#if shareDialog}
  <div
    class="tabliau-modal-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label="Partager"
    tabindex="-1"
    onclick={(e) => { if (e.target === e.currentTarget) shareDialog = null; }}
    onkeydown={(e) => { if (e.key === 'Escape') shareDialog = null; }}
  >
    <form class="tabliau-modal-card" {@attach focusTrap} onsubmit={saveShareDialog}>
      <h3>Partager « {shareDialog.node.title} »</h3>
      <div class="share-add-row">
        <input
          type="text"
          list="tabliau-share-users"
          placeholder="Nom d'utilisateur…"
          bind:value={shareDialog.newUser}
        />
        <select bind:value={shareDialog.newAccess} aria-label="Droit d'accès">
          <option value="read">Lecture</option>
          <option value="write">Écriture</option>
        </select>
        <button type="button" onclick={addShareEntry}>+</button>
      </div>
      <datalist id="tabliau-share-users">
        {#each shareUsers as u (u.username)}
          <option value={u.username}>{u.display_name}</option>
        {/each}
      </datalist>
      {#if shareDialog.entries.length === 0}
        <p class="sync-hint">Aucun partage actif pour cet élément.</p>
      {:else}
        <ul class="share-list">
          {#each shareDialog.entries as entry (entry.username)}
            <li>
              <span>@{entry.username} · <strong>{entry.access === 'write' ? 'Écriture' : 'Lecture'}</strong></span>
              <button type="button" onclick={() => removeShareEntry(entry.username)}>×</button>
            </li>
          {/each}
        </ul>
      {/if}
      <div class="tabliau-modal-actions">
        <button type="button" onclick={() => (shareDialog = null)}>Annuler</button>
        <button type="submit" class="primary">Enregistrer</button>
      </div>
    </form>
  </div>
{/if}

<SettingsModal
  open={settingsOpen}
  initialTab={settingsTab}
  {theme}
  {accent}
  {me}
  bind:syncUrl
  bind:syncToken
  {syncRunning}
  {syncReport}
  {syncError}
  onClose={() => (settingsOpen = false)}
  onChangeTheme={(next) => (theme = next)}
  onChangeAccent={(next) => (accent = next)}
  {blockBarPos}
  onChangeBlockBarPos={(pos) => (blockBarPos = pos)}
  onRunSync={(_url, _tok) => {
    void runSync();
  }}
  onOpenExport={() => {
    settingsOpen = false;
    exportDialog = { paths: tree.map((n) => n.rel_path) };
  }}
  onOpenImport={() => {
    settingsOpen = false;
    importOpen = true;
  }}
  onTokenUpdated={() => {
    void (async () => {
      if (!getWebToken()) {
        clearSession();
        return;
      }
      try {
        me = await tabliauApi.getMe();
        await refreshTree();
        const first = findFirstPage(tree);
        if (first) await openPage(first);
        else {
          activePath = null;
          activeDoc = null;
        }
        settingsOpen = false;
      } catch (err) {
        handleError(err);
      }
    })();
  }}
/>

{#if ExportModalComp}
  <ExportModalComp
    open={exportDialog !== null}
    {tree}
    initialSelectedPaths={exportDialog?.paths ?? []}
    onClose={() => (exportDialog = null)}
    onFlushSave={flushPendingAndAwait}
  />
{/if}

{#if ImportModalComp}
  <ImportModalComp
    open={importOpen}
    onClose={() => (importOpen = false)}
    onImported={async () => {
      await refreshTree();
    }}
  />
{/if}

{#if authOpen}
  <div
    class="tabliau-modal-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label="Connexion au serveur Tabliau"
    tabindex="-1"
    onclick={(e) => { if (e.target === e.currentTarget) authOpen = false; }}
    onkeydown={(e) => { if (e.key === 'Escape') authOpen = false; }}
  >
    <form class="tabliau-modal-card" {@attach focusTrap} onsubmit={submitAuth}>
      <h3>Connexion au serveur</h3>
      {#if authMode === 'password'}
        <input
          type="text"
          autocomplete="username"
          placeholder="Nom d'utilisateur"
          required
          bind:value={authUsername}
        />
        <input
          type="password"
          autocomplete="current-password"
          placeholder="Mot de passe"
          required
          bind:value={authPassword}
        />
      {:else}
        <input type="password" placeholder="Jeton d'accès (TABLIAU_TOKEN)" required bind:value={authInput} />
      {/if}
      {#if authError}
        <p class="sync-feedback error">{authError}</p>
      {/if}
      <div class="tabliau-modal-actions" style="justify-content: space-between; align-items: center;">
        <button
          type="button"
          class="link-toggle"
          onclick={() => { authMode = authMode === 'password' ? 'token' : 'password'; authError = null; }}
        >
          {authMode === 'password' ? 'Utiliser un jeton' : 'Identifiant & mot de passe'}
        </button>
        <div style="display: flex; gap: 0.45rem;">
          <button type="button" onclick={() => (authOpen = false)}>Annuler</button>
          <button type="submit" class="primary" disabled={authBusy}>
            {authBusy ? 'Connexion…' : 'Se connecter'}
          </button>
        </div>
      </div>
    </form>
  </div>
{/if}

<style>
  .workspace {
    display: flex;
    height: 100%;
    width: 100%;
    overflow: hidden;
  }

  .main-area {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    height: 100%;
  }

  .topbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.75rem;
    padding: max(0.6rem, env(safe-area-inset-top)) 1rem 0.6rem;
    background: var(--bg-surface);
    border-bottom: 1px solid var(--border-subtle);
  }

  .menu-btn {
    display: none;
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-primary);
    border-radius: 10px;
    padding: 0.35rem 0.6rem;
    font-size: 0.95rem;
    cursor: pointer;
    flex-shrink: 0;
  }

  .title-col {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .crumb {
    font-size: 0.72rem;
    color: var(--text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .page-title-input {
    width: 100%;
    min-width: 0;
    border: none;
    background: transparent;
    color: var(--text-primary);
    font-size: 1.02rem;
    font-weight: 700;
    padding: 0;
    outline: none;
  }

  .placeholder-title {
    color: var(--text-muted);
    font-size: 0.9rem;
  }

  .topbar-right {
    display: flex;
    align-items: center;
    gap: 0.45rem;
    flex-shrink: 0;
  }

  .chip-btn {
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-primary);
    font-size: 0.78rem;
    padding: 0.28rem 0.65rem;
    border-radius: 999px;
    cursor: pointer;
  }

  .chip-btn:hover {
    border-color: var(--accent);
  }

  .sync-feedback {
    margin: 0;
    font-size: 0.8rem;
  }

  .sync-feedback.error {
    color: var(--danger);
  }

  .sync-hint {
    margin: 0;
    font-size: 0.78rem;
    color: var(--text-muted);
    line-height: 1.4;
  }

  .danger-btn {
    background: var(--danger) !important;
    border-color: var(--danger) !important;
    color: #ffffff !important;
  }

  .share-add-row {
    display: grid;
    grid-template-columns: 1fr auto auto;
    gap: 0.4rem;
  }

  .share-add-row select,
  .share-add-row button {
    background: var(--bg-canvas);
    color: var(--text-primary);
    border: 1px solid var(--border-subtle);
    border-radius: 10px;
    padding: 0.45rem 0.65rem;
    cursor: pointer;
  }

  .share-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
  }

  .share-list li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0.38rem 0.6rem;
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    border-radius: 10px;
    font-size: 0.82rem;
  }

  .share-list li button {
    border: none;
    background: transparent;
    color: var(--danger);
    cursor: pointer;
    font-size: 1rem;
  }

  .status {
    font-size: 0.75rem;
    padding: 0.22rem 0.58rem;
    border-radius: 999px;
    border: 1px solid var(--border-subtle);
  }

  .status.saved {
    color: var(--ok);
  }

  .status.saving {
    color: var(--accent);
  }

  .status.error {
    color: var(--danger);
    border-color: var(--danger);
  }

  .empty-stage {
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--text-muted);
  }

  .lightbox-img {
    max-width: 92vw;
    max-height: 90vh;
    border-radius: 14px;
    box-shadow: var(--shadow-card);
  }

  .lightbox-close {
    position: fixed;
    top: max(1rem, env(safe-area-inset-top));
    right: 1rem;
    width: 36px;
    height: 36px;
    border-radius: 999px;
    border: 1px solid var(--border-subtle);
    background: var(--bg-surface);
    color: var(--text-primary);
    font-size: 1.2rem;
    cursor: pointer;
  }

  .pdf-modal {
    max-width: min(92vw, 960px);
    width: 100%;
    height: 88vh;
    padding: 0.75rem;
    gap: 0.6rem;
  }

  .pdf-modal-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.75rem;
  }

  .pdf-modal-head strong {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 0.92rem;
  }

  .pdf-modal-actions {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    flex-shrink: 0;
  }

  .pdf-modal-actions a {
    font-size: 0.8rem;
    color: var(--accent);
    text-decoration: none;
  }

  .pdf-modal-actions button {
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-primary);
    border-radius: 8px;
    width: 30px;
    height: 30px;
    font-size: 1.05rem;
    cursor: pointer;
  }

  .pdf-frame {
    flex: 1;
    width: 100%;
    border: 1px solid var(--border-subtle);
    border-radius: 10px;
    background: #ffffff;
  }

  .link-toggle {
    border: none;
    background: transparent;
    color: var(--accent);
    font-size: 0.78rem;
    cursor: pointer;
    padding: 0;
  }

  @media (max-width: 768px) {
    .menu-btn {
      display: inline-flex;
      align-items: center;
      justify-content: center;
    }

    .topbar {
      padding: max(0.55rem, env(safe-area-inset-top)) 0.75rem 0.55rem;
    }
  }
</style>
