<script lang="ts">
  import { tabliauApi } from '../lib/api';
  import { importBackupDesktop, importBackupZipBytes } from '../lib/exportImport';
  import { focusTrap } from '../lib/focusTrap';
  import type { ImportReport } from '../lib/types';

  interface Props {
    open: boolean;
    onClose: () => void;
    onImported: () => Promise<void>;
  }

  let { open, onClose, onImported }: Props = $props();

  let mode = $state<'zip' | 'folder'>('zip');
  let importing = $state(false);
  let errorMsg = $state<string | null>(null);
  let report = $state<ImportReport | null>(null);
  let fileInputEl = $state<HTMLInputElement | undefined>(undefined);

  const isDesktopWin = $derived(tabliauApi.isDesktopWindow());

  function formatBytes(bytes: number): string {
    if (bytes < 1024) return `${bytes} o`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} Ko`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} Mo`;
  }

  $effect(() => {
    if (!open) return;
    mode = 'zip';
    importing = false;
    errorMsg = null;
    report = null;
  });

  async function handleDesktopImport() {
    if (importing) return;
    importing = true;
    errorMsg = null;
    report = null;
    try {
      const res = await importBackupDesktop(mode);
      if (res) {
        report = res;
        await onImported();
      }
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : String(err);
    } finally {
      importing = false;
    }
  }

  async function handleMobileFileChange(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file || importing) return;
    importing = true;
    errorMsg = null;
    report = null;
    try {
      const buf = await file.arrayBuffer();
      const res = await importBackupZipBytes(new Uint8Array(buf));
      report = res;
      await onImported();
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : String(err);
    } finally {
      importing = false;
    }
  }
</script>

{#if open}
  <div
    class="tabliau-modal-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label="Importer une sauvegarde"
    tabindex="-1"
    onclick={(e) => { if (e.target === e.currentTarget && !importing) onClose(); }}
    onkeydown={(e) => { if (e.key === 'Escape' && !importing) onClose(); }}
  >
    <div class="tabliau-modal-card import-card" {@attach focusTrap}>
      <header class="import-header">
        <h3>Importer une sauvegarde</h3>
        <button
          type="button"
          class="close-btn"
          aria-label="Fermer l’import"
          disabled={importing}
          onclick={onClose}
        >
          ×
        </button>
      </header>

      <div class="import-body">
        {#if isDesktopWin}
          <div class="format-group">
            <span class="field-label">Source de la sauvegarde</span>
            <div class="seg-row">
              <button
                type="button"
                class={mode === 'zip' ? 'active' : undefined}
                disabled={importing}
                onclick={() => (mode = 'zip')}
              >
                Archive ZIP (.zip)
              </button>
              <button
                type="button"
                class={mode === 'folder' ? 'active' : undefined}
                disabled={importing}
                onclick={() => (mode = 'folder')}
              >
                Dossier local
              </button>
            </div>
          </div>
        {:else}
          <p class="hint">
            Sélectionnez une archive <code>.zip</code> générée par Tabliau depuis le stockage de votre appareil.
          </p>
        {/if}

        <p class="hint">
          Les carnets existants ne sont jamais écrasés : en cas de conflit de nom, un suffixe <code>-import</code> est ajouté automatiquement.
        </p>

        <input
          bind:this={fileInputEl}
          type="file"
          accept=".zip,application/zip"
          class="sr-only-input"
          onchange={handleMobileFileChange}
        />

        {#if errorMsg}
          <p class="feedback error">{errorMsg}</p>
        {:else if report}
          <div class="feedback ok report-box">
            <div>
              <strong>Import terminé</strong> — {report.notebooks_imported} carnet(s) · {report.files_imported} fichier(s) · {formatBytes(report.total_bytes)}
            </div>
            {#if report.imported_paths.length > 0}
              <div class="dest-line">
                Carnets ajoutés : <code>{report.imported_paths.join(', ')}</code>
              </div>
            {/if}
          </div>
        {/if}
      </div>

      <footer class="tabliau-modal-actions">
        <button type="button" disabled={importing} onclick={onClose}>Fermer</button>
        {#if isDesktopWin}
          <button type="button" class="primary" disabled={importing} onclick={handleDesktopImport}>
            {importing ? 'Import en cours…' : 'Choisir et importer…'}
          </button>
        {:else}
          <button
            type="button"
            class="primary"
            disabled={importing}
            onclick={() => fileInputEl?.click()}
          >
            {importing ? 'Import en cours…' : 'Choisir une archive ZIP…'}
          </button>
        {/if}
      </footer>
    </div>
  </div>
{/if}

<style>
  .import-card {
    max-width: 460px;
    max-height: 85vh;
    overflow: hidden;
  }

  .import-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .import-header h3 {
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

  .import-body {
    display: flex;
    flex-direction: column;
    gap: 0.7rem;
    overflow-y: auto;
  }

  .field-label {
    font-size: 0.78rem;
    font-weight: 600;
    color: var(--text-muted);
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
    font-size: 0.78rem;
    color: var(--text-muted);
    line-height: 1.45;
  }

  .sr-only-input {
    display: none;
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
    word-break: break-word;
    color: var(--text-muted);
  }
</style>
