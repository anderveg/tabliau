import { invoke } from '@tauri-apps/api/core';
import type { ExportReport, ImportReport } from './types';

function isTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

function isAndroid(): boolean {
  return typeof navigator !== 'undefined' && /Android/i.test(navigator.userAgent);
}

function isDesktopWindow(): boolean {
  if (!isTauri()) return false;
  return !isAndroid() && !(typeof navigator !== 'undefined' && /iPhone|iPad|iPod/i.test(navigator.userAgent));
}

function getWebToken(): string {
  if (typeof localStorage === 'undefined') return '';
  return localStorage.getItem('tabliau.webToken') ?? '';
}

function uint8ToBase64(bytes: Uint8Array): string {
  const chunkSize = 0x8000;
  const parts: string[] = [];
  for (let i = 0; i < bytes.length; i += chunkSize) {
    parts.push(String.fromCharCode(...bytes.subarray(i, i + chunkSize)));
  }
  return btoa(parts.join(''));
}

export function suggestedExportFilename(paths: string[], dateStr?: string): string {
  const date = dateStr ?? new Date().toISOString().slice(0, 10);
  if (paths.length === 1) {
    const seg = paths[0].split('/').filter(Boolean).pop() ?? 'carnet';
    const slug =
      seg
        .normalize('NFD')
        .replace(/[\u0300-\u036f]/g, '')
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, '-')
        .replace(/^-+|-+$/g, '')
        .slice(0, 80) || 'carnet';
    return `${slug}-${date}.zip`;
  }
  return `tabliau-export-${date}.zip`;
}

export async function exportNotebooks(
  paths: string[],
  mode: 'zip' | 'folder',
): Promise<ExportReport | null> {
  if (paths.length === 0) {
    throw new Error('Aucun carnet sélectionné');
  }
  const defaultName = suggestedExportFilename(paths);

  if (isDesktopWindow()) {
    if (mode === 'folder') {
      const destDir = await invoke<string | null>('pick_export_folder');
      if (!destDir) return null;
      return invoke<ExportReport>('export_notebooks_to_dir', { paths, destDir });
    }
    const destFile = await invoke<string | null>('pick_export_zip_file', { defaultName });
    if (!destFile) return null;
    return invoke<ExportReport>('export_notebooks_to_zip', { paths, destFile });
  }

  if (isTauri()) {
    return invoke<ExportReport>('export_notebooks_zip_mobile', { paths });
  }

  if (typeof navigator !== 'undefined' && navigator.onLine === false) {
    throw new Error('Hors-ligne : impossible de joindre le serveur');
  }
  const headers = new Headers({ 'Content-Type': 'application/json' });
  const token = getWebToken();
  if (token) {
    headers.set('Authorization', `Bearer ${token}`);
  }

  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 120_000);
  let res: Response;
  try {
    res = await fetch('/api/export', {
      method: 'POST',
      headers,
      body: JSON.stringify({ paths }),
      signal: controller.signal,
    });
  } catch (err) {
    if (err instanceof DOMException && err.name === 'AbortError') {
      throw new Error('Délai réseau dépassé lors de l’export');
    }
    throw err;
  } finally {
    clearTimeout(timer);
  }

  if (res.status === 401) {
    const err = new Error('Authentification requise');
    err.name = 'UnauthorizedError';
    throw err;
  }
  if (!res.ok) {
    let msg = `HTTP ${res.status}`;
    try {
      const data = (await res.json()) as { error?: string };
      if (data?.error) msg = data.error;
    } catch {
      // ignore
    }
    throw new Error(msg);
  }

  const disp = res.headers.get('content-disposition') ?? '';
  const match = /filename="([^"]+)"/i.exec(disp);
  const filename = match?.[1] || defaultName;

  type SaveFilePickerFn = (opts: {
    suggestedName?: string;
    types?: Array<{ description?: string; accept: Record<string, string[]> }>;
  }) => Promise<{
    createWritable: () => Promise<{ write: (data: Blob) => Promise<void>; close: () => Promise<void> }>;
  }>;

  const picker = (window as unknown as { showSaveFilePicker?: SaveFilePickerFn }).showSaveFilePicker;
  if (typeof picker === 'function') {
    try {
      const handle = await picker({
        suggestedName: filename,
        types: [{ description: 'Archive ZIP', accept: { 'application/zip': ['.zip'] } }],
      });
      const writable = await handle.createWritable();
      if (res.body && typeof res.body.pipeTo === 'function') {
        await res.body.pipeTo(writable as unknown as WritableStream<Uint8Array>);
      } else {
        const blob = await res.blob();
        await writable.write(blob);
        await writable.close();
      }
      return {
        nodes_exported: paths.length,
        files_exported: 0,
        total_bytes: Number(res.headers.get('content-length') ?? 0) || 0,
        destination: filename,
      };
    } catch (err) {
      if (err instanceof DOMException && err.name === 'AbortError') {
        return null;
      }
    }
  }

  const blob = await res.blob();
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = filename;
  document.body.appendChild(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);

  return {
    nodes_exported: paths.length,
    files_exported: 0,
    total_bytes: blob.size,
    destination: filename,
  };
}

export async function shareNotebooksZipMobile(paths: string[]): Promise<boolean> {
  if (!isTauri() || isDesktopWindow() || paths.length === 0) return false;
  if (typeof navigator === 'undefined' || typeof navigator.share !== 'function') return false;
  const filename = suggestedExportFilename(paths);
  const buffer = await invoke<ArrayBuffer>('export_notebooks_zip_bytes', { paths });
  const file = new File([buffer], filename, { type: 'application/zip' });
  if (typeof navigator.canShare === 'function' && !navigator.canShare({ files: [file] })) {
    return false;
  }
  await navigator.share({ files: [file], title: filename });
  return true;
}

export async function importBackupDesktop(mode: 'zip' | 'folder'): Promise<ImportReport | null> {
  if (!isDesktopWindow()) {
    throw new Error('La sélection de chemin local est réservée au client Desktop');
  }
  if (mode === 'folder') {
    const srcDir = await invoke<string | null>('pick_import_folder');
    if (!srcDir) return null;
    return invoke<ImportReport>('import_backup_from_dir', { srcDir });
  }
  const srcFile = await invoke<string | null>('pick_import_zip_file');
  if (!srcFile) return null;
  return invoke<ImportReport>('import_backup_from_zip', { srcFile });
}

export async function importBackupZipBytes(bytes: Uint8Array): Promise<ImportReport> {
  if (!isTauri()) {
    throw new Error('L’import de sauvegarde locale est réservé aux clients Desktop et Android');
  }
  const payload =
    bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength
      ? bytes
      : bytes.slice();
  if (isAndroid()) {
    try {
      return await invoke<ImportReport>('import_backup_zip_bytes', payload);
    } catch {
      return invoke<ImportReport>('import_backup_zip_bytes', {
        dataBase64: uint8ToBase64(payload),
      });
    }
  }
  return invoke<ImportReport>('import_backup_zip_bytes', payload);
}
