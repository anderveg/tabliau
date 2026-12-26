<script lang="ts">
  import { tabliauApi } from '../lib/api';
  import { exportNotebooks, shareNotebooksZipMobile } from '../lib/exportImport';
  import { focusTrap } from '../lib/focusTrap';
  import type { ExportReport, TreeNode } from '../lib/types';

  interface Props {
    open: boolean;
    tree: TreeNode[];
    initialSelectedPaths?: string[];
    onClose: () => void;
    onFlushSave: () => Promise<void>;
  }

  let {
    open,
    tree,
    initialSelectedPaths = [],
    onClose,
    onFlushSave,
  }: Props = $props();

  let selected = $state<string[]>([]);
  let mode = $state<'zip' | 'folder'>('zip');
  let exporting = $state(false);
  let errorMsg = $state<string | null>(null);
  let report = $state<ExportReport | null>(null);

  const notebookRows = $derived(
    tree.map((nb) => ({
      nb,
      checked: selected.includes(nb.rel_path),
      pages: countPages(nb),
    })),
  );
  const isDesktopWin = $derived(tabliauApi.isDesktopWindow());
  const isMobileTauri = $derived(tabliauApi.isDesktop() && !tabliauApi.isDesktopWindow());
  const canShareMobile = $derived(
    isMobileTauri && typeof navigator !== 'undefined' && typeof navigator.share === 'function',
  );

  function countPages(node: TreeNode): number {
    let total = node.kind === 'page' ? 1 : 0;
    for (const child of node.children) {
      total += countPages(child);
    }
    return total;
  }

  function formatBytes(bytes: number): string {
    if (bytes < 1024) return `${bytes} o`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} Ko`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} Mo`;
  }

  $effect(() => {
    if (!open) return;
    errorMsg = null;
    report = null;
    exporting = false;
    mode = 'zip';
    if (initialSelectedPaths.length > 0) {
      selected = [...initialSelectedPaths];
    } else {
      selected = tree.map((n) => n.rel_path);
    }
  });

  function togglePath(relPath: string) {
    if (selected.includes(relPath)) {
      selected = selected.filter((p) => p !== relPath);
    } else {
      selected = [...selected, relPath];
    }
  }

  async function handleExport() {
    if (exporting || selected.length === 0) return;
    exporting = true;
    errorMsg = null;
    report = null;
    try {
      await onFlushSave();
      const res = await exportNotebooks(selected, isDesktopWin ? mode : 'zip');
      if (res) {
        report = res;
      }
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : String(err);
    } finally {
      exporting = false;
    }
  }

  async function handleMobileShare() {
    if (exporting || selected.length === 0) return;
    exporting = true;
    errorMsg = null;
    try {
      await onFlushSave();
      const ok = await shareNotebooksZipMobile(selected);
      if (!ok) {
        errorMsg = 'Le partage natif n’est pas disponible sur cet appareil.';
      }
    } catch (err) {
      if (!(err instanceof DOMException && err.name === 'AbortError')) {
        errorMsg = err instanceof Error ? err.message : String(err);
      }
    } finally {
      exporting = false;
    }
  }
</script>

{#if open}
  <div
    class="tabliau-modal-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label="Exporter des carnets"
    tabindex="-1"
    onclick={(e) => { if (e.target === e.currentTarget && !exporting) onClose(); }}
    onkeydown={(e) => { if (e.key === 'Escape' && !exporting) onClose(); }}
  >
    <div class="tabliau-modal-card export-card" {@attach focusTrap}>
      <header class="export-header">
        <h3>Exporter des carnets</h3>
        <button
          type="button"
          class="close-btn"
          aria-label="Fermer l’export"
          disabled={exporting}
          onclick={onClose}
        >
          ×
        </button>
      </header>

      <div class="export-body">
        <div class="select-head">
          <span class="field-label">Carnets à inclure</span>
          <div class="quick-links">
            <button type="button" class="mini-link" onclick={() => (selected = tree.map((n) => n.rel_path))}>
              Tout
            </button>
            <button type="button" class="mini-link" onclick={() => (selected = [])}>
              Aucun
            </button>
          </div>
        </div>

        {#if tree.length === 0}
          <p class="hint">Aucun carnet disponible dans le coffre.</p>
        {:else}
          <ul class="notebook-list">
            {#each notebookRows as row (row.nb.rel_path)}
              <li>
                <label class={['nb-row', row.checked && 'checked']}>
                  <input
                    type="checkbox"
                    checked={row.checked}
                    disabled={exporting}
                    onchange={() => togglePath(row.nb.rel_path)}
                  />
                  <span class="nb-title">{row.nb.title}</span>
                  <span class="nb-meta">{row.pages} page{row.pages > 1 ? 's' : ''}</span>
                </label>
              </li>
            {/each}
          </ul>
        {/if}

        <p class="hint">
          Contenu exporté : Markdown (<code>index.md</code>), toile (<code>canvas.json</code>), métadonnées (<code>_node.toml</code>) et médias (<code>assets/</code>).
        </p>

        {#if isDesktopWin}
          <div class="format-group">
            <span class="field-label">Format de sauvegarde</span>
            <div class="seg-row">
              <button
                type="button"
                class={mode === 'zip' ? 'active' : undefined}
                disabled={exporting}
                onclick={() => (mode = 'zip')}
              >
                Archive ZIP (.zip)
              </button>
              <button
                type="button"
                class={mode === 'folder' ? 'active' : undefined}
                disabled={exporting}
                onclick={() => (mode = 'folder')}
              >
                Dossier local (fichiers bruts)
              </button>
            </div>
          </div>
        {/if}

        {#if errorMsg}
          <p class="feedback error">{errorMsg}</p>
        {:else if report}
          <div class="feedback ok report-box">
            <div>
              <strong>Export terminé</strong> — {report.nodes_exported} carnet(s) ·
              {#if report.files_exported > 0}
                {report.files_exported} fichier(s) ·
              {/if}
              {formatBytes(report.total_bytes)}
            </div>
            {#if report.destination}
              <div class="dest-line"><code>{report.destination}</code></div>
            {/if}
          </div>
        {/if}
      </div>

      <footer class="tabliau-modal-actions">
        {#if canShareMobile}
          <button type="button" disabled={exporting || selected.length === 0} onclick={handleMobileShare}>
            Partager…
          </button>
        {/if}
        <button type="button" disabled={exporting} onclick={onClose}>Fermer</button>
        <button
          type="button"
          class="primary"
          disabled={exporting || selected.length === 0}
          onclick={handleExport}
        >
          {exporting ? 'Export en cours…' : 'Exporter'}
        </button>
      </footer>
    </div>
  </div>
{/if}

<style>
  .export-card {
    max-width: 480px;
    max-height: 86vh;
    overflow: hidden;
  }

  .export-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .export-header h3 {
    margin: 0;
  }

  .close-btn {
    border: 1px solid var(--border-subtle);
    background: transparent;
    color: var(--text-primary);
    border-radius: 8px;
    width: 30px;
    height: 30px;
    cursor: pointer;
    font-size: 1.05rem;
  }

  .export-body {
    display: flex;
    flex-direction: column;
    gap: 0.7rem;
    overflow-y: auto;
    padding-right: 0.15rem;
  }

  .select-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .field-label {
    font-size: 0.78rem;
    font-weight: 600;
    color: var(--text-muted);
  }

  .quick-links {
    display: flex;
    gap: 0.35rem;
  }

  .mini-link {
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-muted);
    border-radius: 6px;
    padding: 0.15rem 0.5rem;
    font-size: 0.74rem;
    cursor: pointer;
  }

  .mini-link:hover {
    color: var(--text-primary);
    border-color: var(--accent);
  }

  .notebook-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
    max-height: 220px;
    overflow-y: auto;
  }

  .nb-row {
    display: flex;
    align-items: center;
    gap: 0.55rem;
    padding: 0.45rem 0.65rem;
    border-radius: 10px;
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    cursor: pointer;
    font-size: 0.85rem;
  }

  .nb-row.checked {
    border-color: var(--accent);
    background: var(--accent-soft);
  }

  .nb-title {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
  }

  .nb-meta {
    font-size: 0.74rem;
    color: var(--text-muted);
    flex-shrink: 0;
  }

  .format-group {
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
  }

  .seg-row {
    display: flex;
    gap: 0.45rem;
    flex-wrap: wrap;
  }

  .seg-row button {
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-primary);
    border-radius: 10px;
    padding: 0.4rem 0.75rem;
    font-size: 0.82rem;
    cursor: pointer;
  }

  .seg-row button.active {
    border-color: var(--accent);
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }

  .hint {
    margin: 0;
    font-size: 0.76rem;
    color: var(--text-muted);
    line-height: 1.4;
  }

  .feedback {
    margin: 0;
    font-size: 0.8rem;
  }

  .feedback.error {
    color: var(--danger);
  }

  .report-box {
    background: var(--accent-soft);
    border: 1px solid var(--accent);
    border-radius: 10px;
    padding: 0.55rem 0.7rem;
    color: var(--text-primary);
    display: flex;
    flex-direction: column;
    gap: 0.25rem;
  }

  .dest-line {
    font-size: 0.74rem;
    word-break: break-all;
    color: var(--text-muted);
  }
</style>
