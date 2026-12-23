<script lang="ts">
  import { getWebToken, setWebToken, tabliauApi } from '../lib/api';
  import type { BlockBarPosition, CreatedUser, MeInfo, SettingsTab, SyncReport, UserPublic, UserRole, VaultInfo } from '../lib/types';

  interface Props {
    open: boolean;
    initialTab?: SettingsTab;
    theme: 'light' | 'dark';
    accent: string;
    blockBarPos: BlockBarPosition;
    me: MeInfo | null;
    syncUrl: string;
    syncToken: string;
    syncRunning: boolean;
    syncReport: SyncReport | null;
    syncError: string | null;
    onClose: () => void;
    onChangeTheme: (next: 'light' | 'dark') => void;
    onChangeAccent: (next: string) => void;
    onChangeBlockBarPos: (next: BlockBarPosition) => void;
    onRunSync: (url: string, token: string) => void;
    onTokenUpdated: () => void;
  }

  let {
    open,
    initialTab = 'colors',
    theme,
    accent,
    blockBarPos,
    me,
    syncUrl = $bindable(),
    syncToken = $bindable(),
    syncRunning,
    syncReport,
    syncError,
    onClose,
    onChangeTheme,
    onChangeAccent,
    onChangeBlockBarPos,
    onRunSync,
    onTokenUpdated,
  }: Props = $props();

  const ACCENT_PRESETS = [
    { name: 'Sauge', hex: '#3d7a5a' },
    { name: 'Ardoise', hex: '#3b6998' },
    { name: 'Terracotta', hex: '#b85c38' },
    { name: 'Prune', hex: '#7c5295' },
    { name: 'Ambre', hex: '#b07d2b' },
  ];

  let activeTab = $state<SettingsTab>('colors');
  let vaultInfo = $state<VaultInfo | null>(null);
  let webTokenInput = $state(getWebToken());
  let webLoginUser = $state('');
  let webLoginPass = $state('');
  let webLoginError = $state<string | null>(null);
  let webLoginBusy = $state(false);
  let showTokenField = $state(false);

  let syncLoginUser = $state('');
  let syncLoginPass = $state('');
  let syncLoginBusy = $state(false);
  let syncLoginError = $state<string | null>(null);
  let showSyncLogin = $state(false);

  let adminUsers = $state<UserPublic[]>([]);
  let adminLoading = $state(false);
  let adminError = $state<string | null>(null);
  let newUsername = $state('');
  let newDisplayName = $state('');
  let newPassword = $state('');
  let newRole = $state<UserRole>('user');
  let createdTokenInfo = $state<CreatedUser | null>(null);
  let copied = $state(false);
  let pwEditUser = $state<{ id: string; username: string; password: string } | null>(null);
  let gcRunning = $state(false);
  let gcMessage = $state<string | null>(null);

  async function handleRunGc() {
    if (gcRunning) return;
    if (!window.confirm('Supprimer les assets orphelins de plus d’une heure ?')) return;
    gcRunning = true;
    gcMessage = null;
    try {
      const removed = await tabliauApi.gcVaultAssets();
      gcMessage = removed > 0
        ? `${removed} asset(s) orphelin(s) supprimé(s).`
        : 'Aucun asset orphelin détecté.';
    } catch (err) {
      gcMessage = err instanceof Error ? err.message : String(err);
    } finally {
      gcRunning = false;
    }
  }

  const showAdminTab = $derived(!tabliauApi.isDesktop() && me?.role === 'admin');

  $effect(() => {
    if (!open) return;
    activeTab = initialTab;
    webTokenInput = getWebToken();
    webLoginError = null;
    syncLoginError = null;
    createdTokenInfo = null;
    adminError = null;
    pwEditUser = null;
    if (tabliauApi.isDesktop()) {
      tabliauApi.getVaultInfo().then((info) => (vaultInfo = info)).catch(() => {});
    }
    if (!tabliauApi.isDesktop() && me?.role === 'admin') {
      void loadUsers();
    }
  });

  async function loadUsers() {
    adminLoading = true;
    adminError = null;
    try {
      adminUsers = await tabliauApi.listAdminUsers();
    } catch (err) {
      adminError = err instanceof Error ? err.message : String(err);
    } finally {
      adminLoading = false;
    }
  }

  async function handleCreateUser(event: SubmitEvent) {
    event.preventDefault();
    if (!newUsername.trim()) return;
    adminError = null;
    createdTokenInfo = null;
    try {
      const created = await tabliauApi.createAdminUser(
        newUsername.trim(),
        newDisplayName.trim(),
        newRole,
        newPassword || undefined,
      );
      createdTokenInfo = created;
      newUsername = '';
      newDisplayName = '';
      newPassword = '';
      newRole = 'user';
      await loadUsers();
    } catch (err) {
      adminError = err instanceof Error ? err.message : String(err);
    }
  }

  async function handleSaveUserPassword(event: SubmitEvent) {
    event.preventDefault();
    if (!pwEditUser || !pwEditUser.password) return;
    adminError = null;
    try {
      await tabliauApi.setAdminUserPassword(pwEditUser.id, pwEditUser.password);
      pwEditUser = null;
      await loadUsers();
    } catch (err) {
      adminError = err instanceof Error ? err.message : String(err);
    }
  }

  async function handleWebPasswordLogin(event: SubmitEvent) {
    event.preventDefault();
    if (!webLoginUser.trim() || !webLoginPass || webLoginBusy) return;
    webLoginBusy = true;
    webLoginError = null;
    try {
      const res = await tabliauApi.login(webLoginUser.trim(), webLoginPass);
      setWebToken(res.token);
      webTokenInput = res.token;
      webLoginPass = '';
      onTokenUpdated();
    } catch (err) {
      webLoginError = err instanceof Error ? err.message : String(err);
    } finally {
      webLoginBusy = false;
    }
  }

  async function handleWebLogout() {
    await tabliauApi.logout();
    webTokenInput = '';
    onTokenUpdated();
  }

  function isSafeCredentialUrl(rawUrl: string): boolean {
    try {
      const u = new URL(rawUrl.trim());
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

  async function handleSyncPasswordLogin(event: SubmitEvent) {
    event.preventDefault();
    if (!syncUrl.trim() || !syncLoginUser.trim() || !syncLoginPass || syncLoginBusy) return;
    if (!isSafeCredentialUrl(syncUrl)) {
      syncLoginError = 'HTTPS requis pour envoyer des identifiants vers un serveur distant.';
      return;
    }
    syncLoginBusy = true;
    syncLoginError = null;
    try {
      const res = await tabliauApi.login(syncLoginUser.trim(), syncLoginPass, syncUrl);
      syncToken = res.token;
      syncLoginPass = '';
      showSyncLogin = false;
      if (typeof localStorage !== 'undefined') {
        localStorage.setItem('tabliau.syncUrl', syncUrl.trim());
        localStorage.setItem('tabliau.syncToken', res.token);
      }
    } catch (err) {
      syncLoginError = err instanceof Error ? err.message : String(err);
    } finally {
      syncLoginBusy = false;
    }
  }

  async function handleDeleteUser(id: string, username: string) {
    if (typeof window !== 'undefined' && !window.confirm(`Supprimer l'utilisateur @${username} ?`)) {
      return;
    }
    adminError = null;
    try {
      await tabliauApi.deleteAdminUser(id);
      await loadUsers();
    } catch (err) {
      adminError = err instanceof Error ? err.message : String(err);
    }
  }

  function copyCreatedToken() {
    if (!createdTokenInfo || typeof navigator === 'undefined') return;
    if (navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(createdTokenInfo.token).then(() => {
        copied = true;
        setTimeout(() => (copied = false), 2000);
      });
    } else if (typeof document !== 'undefined') {
      const tmp = document.createElement('input');
      tmp.value = createdTokenInfo.token;
      document.body.appendChild(tmp);
      tmp.select();
      try {
        document.execCommand('copy');
        copied = true;
        setTimeout(() => (copied = false), 2000);
      } catch {
        // utilisateur peut copier le <code> sélectionnable
      } finally {
        tmp.remove();
      }
    }
  }

  function applyWebToken(event: SubmitEvent) {
    event.preventDefault();
    setWebToken(webTokenInput);
    onTokenUpdated();
  }
</script>

{#if open}
  <div
    class="tabliau-modal-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label="Réglages Tabliau"
    tabindex="-1"
    onclick={(e) => { if (e.target === e.currentTarget && !syncRunning) onClose(); }}
    onkeydown={(e) => { if (e.key === 'Escape' && !syncRunning) onClose(); }}
  >
    <div class="tabliau-modal-card settings-card">
      <header class="settings-header">
        <h3>Réglages</h3>
        <button type="button" class="close-btn" aria-label="Fermer les réglages" onclick={onClose}>×</button>
      </header>

      <nav class="tabs" aria-label="Catégories de réglages">
        <button type="button" class={activeTab === 'colors' ? 'active' : undefined} onclick={() => (activeTab = 'colors')}>Couleurs</button>
        <button type="button" class={activeTab === 'local' ? 'active' : undefined} onclick={() => (activeTab = 'local')}>Local</button>
        <button type="button" class={activeTab === 'server' ? 'active' : undefined} onclick={() => (activeTab = 'server')}>Serveur</button>
        {#if showAdminTab}
          <button type="button" class={activeTab === 'admin' ? 'active' : undefined} onclick={() => (activeTab = 'admin')}>Admin</button>
        {/if}
      </nav>

      <div class="tab-body">
        {#if activeTab === 'colors'}
          <div class="field-group">
            <span class="field-label">Thème</span>
            <div class="seg-row">
              <button type="button" class={theme === 'light' ? 'active' : undefined} onclick={() => onChangeTheme('light')}>☀ Clair</button>
              <button type="button" class={theme === 'dark' ? 'active' : undefined} onclick={() => onChangeTheme('dark')}>☾ Sombre</button>
            </div>
          </div>

          <div class="field-group">
            <span class="field-label">Couleur d'accentuation</span>
            <div class="preset-row">
              {#each ACCENT_PRESETS as preset (preset.hex)}
                <button
                  type="button"
                  class={['preset-chip', accent.toLowerCase() === preset.hex && 'active']}
                  onclick={() => onChangeAccent(preset.hex)}
                >
                  <span class="dot" style={`background: ${preset.hex}`}></span>
                  {preset.name}
                </button>
              {/each}
            </div>
            <div class="custom-color-row">
              <label for="tabliau-accent-picker">Personnalisée</label>
              <input
                id="tabliau-accent-picker"
                type="color"
                value={accent}
                oninput={(e) => onChangeAccent((e.currentTarget as HTMLInputElement).value)}
              />
              <button type="button" class="link-btn" onclick={() => onChangeAccent('#3d7a5a')}>Réinitialiser</button>
            </div>
          </div>

          <div class="field-group">
            <span class="field-label">Barre d'actions du bloc sélectionné</span>
            <div class="seg-row">
              <button type="button" class={blockBarPos === 'top' ? 'active' : undefined} onclick={() => onChangeBlockBarPos('top')}>↑ En haut</button>
              <button type="button" class={blockBarPos === 'bottom' ? 'active' : undefined} onclick={() => onChangeBlockBarPos('bottom')}>↓ En bas</button>
              <button type="button" class={blockBarPos === 'off' ? 'active' : undefined} onclick={() => onChangeBlockBarPos('off')}>Masquée</button>
            </div>
            <p class="hint">Astuce tactile : un appui long immobile dans un bloc permet de déplacer la toile même en mode zoomé.</p>
          </div>
        {:else if activeTab === 'local'}
          <div class="info-box">
            <div><strong>Mode d'exécution :</strong> {tabliauApi.isDesktop() ? 'Application native (Tauri)' : 'Client Web / PWA'}</div>
            {#if vaultInfo}
              <div><strong>Coffre :</strong> <code>{vaultInfo.vault_path}</code></div>
              <div><strong>ID du coffre :</strong> <code>{vaultInfo.vault_id}</code></div>
            {/if}
            <p class="hint">
              Vos notes sont stockées en local (Markdown + JSON). Utilisez le bouton <code>☁ / ⊘</code> dans la barre latérale pour choisir quels carnets, sections ou pages restent strictement locaux.
            </p>
          </div>
          {#if tabliauApi.isDesktop()}
            <div class="row-btns" style="margin-top: 0.65rem;">
              <button type="button" onclick={handleRunGc} disabled={gcRunning}>
                {gcRunning ? 'Nettoyage…' : 'Nettoyer les assets orphelins'}
              </button>
              {#if gcMessage}
                <span class="hint">{gcMessage}</span>
              {/if}
            </div>
          {/if}
        {:else if activeTab === 'server'}
          {#if tabliauApi.isDesktop()}
            <div class="stack">
              <form class="stack" onsubmit={(e) => { e.preventDefault(); onRunSync(syncUrl, syncToken); }}>
                <label class="field-label" for="sync-url">URL du serveur Tabliau</label>
                <input id="sync-url" type="url" placeholder="http://127.0.0.1:3030" required bind:value={syncUrl} />
                <label class="field-label" for="sync-token">Jeton d'accès (Bearer)</label>
                <input id="sync-token" type="password" placeholder="Jeton utilisateur ou TABLIAU_TOKEN" bind:value={syncToken} />
                {#if syncError}
                  <p class="feedback error">{syncError}</p>
                {:else if syncReport}
                  <p class="feedback ok">
                    {syncReport.uploaded} envoyé(s) · {syncReport.downloaded} reçu(s) · {syncReport.in_sync} à jour
                    {#if (syncReport.deleted_local ?? 0) + (syncReport.deleted_remote ?? 0) > 0}
                      · {(syncReport.deleted_local ?? 0) + (syncReport.deleted_remote ?? 0)} supprimé(s)
                    {/if}
                  </p>
                {/if}
                <div class="row-btns">
                  <button type="submit" class="primary-btn" disabled={syncRunning}>
                    {syncRunning ? 'Synchronisation…' : '⇄ Synchroniser maintenant'}
                  </button>
                  <button type="button" onclick={() => { showSyncLogin = !showSyncLogin; syncLoginError = null; }}>
                    {showSyncLogin ? 'Masquer connexion' : 'Identifiant / mot de passe'}
                  </button>
                </div>
              </form>

              {#if showSyncLogin}
                <form class="stack sub-box" onsubmit={handleSyncPasswordLogin}>
                  <div class="field-label">Obtenir un jeton de session</div>
                  <input type="text" autocomplete="username" placeholder="Nom d'utilisateur" required bind:value={syncLoginUser} />
                  <input type="password" autocomplete="current-password" placeholder="Mot de passe" required bind:value={syncLoginPass} />
                  {#if syncLoginError}
                    <p class="feedback error">{syncLoginError}</p>
                  {/if}
                  <button type="submit" class="primary-btn" disabled={syncLoginBusy}>
                    {syncLoginBusy ? 'Connexion…' : 'Se connecter au serveur'}
                  </button>
                </form>
              {/if}
            </div>
          {:else}
            <div class="stack">
              {#if me}
                <div class="info-box">
                  <div><strong>Connecté en tant que :</strong> {me.display_name} (<code>{me.username}</code>)</div>
                  <div><strong>Rôle :</strong> {me.role === 'admin' ? 'Administrateur' : 'Utilisateur'}</div>
                </div>
              {/if}
              <form class="stack" onsubmit={handleWebPasswordLogin}>
                <div class="field-label">Connexion par identifiant &amp; mot de passe</div>
                <input type="text" autocomplete="username" placeholder="Nom d'utilisateur" required bind:value={webLoginUser} />
                <input type="password" autocomplete="current-password" placeholder="Mot de passe" required bind:value={webLoginPass} />
                {#if webLoginError}
                  <p class="feedback error">{webLoginError}</p>
                {/if}
                <div class="row-btns">
                  <button type="submit" class="primary-btn" disabled={webLoginBusy}>
                    {webLoginBusy ? 'Connexion…' : 'Se connecter'}
                  </button>
                  <button type="button" onclick={handleWebLogout}>Déconnexion</button>
                </div>
              </form>

              <button type="button" class="link-btn align-left" onclick={() => (showTokenField = !showTokenField)}>
                {showTokenField ? '▾ Masquer le jeton d’accès' : '▸ Ou utiliser un jeton d’accès (Bearer)'}
              </button>

              {#if showTokenField}
                <form class="stack sub-box" onsubmit={applyWebToken}>
                  <label class="field-label" for="web-token">Jeton d'accès serveur</label>
                  <input id="web-token" type="password" placeholder="Jeton Bearer (laisser vide si accès libre)" bind:value={webTokenInput} />
                  <button type="submit">Appliquer le jeton</button>
                </form>
              {/if}
            </div>
          {/if}
        {:else if activeTab === 'admin' && showAdminTab}
          <div class="stack">
            <form class="admin-form" onsubmit={handleCreateUser}>
              <input type="text" placeholder="Identifiant (ex: alice)" required bind:value={newUsername} />
              <input type="text" placeholder="Nom affiché" bind:value={newDisplayName} />
              <input type="password" placeholder="Mot de passe (optionnel, 6+ car.)" minlength="6" bind:value={newPassword} />
              <select bind:value={newRole} aria-label="Rôle">
                <option value="user">Utilisateur</option>
                <option value="admin">Admin</option>
              </select>
              <button type="submit" class="primary-btn">+ Ajouter</button>
            </form>

            {#if createdTokenInfo}
              <div class="token-box">
                <div><strong>Jeton généré pour {createdTokenInfo.user.username}</strong> (copiez-le maintenant) :</div>
                <div class="token-row">
                  <code>{createdTokenInfo.token}</code>
                  <button type="button" onclick={copyCreatedToken}>{copied ? 'Copié ✓' : 'Copier'}</button>
                </div>
              </div>
            {/if}

            {#if pwEditUser}
              <form class="sub-box row-btns" onsubmit={handleSaveUserPassword}>
                <input
                  type="password"
                  placeholder={`Nouveau mot de passe pour @${pwEditUser.username}`}
                  minlength="6"
                  required
                  bind:value={pwEditUser.password}
                />
                <button type="submit" class="primary-btn">Enregistrer</button>
                <button type="button" onclick={() => (pwEditUser = null)}>Annuler</button>
              </form>
            {/if}

            {#if adminError}
              <p class="feedback error">{adminError}</p>
            {/if}

            <div class="row-btns">
              <button type="button" onclick={handleRunGc} disabled={gcRunning}>
                {gcRunning ? 'Nettoyage…' : 'Nettoyer les assets orphelins'}
              </button>
              {#if gcMessage}
                <span class="hint">{gcMessage}</span>
              {/if}
            </div>

            {#if adminLoading}
              <p class="hint">Chargement des utilisateurs…</p>
            {:else if adminUsers.length === 0}
              <p class="hint">Aucun utilisateur créé (seul le jeton serveur global est actif).</p>
            {:else}
              <ul class="users-list">
                {#each adminUsers as user (user.id)}
                  <li>
                    <div>
                      <strong>{user.display_name}</strong> <code>@{user.username}</code>
                      <span class="role-pill">{user.role}</span>
                      {#if user.has_password}
                        <span class="role-pill">mdp</span>
                      {/if}
                    </div>
                    <div class="row-btns">
                      <button
                        type="button"
                        onclick={() => (pwEditUser = { id: user.id, username: user.username, password: '' })}
                      >
                        Mot de passe
                      </button>
                      <button type="button" class="del-user" onclick={() => handleDeleteUser(user.id, user.username)}>Supprimer</button>
                    </div>
                  </li>
                {/each}
              </ul>
            {/if}
          </div>
        {/if}
      </div>
    </div>
  </div>
{/if}

<style>
  .settings-card {
    max-width: 520px;
    max-height: 88vh;
    overflow: hidden;
  }

  .settings-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .settings-header h3 {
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

  .tabs {
    display: flex;
    gap: 0.35rem;
    border-bottom: 1px solid var(--border-subtle);
    padding-bottom: 0.55rem;
    flex-wrap: wrap;
  }

  .tabs button {
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-muted);
    border-radius: 999px;
    padding: 0.3rem 0.75rem;
    font-size: 0.82rem;
    cursor: pointer;
  }

  .tabs button.active {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-fg);
    font-weight: 600;
  }

  .tab-body {
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 0.9rem;
    padding-right: 0.15rem;
  }

  .field-group,
  .stack {
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
  }

  .field-label {
    font-size: 0.78rem;
    font-weight: 600;
    color: var(--text-muted);
  }

  .seg-row,
  .preset-row,
  .row-btns {
    display: flex;
    gap: 0.45rem;
    flex-wrap: wrap;
  }

  .seg-row button,
  .preset-chip,
  .row-btns button,
  .link-btn {
    border: 1px solid var(--border-subtle);
    background: var(--bg-canvas);
    color: var(--text-primary);
    border-radius: 10px;
    padding: 0.4rem 0.75rem;
    font-size: 0.82rem;
    cursor: pointer;
    display: inline-flex;
    align-items: center;
    gap: 0.4rem;
  }

  .seg-row button.active,
  .preset-chip.active {
    border-color: var(--accent);
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }

  .dot {
    width: 11px;
    height: 11px;
    border-radius: 999px;
    display: inline-block;
  }

  .custom-color-row {
    display: flex;
    align-items: center;
    gap: 0.65rem;
    font-size: 0.82rem;
  }

  .info-box {
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    border-radius: 12px;
    padding: 0.75rem;
    font-size: 0.82rem;
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
    word-break: break-word;
  }

  .hint {
    margin: 0.25rem 0 0;
    font-size: 0.78rem;
    color: var(--text-muted);
    line-height: 1.45;
  }

  .primary-btn {
    border: 1px solid var(--accent);
    background: var(--accent);
    color: var(--accent-fg);
    border-radius: 10px;
    padding: 0.48rem 0.9rem;
    font-size: 0.85rem;
    font-weight: 600;
    cursor: pointer;
  }

  .feedback {
    margin: 0;
    font-size: 0.8rem;
  }

  .feedback.ok {
    color: var(--ok);
  }

  .feedback.error {
    color: var(--danger);
  }

  .admin-form {
    display: grid;
    grid-template-columns: 1fr 1fr auto auto;
    gap: 0.4rem;
  }

  .admin-form select {
    background: var(--bg-canvas);
    color: var(--text-primary);
    border: 1px solid var(--border-subtle);
    border-radius: 10px;
    padding: 0.45rem;
    font-size: 0.82rem;
  }

  .token-box {
    background: var(--accent-soft);
    border: 1px solid var(--accent);
    border-radius: 10px;
    padding: 0.65rem;
    font-size: 0.78rem;
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
  }

  .token-row {
    display: flex;
    align-items: center;
    gap: 0.4rem;
  }

  .token-row code {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .token-row button {
    border: 1px solid var(--accent);
    background: var(--bg-surface);
    color: var(--accent);
    border-radius: 8px;
    padding: 0.25rem 0.55rem;
    cursor: pointer;
  }

  .users-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
  }

  .users-list li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
    padding: 0.45rem 0.65rem;
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    border-radius: 10px;
    font-size: 0.82rem;
  }

  .role-pill {
    font-size: 0.68rem;
    padding: 0.08rem 0.4rem;
    border-radius: 999px;
    border: 1px solid var(--border-subtle);
    color: var(--text-muted);
    margin-left: 0.25rem;
  }

  .del-user {
    border: 1px solid var(--border-subtle);
    background: transparent;
    color: var(--danger);
    border-radius: 8px;
    padding: 0.22rem 0.5rem;
    font-size: 0.75rem;
    cursor: pointer;
  }

  .sub-box {
    background: var(--bg-canvas);
    border: 1px solid var(--border-subtle);
    border-radius: 10px;
    padding: 0.65rem;
  }

  .align-left {
    align-self: flex-start;
  }

  @media (max-width: 560px) {
    .admin-form {
      grid-template-columns: 1fr;
    }
  }
</style>
