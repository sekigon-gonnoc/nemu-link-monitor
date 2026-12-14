<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { dongleName, translate } from './strings';
  import { defaultProfile } from './types';
  import type { Preferences, UpdateCheck, Profile } from './types';
  import licenseText from '../LICENSE?raw';

  let { settings, startupUpdate, startupUpdateError, onSave, ids, connected }: {
    settings: Preferences;
    startupUpdate?: UpdateCheck;
    startupUpdateError?: string;
    onSave: (settings: Preferences, deleted?: string) => void;
    connected: string[];
    ids: string[];
  } = $props();

  let draft = $state<Preferences>(untrack(() => $state.snapshot(settings)));
  let selected = $state(untrack(() => ids[0] ?? ''));
  let targets = $derived([...new Set([...ids, ...Object.keys(draft.profiles), draft.primary].filter(id => id && id !== 'auto'))]);
  let target = $derived(selected || targets[0] || '');
  $effect(() => {
    if (!selected && target) selected = target;
  });
  let clearId = $state('');
  let removing = $state(false);
  let canRemove = $derived(target !== '' && !connected.includes(target));
  $effect(() => {
    if (draft.pendingFirstProfile && !settings.pendingFirstProfile && Object.keys(settings.profiles).length) {
      for (const [id, saved] of Object.entries(settings.profiles)) {
        draft.profiles[id] ??= $state.snapshot(saved);
      }
      delete draft.pendingFirstProfile;
    }
  });
  let profile = $derived<Profile>(draft.profiles[target] ?? (!target ? draft.pendingFirstProfile : undefined) ?? defaultProfile);

  let saving = $state(false);
  let saveError = $state('');
  let saveRevision = 0;
  let saveQueue: Promise<void> = Promise.resolve();
  let updateResult = $state<UpdateCheck>();
  let updateError = $state('');
  let checking = $state(false);
  let installing = $state(false);
  let appVersion = $state('');
  let appVersionError = $state('');
  let clearingHistory = $state(false);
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

  function changeProfile(key: keyof Profile, event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const value = input.type === 'number' ? input.valueAsNumber : input.type === 'checkbox' ? input.checked : input.value;
    const { batteryMaxMv, batteryMinMv, swapSides, studioPort } = profile;
    const next = { batteryMaxMv, batteryMinMv, swapSides, studioPort, [key]: value };
    if (target) draft.profiles[target] = next;
    else draft.pendingFirstProfile = next;
    saveDraft();
  }

  function saveDraft() {
    const revision = ++saveRevision;
    const next = $state.snapshot(draft);
    if (!Number.isInteger(next.lowThreshold) || next.lowThreshold < 1 || next.lowThreshold > 100) {
      saveError = t('低残量の閾値は1〜100%で指定してください。', 'Set the low battery threshold between 1 and 100%.');
      saving = false;
      return;
    }
    if ([next.pendingFirstProfile ?? defaultProfile, ...Object.values(next.profiles)].some(p =>
      !Number.isInteger(p.batteryMinMv) || !Number.isInteger(p.batteryMaxMv)
      || p.batteryMinMv < 1 || p.batteryMaxMv > 10000 || p.batteryMinMv >= p.batteryMaxMv)) {
      saveError = t('最小電圧と最大電圧は、1〜10000 mVの範囲で最小値を小さくしてください。', 'Set minimum and maximum voltages from 1 to 10000 mV, with minimum below maximum.');
      saving = false;
      return;
    }
    saveError = '';
    saving = true;
    saveQueue = saveQueue.then(async () => {
      try {
        const saved = await invoke<Preferences>('save_preferences', { settings: next });
        if (revision === saveRevision) {
          draft = $state.snapshot(saved);
          onSave(saved);
        }
      } catch (error) {
        if (revision === saveRevision) {
          saveError = t('設定を保存できませんでした。', 'Could not save the settings.') + ' ' + String(error);
          draft = $state.snapshot(settings);
        }
      } finally {
        if (revision === saveRevision) saving = false;
      }
    });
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

  function saveStartupUpdatePreference(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    draft = { ...draft, checkUpdatesOnStartup: input.checked };
    saveDraft();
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
      if (removing) {
        const saved = await invoke<Preferences>('delete_dongle', { id: clearId });
        draft = $state.snapshot(saved);
        selected = '';
        onSave(saved, clearId);
      } else {
        await invoke('clear_battery_history', { id: clearId });
      }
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

<section class="panel settings">
  <div class="section-heading">
    <h2>{t('設定', 'Settings')}</h2>
    {#if saveError}<span role="alert" class="save-error">{saveError}</span>{/if}
  </div>
  <fieldset>
    <div class="setting">
      <label for="language">{t('言語', 'Language')}</label>
      <select id="language" bind:value={draft.language} onchange={saveDraft} disabled={saving}>
        <option value="ja">日本語</option>
        <option value="en">English</option>
      </select>
    </div>
    <div class="setting">
      <label for="theme">{t('テーマ', 'Theme')}</label>
      <select id="theme" bind:value={draft.theme} onchange={saveDraft} disabled={saving}>
        <option value="system">{t('システム', 'System')}</option>
        <option value="light">{t('ライト', 'Light')}</option>
        <option value="dark">{t('ダーク', 'Dark')}</option>
      </select>
    </div>
    <label class="setting">
      <span>{t('ログイン時に起動', 'Launch at login')}</span>
      <input type="checkbox" bind:checked={draft.autostart} onchange={saveDraft} disabled={saving} />
    </label>
    <label class="setting">
      <span>{t('バッテリー低下通知', 'Low battery notifications')}</span>
      <input type="checkbox" bind:checked={draft.notifications} onchange={saveDraft} disabled={saving} />
    </label>
    <div class="setting">
      <label for="threshold">{t('低残量の閾値', 'Low battery threshold')}</label>
      <span class="threshold"><input id="threshold" type="number" min="1" max="100" required bind:value={draft.lowThreshold} onchange={saveDraft} disabled={saving} /> %</span>
    </div>
    <label class="setting">
      <span>{t('トレイの表示対象', 'Tray dongle')}</span>
      <select bind:value={draft.primary} onchange={saveDraft} disabled={saving}>
        <option value="">{t('10秒ごとに切り替え', 'Rotate every 10 seconds')}</option>
        <option value="auto">{t('自動（ID順の先頭）', 'Automatic (first by ID)')}</option>
        {#each targets as id}<option value={id}>{dongleName(id)}</option>{/each}
      </select>
    </label>
    <label class="setting">
      <span>{t('Studio診断からRSSIを取得', 'Read RSSI from Studio diagnostics')}</span>
      <input type="checkbox" bind:checked={draft.studioRssi} onchange={saveDraft} disabled={saving} />
    </label>
  </fieldset>
</section>

<section class="panel settings">
  <div class="section-heading">
    <h2>{t('ドングル別設定', 'Dongle settings')}</h2>
    <select aria-label={t('設定対象', 'Configure dongle')} value={target} onchange={e => selected = e.currentTarget.value} disabled={saving}>
      {#if !targets.length}<option value="">{t('最初に接続するドングル', 'First dongle')}</option>{/if}
      {#each targets as id}<option value={id}>{dongleName(id)}</option>{/each}
    </select>
  </div>
  <fieldset>
    <div class="setting">
      <span class="setting-label"><label for="battery-max">{t('バッテリー最大電圧', 'Battery maximum voltage')}</label><span class="setting-description">{t('残量100%に対応する電圧', 'Voltage for 100% charge')}</span></span>
      <span class="threshold"><input id="battery-max" type="number" min="1" max="10000" required value={profile.batteryMaxMv} onchange={e => changeProfile('batteryMaxMv', e)} disabled={saving} /> mV</span>
    </div>
    <div class="setting">
      <span class="setting-label"><label for="battery-min">{t('バッテリー最小電圧', 'Battery minimum voltage')}</label><span class="setting-description">{t('残量0%に対応する電圧', 'Voltage for 0% charge')}</span></span>
      <span class="threshold"><input id="battery-min" type="number" min="1" max="10000" required value={profile.batteryMinMv} onchange={e => changeProfile('batteryMinMv', e)} disabled={saving} /> mV</span>
    </div>
    <label class="setting">
      <span>{t('左右を入れ替える', 'Swap left and right')}</span>
      <input type="checkbox" checked={profile.swapSides} onchange={e => changeProfile('swapSides', e)} disabled={saving} />
    </label>
    <div class="setting">
      <span class="setting-label"><label for="port">{t('Studioポート', 'Studio port')}</label><span class="setting-description">{t('通常は自動検出。同じドングルのStudioポートを指定できます', 'Auto-detected by default; specify this dongle’s Studio port if needed')}</span></span>
      <input id="port" type="text" value={profile.studioPort} placeholder={t('自動検出', 'Auto-detect')} onchange={e => changeProfile('studioPort', e)} disabled={target.startsWith('HID-') || saving} />
    </div>
    {#if canRemove}
      <div class="setting">
        <span>{t('未接続', 'Offline')}</span>
        <button type="button" class="danger remove-dongle" disabled={saving || clearingHistory}
          onclick={() => { removing = true; clearId = target; clearHistoryError = ''; clearDialog.showModal(); }}>
          {t('ドングルを削除', 'Delete dongle')}
        </button>
      </div>
    {/if}
  </fieldset>
</section>

<section class="panel settings">
  <div class="section-heading">
    <h2>{t('バッテリー履歴', 'Battery history')}</h2>
  </div>
  <label class="setting">
    <span>{t('未接続のドングルもグラフに表示', 'Show disconnected dongles on the graph')}</span>
    <input type="checkbox" bind:checked={draft.showDisconnectedHistory} onchange={saveDraft} disabled={saving} />
  </label>
  {#each ids as id (id)}
    <div class="setting">
      <span>{dongleName(id)}</span>
      <button class="danger" type="button" disabled={id.startsWith('Mock-') || clearingHistory}
        aria-label={t('履歴を削除', 'Clear history') + ' · ' + dongleName(id)}
        onclick={() => { removing = false; clearId = id; clearHistoryError = ''; clearDialog.showModal(); }}>
        {t('履歴を削除', 'Clear history')}
      </button>
    </div>
  {/each}
  <p class="muted history-note">{t('バッテリー履歴を最長1年間保存します。', 'Battery history is kept for up to one year.')}</p>
  <dialog bind:this={clearDialog}>
    {#if removing}
      <h2>{t('ドングルを削除しますか？', 'Delete dongle?')}</h2>
      <p><b>{dongleName(clearId)}</b></p>
      <p>{t('このドングルの設定とバッテリー履歴を削除します。この操作は取り消せません。', 'This permanently deletes this dongle’s settings and battery history.')}</p>
      {#if draft.primary === clearId}
        <p>{t('トレイの表示は10秒ごとの自動切り替えに戻ります。', 'The tray will return to automatic rotation every 10 seconds.')}</p>
      {/if}
      {#if connected.includes(clearId)}<p role="alert">{t('再接続されたため削除できません。', 'The dongle reconnected and cannot be deleted.')}</p>{/if}
    {:else}
      <h2>{t('バッテリーデータを削除しますか？', 'Clear battery history?')}</h2>
      <p><b>{dongleName(clearId)}</b> · {t('このドングルのバッテリー履歴だけを削除します。この操作は取り消せません。', 'Only this dongle’s battery history will be deleted. This cannot be undone.')}</p>
    {/if}
    {#if clearHistoryError}<p role="alert" class="clear-error">{t('削除できませんでした。', 'Could not delete.')}: {clearHistoryError}</p>{/if}
    <div class="dialog-actions">
      <button type="button" onclick={() => clearDialog.close()} disabled={clearingHistory}>{t('キャンセル', 'Cancel')}</button>
      <button class="danger" type="button" onclick={clearHistory} disabled={clearingHistory || (removing && connected.includes(clearId))}>
        {clearingHistory ? t('削除中…', 'Clearing…') : t('削除', 'Delete')}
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
      checked={draft.checkUpdatesOnStartup}
      onchange={saveStartupUpdatePreference}
      disabled={saving || installing}
    />
  </label>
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
  .setting-label { display: flex; align-items: baseline; flex: 1 1 auto; min-width: 0; gap: 8px; white-space: nowrap; }
  .setting-label label { flex: 0 0 auto; }
  .setting-description { min-width: 0; overflow: hidden; color: var(--muted); font-size: 12px; text-overflow: ellipsis; }
  .setting input[type="text"], .setting select { width: min(205px, 48%); }
  .setting input[type="number"] { width: 76px; }
  .threshold { white-space: nowrap; }
  .save-error { color: var(--low); font-size: 12px; }
</style>
