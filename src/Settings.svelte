<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { translate } from './strings';
  import type { Preferences, UpdateCheck } from './types';
  import licenseText from '../LICENSE?raw';

  let { settings, startupUpdate, startupUpdateError, onSave, onClearHistory }: {
    settings: Preferences;
    startupUpdate?: UpdateCheck;
    startupUpdateError?: string;
    onSave: (settings: Preferences) => void;
    onClearHistory: () => void;
  } = $props();

  let draft = $state<Preferences>(untrack(() => ({ ...settings })));
  let saving = $state(false);
  let saveResult = $state('');
  let updateResult = $state<UpdateCheck>();
  let updateError = $state('');
  let checking = $state(false);
  let installing = $state(false);
  let appVersion = $state('');
  let appVersionError = $state('');
  let clearingHistory = $state(false);
  let savingUpdatePreference = $state(false);
  let updatePreferenceError = $state('');
  let clearHistoryError = $state('');
  let thirdPartyLicenses = $state('');
  let loadingLicenses = $state(false);
  let licenseLoadError = $state('');
  let clearDialog: HTMLDialogElement;
  let licenseDialog: HTMLDialogElement;
  let t = $derived(translate(settings.language));

  $effect(() => {
    if (checking || updateResult !== undefined || updateError) return;
    if (startupUpdate !== undefined) updateResult = startupUpdate;
    else if (startupUpdateError) updateError = t('更新を確認できませんでした。', 'Could not check for updates.') + ' ' + startupUpdateError;
  });

  onMount(() => {
    void invoke<string>('app_version')
      .then((version) => { appVersion = version; })
      .catch((error) => { appVersionError = String(error); });
  });

  async function save(event: SubmitEvent) {
    event.preventDefault();
    saving = true;
    saveResult = '';
    try {
      const saved = await invoke<Preferences>('save_preferences', { settings: { ...draft } });
      draft = { ...saved };
      onSave(saved);
      saveResult = translate(saved.language)('保存しました。', 'Settings saved.');
    } catch (error) {
      saveResult = t('保存できませんでした。', 'Could not save the settings.') + ' ' + String(error);
    } finally {
      saving = false;
    }
  }

  async function saveSwapSides(event: Event) {
    const swapSides = (event.currentTarget as HTMLInputElement).checked;
    const previous = { ...settings };
    const next = { ...draft, swapSides };
    draft = next;
    onSave(next);
    saving = true;
    saveResult = '';
    try {
      const saved = await invoke<Preferences>('save_preferences', { settings: next });
      draft = { ...saved };
      onSave(saved);
      saveResult = translate(saved.language)('保存しました。', 'Settings saved.');
    } catch (error) {
      draft = previous;
      onSave(previous);
      saveResult = t('保存できませんでした。', 'Could not save the settings.') + ' ' + String(error);
    } finally {
      saving = false;
    }
  }

  async function check() {
    checking = true;
    updateResult = undefined;
    updateError = '';
    try {
      updateResult = await invoke<UpdateCheck>('check_update');
    } catch (error) {
      updateError = t('更新を確認できませんでした。', 'Could not check for updates.') + ' ' + String(error);
    } finally {
      checking = false;
    }
  }

  async function saveStartupUpdatePreference(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const checkUpdatesOnStartup = input.checked;
    const next = { ...settings, checkUpdatesOnStartup };
    savingUpdatePreference = true;
    updatePreferenceError = '';
    try {
      const saved = await invoke<Preferences>('save_preferences', { settings: next });
      draft = { ...draft, checkUpdatesOnStartup: saved.checkUpdatesOnStartup };
      onSave(saved);
    } catch (error) {
      input.checked = settings.checkUpdatesOnStartup;
      updatePreferenceError = String(error);
    } finally {
      savingUpdatePreference = false;
    }
  }

  async function installUpdate() {
    installing = true;
    updateError = '';
    try {
      await invoke('install_update');
    } catch (error) {
      updateError = t('更新をインストールできませんでした。', 'Could not install the update.') + ' ' + String(error);
    } finally {
      installing = false;
    }
  }

  async function clearHistory() {
    clearingHistory = true;
    clearHistoryError = '';
    try {
      await invoke('clear_battery_history');
      onClearHistory();
      clearDialog.close();
    } catch (error) {
      clearHistoryError = String(error);
    } finally {
      clearingHistory = false;
    }
  }

  async function openLicenses() {
    licenseDialog.showModal();
    if (thirdPartyLicenses || loadingLicenses) return;
    loadingLicenses = true;
    licenseLoadError = '';
    try {
      const module = await import('./third-party-licenses.txt?raw');
      thirdPartyLicenses = module.default;
    } catch (error) {
      licenseLoadError = String(error);
    } finally {
      loadingLicenses = false;
    }
  }
</script>

<form class="panel settings" onsubmit={save}>
  <div class="section-heading">
    <h2>{t('設定', 'Settings')}</h2>
  </div>
  <fieldset disabled={saving}>
    <div class="setting">
      <label for="language">{t('言語', 'Language')}</label>
      <select id="language" bind:value={draft.language}>
        <option value="ja">日本語</option>
        <option value="en">English</option>
      </select>
    </div>
    <div class="setting">
      <label for="theme">{t('テーマ', 'Theme')}</label>
      <select id="theme" bind:value={draft.theme}>
        <option value="system">{t('システム', 'System')}</option>
        <option value="light">{t('ライト', 'Light')}</option>
        <option value="dark">{t('ダーク', 'Dark')}</option>
      </select>
    </div>
    <label class="setting">
      <span>{t('ログイン時に起動', 'Launch at login')}</span>
      <input type="checkbox" bind:checked={draft.autostart} />
    </label>
    <label class="setting">
      <span>{t('バッテリー低下通知', 'Low battery notifications')}</span>
      <input type="checkbox" bind:checked={draft.notifications} />
    </label>
    <div class="setting">
      <label for="threshold">{t('低残量の閾値', 'Low battery threshold')}</label>
      <span class="threshold"><input id="threshold" type="number" min="1" max="100" required bind:value={draft.lowThreshold} /> %</span>
    </div>
    <div class="setting">
      <label for="battery-max">{t('バッテリー最大電圧', 'Battery maximum voltage')}</label>
      <span class="threshold"><input id="battery-max" type="number" min="1" max="10000" required bind:value={draft.batteryMaxMv} /> mV</span>
    </div>
    <div class="setting">
      <label for="battery-min">{t('バッテリー最小電圧', 'Battery minimum voltage')}</label>
      <span class="threshold"><input id="battery-min" type="number" min="1" max="10000" required bind:value={draft.batteryMinMv} /> mV</span>
    </div>
    <p class="muted tip">{t('残量0%と100%に対応する電圧を設定します。', 'Set the voltages that correspond to 0% and 100%.')}</p>
    <label class="setting">
      <span>{t('左右を入れ替える', 'Swap left and right')}</span>
      <input type="checkbox" bind:checked={draft.swapSides} onchange={saveSwapSides} />
    </label>
    <label class="setting">
      <span>{t('Studio診断からRSSIを取得', 'Read RSSI from Studio diagnostics')}</span>
      <input type="checkbox" bind:checked={draft.studioRssi} />
    </label>
    <div class="setting">
      <label for="port">{t('Studioポート', 'Studio port')}</label>
      <input id="port" type="text" bind:value={draft.studioPort} placeholder={t('自動検出', 'Auto-detect')} disabled={!draft.studioRssi} />
    </div>
    <p class="muted tip">{t('通常は自動検出を使用します。指定する場合は同じドングルのStudioポートを入力してください。', 'Use auto-detect by default. If you specify a port, enter the Studio port for this dongle.')}</p>
  </fieldset>
  <div class="actions">
    <button class="primary" type="submit" disabled={saving}>{t('保存', 'Save')}</button>
    <span role="status">{saveResult}</span>
  </div>
</form>

<section class="panel settings">
  <div class="section-heading">
    <h2>{t('バッテリー履歴', 'Battery history')}</h2>
    <button class="danger" type="button" onclick={() => clearDialog.showModal()}>
      {t('データをクリア', 'Clear data')}
    </button>
  </div>
  <p class="muted history-note">{t('バッテリー履歴を最長1年間保存します。', 'Battery history is kept for up to one year.')}</p>
  <dialog bind:this={clearDialog}>
    <h2>{t('バッテリーデータを削除しますか？', 'Clear battery history?')}</h2>
    <p>{t('保存されている左右のバッテリー履歴をすべて削除します。この操作は取り消せません。', 'All saved battery history for both keyboards will be deleted. This cannot be undone.')}</p>
    {#if clearHistoryError}<p role="alert" class="clear-error">{t('履歴を削除できませんでした。', 'Could not clear the history.')}: {clearHistoryError}</p>{/if}
    <div class="dialog-actions">
      <button type="button" onclick={() => clearDialog.close()} disabled={clearingHistory}>{t('キャンセル', 'Cancel')}</button>
      <button class="danger" type="button" onclick={clearHistory} disabled={clearingHistory}>
        {clearingHistory ? t('削除中…', 'Clearing…') : t('削除', 'Clear')}
      </button>
    </div>
  </dialog>
</section>

<section class="panel settings">
  <div class="section-heading">
    <div>
      <h2>{t('アプリの更新', 'App updates')}</h2>
      {#if appVersionError}
        <p class="muted">{t('バージョン情報を取得できませんでした。', 'Could not load version information.')} {appVersionError}</p>
      {:else}
        <p class="muted version">{t('現在のバージョン', 'Current version')}: {appVersion || t('読み込み中…', 'Loading…')}</p>
      {/if}
    </div>
    <div class="update-actions">
      <button type="button" onclick={check} disabled={checking || installing}>
        {checking ? t('確認中…', 'Checking…') : t('更新を確認', 'Check for updates')}
      </button>
      {#if updateResult?.status === 'available'}
        <button class="primary" type="button" onclick={installUpdate} disabled={installing}>
          {installing ? t('更新中…', 'Installing…') : t('ダウンロードして再起動', 'Download and restart')}
        </button>
      {/if}
    </div>
  </div>
  <label class="setting">
    <span>{t('起動時に更新を確認', 'Check for updates on startup')}</span>
    <input
      type="checkbox"
      checked={settings.checkUpdatesOnStartup}
      onchange={saveStartupUpdatePreference}
      disabled={savingUpdatePreference || installing}
    />
  </label>
  {#if updatePreferenceError}
    <p class="muted" role="alert">{t('設定を保存できませんでした。', 'Could not save the setting.')} {updatePreferenceError}</p>
  {/if}
  <div role="status">
    {#if updateError}
      <p class="muted">{updateError}</p>
    {:else if updateResult?.status === 'unconfigured'}
      <p class="muted">{t('このビルドには更新配信先が設定されていません。', 'This build has no configured update feed.')}</p>
    {:else if updateResult?.status === 'current'}
      <p class="muted">{t('最新版です。', 'You are on the latest version.')}</p>
    {:else if updateResult?.status === 'available'}
      <p class="muted">{t('新しいバージョンがあります。', 'A new version is available.')} {updateResult.version}</p>
    {/if}
  </div>
</section>

<section class="panel settings">
  <div class="section-heading">
    <h2>{t('ライセンス', 'License')}</h2>
    <button type="button" onclick={openLicenses}>{t('ライセンスを表示', 'View licenses')}</button>
  </div>
  <dialog bind:this={licenseDialog} class="license-dialog">
    <div class="license-content">
      <h2>nemu-link Monitor</h2>
      <h3>MIT License</h3>
      <pre>{licenseText}</pre>
      <h2>{t('依存ライブラリのライセンス', 'Third-party licenses')}</h2>
      {#if loadingLicenses}
        <p role="status">{t('読み込み中…', 'Loading…')}</p>
      {:else if licenseLoadError}
        <p role="alert">{t('依存ライセンスを読み込めませんでした。', 'Could not load dependency licenses.')}: {licenseLoadError}</p>
      {:else}
        <pre>{thirdPartyLicenses}</pre>
      {/if}
    </div>
    <div class="dialog-actions"><button type="button" onclick={() => licenseDialog.close()}>{t('閉じる', 'Close')}</button></div>
  </dialog>
</section>

<style>
  .settings { margin-bottom: 16px; }
  .update-actions { display: flex; flex-wrap: wrap; gap: 8px; }
  .version { margin-top: 6px; }
  .history-note { margin-top: 12px; }
  .danger { border-color: var(--low); color: var(--low); }
  dialog { width: min(440px, calc(100vw - 32px)); border: 1px solid var(--line); border-radius: 12px; background: var(--surface); color: var(--ink); padding: 22px; }
  dialog::backdrop { background: rgb(0 0 0 / 45%); }
  dialog h2 { margin-bottom: 12px; }
  dialog p { color: var(--muted); line-height: 1.5; }
  .license-dialog:not([open]) { display: none; }
  .license-dialog[open] { display: flex; flex-direction: column; box-sizing: border-box; max-height: min(80vh, 720px); overflow: hidden; }
  .license-content { flex: 1 1 auto; min-height: 0; overflow: auto; }
  .license-content pre { white-space: pre-wrap; font: 12px/1.55 ui-monospace, SFMono-Regular, Consolas, monospace; }
  dialog .clear-error { color: var(--low); margin-top: 12px; }
  .dialog-actions { display: flex; flex: 0 0 auto; justify-content: flex-end; gap: 10px; margin-top: 12px; }
  fieldset { margin: 0; padding: 0; border: 0; }
  .setting { display: flex; align-items: center; justify-content: space-between; gap: 12px; min-height: 48px; border-bottom: 1px solid var(--line); }
  .setting input[type="text"], .setting select { width: min(205px, 48%); }
  .setting input[type="number"] { width: 76px; }
  .threshold { white-space: nowrap; }
  .tip { margin: 12px 0 16px; }
  .actions { display: flex; align-items: center; gap: 14px; }
</style>
