import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import type {
  BlockKind,
  CreatedPage,
  CreatedUser,
  LoginResponse,
  MeInfo,
  NodeMeta,
  PageDoc,
  SearchHit,
  ShareEntry,
  SyncReport,
  TreeNode,
  UserPublic,
  UserRole,
  VaultInfo,
} from './types';

const WEB_TOKEN_KEY = 'tabliau.webToken';

export class UnauthorizedError extends Error {
  constructor(message = 'Authentification requise') {
    super(message);
    this.name = 'UnauthorizedError';
  }
}

export class ConflictError extends Error {
  serverDoc?: PageDoc;
  constructor(message = 'Conflit de version sur la page', serverDoc?: PageDoc) {
    super(message);
    this.name = 'ConflictError';
    this.serverDoc = serverDoc;
  }
}

const pageEtags = new Map<string, string>();

export function isSafeCredentialUrl(rawUrl: string): boolean {
  try {
    const u = new URL(rawUrl.trim());
    if (u.username || u.password) return false;
    if (u.protocol === 'https:') return true;
    if (u.protocol !== 'http:') return false;
    const h = u.hostname.toLowerCase();
    if (h === 'localhost' || h === '127.0.0.1' || h === '::1' || h === '[::1]') return true;
    if (h.startsWith('10.') || h.startsWith('192.168.')) return true;
    const m = /^172\.(\d+)\./.exec(h);
    if (m) {
      const oct = Number(m[1]);
      if (oct >= 16 && oct <= 31) return true;
    }
    return false;
  } catch {
    return false;
  }
}

export function getWebToken(): string {
  if (typeof localStorage === 'undefined') return '';
  return localStorage.getItem(WEB_TOKEN_KEY) ?? '';
}

export function setWebToken(token: string): void {
  if (typeof localStorage === 'undefined') return;
  const trimmed = token.trim();
  if (trimmed) {
    localStorage.setItem(WEB_TOKEN_KEY, trimmed);
  } else {
    localStorage.removeItem(WEB_TOKEN_KEY);
  }
}

function isTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

function isAndroid(): boolean {
  return typeof navigator !== 'undefined' && /Android/i.test(navigator.userAgent);
}

function uint8ToBase64(bytes: Uint8Array): string {
  const chunkSize = 0x8000;
  const parts: string[] = [];
  for (let i = 0; i < bytes.length; i += chunkSize) {
    parts.push(String.fromCharCode(...bytes.subarray(i, i + chunkSize)));
  }
  return btoa(parts.join(''));
}

async function fetchJson<T>(url: string, init?: RequestInit, timeoutMs = 15_000): Promise<T> {
  if (typeof navigator !== 'undefined' && navigator.onLine === false) {
    throw new Error('Hors-ligne : impossible de joindre le serveur');
  }
  const headers = new Headers(init?.headers);
  const token = getWebToken();
  if (token && !headers.has('Authorization')) {
    headers.set('Authorization', `Bearer ${token}`);
  }

  const controller = new AbortController();
  const extSignal = init?.signal;
  const onExtAbort = () => controller.abort();
  if (extSignal) {
    if (extSignal.aborted) {
      controller.abort();
    } else {
      extSignal.addEventListener('abort', onExtAbort, { once: true });
    }
  }
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  let res: Response;
  try {
    res = await fetch(url, { ...init, headers, signal: controller.signal });
  } catch (err) {
    if (err instanceof DOMException && err.name === 'AbortError') {
      if (extSignal?.aborted) throw err;
      throw new Error('Délai réseau dépassé');
    }
    throw err;
  } finally {
    clearTimeout(timer);
    extSignal?.removeEventListener('abort', onExtAbort);
  }

  if (res.status === 401) {
    throw new UnauthorizedError();
  }
  if (!res.ok) {
    let msg = `HTTP ${res.status}`;
    try {
      const data = (await res.json()) as { error?: string };
      if (data?.error) msg = data.error;
    } catch {
      // ignorer si la réponse n'est pas JSON
    }
    throw new Error(msg);
  }
  if (res.status === 204) {
    return undefined as T;
  }
  return (await res.json()) as T;
}

export const tabliauApi = {
  isDesktop(): boolean {
    return isTauri();
  },

  isDesktopWindow(): boolean {
    if (!isTauri()) return false;
    const ua = typeof navigator !== 'undefined' ? navigator.userAgent : '';
    return !/Android|iPhone|iPad|iPod/i.test(ua);
  },

  async listTree(): Promise<TreeNode[]> {
    if (isTauri()) {
      return invoke<TreeNode[]>('list_tree');
    }
    return fetchJson<TreeNode[]>('/api/tree');
  },

  async createContainer(parentRel: string | null, title: string): Promise<TreeNode> {
    if (isTauri()) {
      return invoke<TreeNode>('create_container', { parentRel, title });
    }
    return fetchJson<TreeNode>('/api/containers', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ parent_rel: parentRel, title }),
    });
  },

  async createPage(parentRel: string, title: string): Promise<CreatedPage> {
    if (isTauri()) {
      return invoke<CreatedPage>('create_page', { parentRel, title });
    }
    return fetchJson<CreatedPage>('/api/pages', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ parent_rel: parentRel, title }),
    });
  },

  async loadPage(relPath: string): Promise<PageDoc> {
    if (isTauri()) {
      return invoke<PageDoc>('load_page', { relPath });
    }
    const headers = new Headers();
    const token = getWebToken();
    if (token) headers.set('Authorization', `Bearer ${token}`);
    const res = await fetch(`/api/page?path=${encodeURIComponent(relPath)}`, { headers });
    if (res.status === 401) throw new UnauthorizedError();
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
    const etag = res.headers.get('etag');
    if (etag) pageEtags.set(relPath, etag);
    return (await res.json()) as PageDoc;
  },

  async savePage(relPath: string, doc: PageDoc, durable = false): Promise<PageDoc> {
    if (isTauri()) {
      return invoke<PageDoc>('save_page', { relPath, doc, durable });
    }
    const headers = new Headers({ 'Content-Type': 'application/json' });
    const token = getWebToken();
    if (token) headers.set('Authorization', `Bearer ${token}`);
    const knownEtag = pageEtags.get(relPath);
    if (knownEtag) headers.set('If-Match', knownEtag);

    const qs = new URLSearchParams({ path: relPath });
    if (durable) qs.set('durable', 'true');
    const res = await fetch(`/api/page?${qs.toString()}`, {
      method: 'PUT',
      headers,
      body: JSON.stringify(doc),
    });
    if (res.status === 401) throw new UnauthorizedError();
    if (res.status === 409) {
      const nextEtag = res.headers.get('etag');
      if (nextEtag) pageEtags.set(relPath, nextEtag);
      let serverDoc: PageDoc | undefined;
      let msg = 'Conflit de version : la page a été modifiée ailleurs';
      try {
        const data = (await res.json()) as { error?: string; server_doc?: PageDoc };
        if (data?.error) msg = data.error;
        if (data?.server_doc) serverDoc = data.server_doc;
      } catch {
        // ignore
      }
      throw new ConflictError(msg, serverDoc);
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
    const nextEtag = res.headers.get('etag');
    if (nextEtag) pageEtags.set(relPath, nextEtag);
    return (await res.json()) as PageDoc;
  },

  async storePageAsset(relPath: string, bytes: Uint8Array, ext: string): Promise<string> {
    const payload =
      bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength
        ? bytes
        : bytes.slice();
    if (isTauri()) {
      if (isAndroid()) {
        return invoke<string>('store_page_asset', {
          relPath,
          ext,
          dataBase64: uint8ToBase64(payload),
        });
      }
      return invoke<string>('store_page_asset', payload, {
        headers: {
          'x-tabliau-path': encodeURIComponent(relPath),
          'x-tabliau-ext': ext,
        },
      });
    }
    const body = payload.slice();
    const data = await fetchJson<{ asset: string }>(
      `/api/assets?path=${encodeURIComponent(relPath)}&ext=${encodeURIComponent(ext)}`,
      {
        method: 'POST',
        body,
      },
      60_000,
    );
    return data.asset;
  },

  async resolveAssetUrl(relPath: string, asset: string): Promise<string> {
    const qs = new URLSearchParams({ path: relPath, asset }).toString();
    if (isTauri()) {
      const base = convertFileSrc('', 'tabliau-asset').replace(/\/+$/, '');
      return `${base}/?${qs}`;
    }
    return `/api/assets?${qs}`;
  },

  async searchPages(query: string, limit = 25, signal?: AbortSignal): Promise<SearchHit[]> {
    if (isTauri()) {
      return invoke<SearchHit[]>('search_pages', { query, limit });
    }
    return fetchJson<SearchHit[]>(
      `/api/search?q=${encodeURIComponent(query)}&limit=${encodeURIComponent(String(limit))}`,
      signal ? { signal } : undefined,
    );
  },

  async enrichUrl(relPath: string, url: string): Promise<BlockKind> {
    if (isTauri()) {
      return invoke<BlockKind>('enrich_url', { relPath, url });
    }
    return fetchJson<BlockKind>('/api/enrich', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ path: relPath, url }),
    });
  },

  async syncWithServer(serverUrl: string, token?: string): Promise<SyncReport> {
    if (!isTauri()) {
      throw new Error('La synchronisation bidirectionnelle est réservée au mode Desktop/Mobile');
    }
    return invoke<SyncReport>('sync_with_server', {
      serverUrl,
      token: token?.trim() ? token.trim() : null,
    });
  },

  async setNodeSync(relPath: string, sync: boolean | null): Promise<NodeMeta> {
    if (isTauri()) {
      return invoke<NodeMeta>('set_node_sync', { relPath, sync });
    }
    return fetchJson<NodeMeta>('/api/node/sync', {
      method: 'PATCH',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ path: relPath, sync }),
    });
  },

  async renameNode(relPath: string, title: string): Promise<string> {
    if (isTauri()) {
      return invoke<string>('rename_node', { relPath, title });
    }
    const res = await fetchJson<{ title: string }>('/api/node/rename', {
      method: 'PATCH',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ path: relPath, title }),
    });
    return res.title || title;
  },

  async deleteNode(relPath: string): Promise<void> {
    if (isTauri()) {
      await invoke('delete_node', { relPath });
      return;
    }
    await fetchJson(`/api/node?path=${encodeURIComponent(relPath)}`, {
      method: 'DELETE',
    });
  },

  async setNodeSharing(relPath: string, sharedWith: ShareEntry[]): Promise<NodeMeta> {
    if (isTauri()) {
      return invoke<NodeMeta>('set_node_sharing', { relPath, sharedWith });
    }
    return fetchJson<NodeMeta>('/api/node/share', {
      method: 'PATCH',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ path: relPath, shared_with: sharedWith }),
    });
  },

  async getVaultInfo(): Promise<VaultInfo | null> {
    if (!isTauri()) return null;
    return invoke<VaultInfo>('get_vault_info');
  },

  async getMe(): Promise<MeInfo | null> {
    if (isTauri()) return null;
    return fetchJson<MeInfo>('/api/me');
  },

  async listShareableUsers(relPath?: string): Promise<Array<{ username: string; display_name: string }>> {
    if (isTauri()) return [];
    const qs = relPath ? `?path=${encodeURIComponent(relPath)}` : '';
    return fetchJson<Array<{ username: string; display_name: string }>>(`/api/users${qs}`);
  },

  async login(username: string, password: string, baseUrl?: string): Promise<LoginResponse> {
    const cleanBase = baseUrl ? baseUrl.trim().replace(/\/+$/, '') : '';
    if (cleanBase && !isSafeCredentialUrl(cleanBase)) {
      throw new Error('HTTPS requis pour envoyer des identifiants vers un serveur distant.');
    }
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 15_000);
    let res: Response;
    try {
      res = await fetch(`${cleanBase}/api/login`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ username, password }),
        signal: controller.signal,
      });
    } catch (err) {
      if (err instanceof DOMException && err.name === 'AbortError') {
        throw new Error('Délai réseau dépassé');
      }
      throw err;
    } finally {
      clearTimeout(timer);
    }
    if (!res.ok) {
      let msg = `HTTP ${res.status}`;
      try {
        const data = (await res.json()) as { error?: string };
        if (data?.error) msg = data.error;
      } catch {
        // ignore
      }
      if (res.status === 401) throw new UnauthorizedError(msg);
      throw new Error(msg);
    }
    return (await res.json()) as LoginResponse;
  },

  async logout(): Promise<void> {
    const token = getWebToken();
    if (!isTauri()) {
      try {
        await fetch('/api/logout', {
          method: 'POST',
          headers: token ? { Authorization: `Bearer ${token}` } : undefined,
        });
      } catch {
        // best effort
      }
    }
    setWebToken('');
  },

  async listAdminUsers(): Promise<UserPublic[]> {
    return fetchJson<UserPublic[]>('/api/admin/users');
  },

  async createAdminUser(
    username: string,
    displayName: string,
    role: UserRole,
    password?: string,
  ): Promise<CreatedUser> {
    return fetchJson<CreatedUser>('/api/admin/users', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        username,
        display_name: displayName,
        role,
        password: password?.trim() ? password : null,
      }),
    });
  },

  async setAdminUserPassword(id: string, password: string): Promise<void> {
    await fetchJson('/api/admin/users/password', {
      method: 'PATCH',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ id, password }),
    });
  },

  async deleteAdminUser(id: string): Promise<void> {
    await fetchJson(`/api/admin/users?id=${encodeURIComponent(id)}`, {
      method: 'DELETE',
    });
  },

  async gcVaultAssets(): Promise<number> {
    if (isTauri()) {
      return invoke<number>('gc_vault_assets');
    }
    const data = await fetchJson<{ removed: number }>('/api/admin/gc', {
      method: 'POST',
    });
    return data.removed;
  },
};

function randomUlidSuffix(): string {
  const alphabet = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
  let suffix = '';
  const bytes = new Uint8Array(10);
  crypto.getRandomValues(bytes);
  for (const b of bytes) {
    suffix += alphabet[b % alphabet.length];
  }
  return suffix;
}

export function generateBlockId(): string {
  return `b_${randomUlidSuffix()}`;
}

export function generateEdgeId(): string {
  return `e_${randomUlidSuffix()}`;
}
