<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen, type UnlistenFn } from '@tauri-apps/api/event';
  import Settings from './Settings.svelte';
  import BatteryChart from './BatteryChart.svelte';
  import { translate, usbLabels } from './strings';
  import type {
    BatteryPoint, Page, Preferences, Snapshot, Status, Update, UpdateCheck,
  } from './types';

  let page = $state<Page>(location.hash === '#settings' ? 'settings' : 'details');
  let settings = $state<Preferences>();
  let status = $state<Status>();
  let batteryHistory = $state<BatteryPoint[]>([]);
  let batteryHistoryRevision = 0;
  let batteryRange = $state(24 * 60 * 60 * 1000);
  let showBatteryMv = $state(false);
  let systemDark = $state(false);
  let error = $state('');
  let startupUpdate = $state<UpdateCheck>();
  let startupUpdateError = $state('');
  let installingStartupUpdate = $state(false);
  let startupUpdateInstallError = $state('');
  let startupUpdateDialog: HTMLDialogElement;
  let revision = -1;
  let historyRequest = 0;
  const batteryRanges = [
    { duration: 60 * 60 * 1000, label: ['1時間', '1 hour'] },
    { duration: 6 * 60 * 60 * 1000, label: ['6時間', '6 hours'] },
    { duration: 24 * 60 * 60 * 1000, label: ['24時間', '24 hours'] },
    { duration: 7 * 24 * 60 * 60 * 1000, label: ['7日', '7 days'] },
    { duration: 30 * 24 * 60 * 60 * 1000, label: ['30日', '30 days'] },
    { duration: 90 * 24 * 60 * 60 * 1000, label: ['90日', '90 days'] },
    { duration: 365 * 24 * 60 * 60 * 1000, label: ['1年', '1 year'] },
  ] as const;

  function mockBatteryHistory(range: number, sides: Status['sides']): BatteryPoint[] {
    const count = 64;
    const end = Date.now();
    return Array.from({ length: count }, (_, index) => {
      const progress = index / (count - 1);
      const level = (side: 0 | 1) => {
        const current = sides[side].battery ?? (side === 0 ? 76 : 61);
        const start = Math.min(100, current + (side === 0 ? 16 : 28));
        const variation = Math.sin(progress * Math.PI * 4 + side) * 2 * Math.sin(progress * Math.PI);
        if (sides[side].configured === false) return null;
        return Math.max(0, Math.min(100, Math.round(start + (current - start) * progress + variation)));
      };
      return {
        at: end - range + progress * range,
        left: level(0),
        right: level(1),
      };
    });
  }

  let language = $derived(settings?.language ?? 'ja');
  let t = $derived(translate(language));
  let dark = $derived(settings?.theme === 'dark' || (settings?.theme !== 'light' && systemDark));
  let missing = $derived(t('未取得', 'Unavailable'));
  let chartHistory = $derived(status?.mock ? mockBatteryHistory(batteryRange, status.sides) : batteryHistory);
  function voltage(percent: number): number {
    const min = settings?.batteryMinMv ?? 3300;
    const max = settings?.batteryMaxMv ?? 4200;
    return Math.round(min + (max - min) * percent / 100);
  }
  let hasBatteryHistory = $derived(chartHistory.length > 0);
  let displaySides = $derived(
    settings?.swapSides ? [...(status?.sides ?? [])].reverse() : status?.sides ?? [],
  );
  let configuredSideCount = $derived(status?.sides.filter((side) => side.configured === true).length ?? 0);
  let visibleSides = $derived(
    configuredSideCount > 0 ? displaySides.filter((side) => side.configured !== false) : displaySides,
  );
  let singleKeyboard = $derived(configuredSideCount === 1);

  $effect(() => {
    document.documentElement.lang = language;
    document.documentElement.dataset.theme = dark ? 'dark' : 'light';
  });

  $effect(() => {
    if (startupUpdate?.status === 'available' && startupUpdateDialog && !startupUpdateDialog.open) {
      startupUpdateDialog.showModal();
    }
  });

  function apply(update: Update) {
    if (update.revision <= revision) return;
    revision = update.revision;
    status = update.status;
  }

  onMount(() => {
    const query = matchMedia('(prefers-color-scheme: dark)');
    const syncTheme = () => { systemDark = query.matches; };
    syncTheme();
    query.addEventListener('change', syncTheme);

    let disposed = false;
    let ready = false;
    const pending: Update[] = [];
    const subscriptions: UnlistenFn[] = [];
    function register(unlisten: UnlistenFn) {
      if (disposed) unlisten();
      else subscriptions.push(unlisten);
    }

    async function initialize() {
      try {
        await Promise.all([
          listen<Page>('monitor-page', (event) => { page = event.payload; }).then(register),
          listen<Update>('monitor-update', ({ payload }) => {
            if (ready) apply(payload);
            else pending.push(payload);
          }).then(register),
          listen<BatteryPoint[]>('battery-history-update', ({ payload }) => {
            batteryHistoryRevision++;
            if (payload.length === 0) {
              batteryHistory = [];
              historyRequest++;
            } else {
              const byTime = new Map(batteryHistory.map((point) => [point.at, point]));
              payload.forEach((point) => byTime.set(point.at, point));
              batteryHistory = [...byTime.values()].sort((a, b) => a.at - b.at);
            }
          }).then(register),
        ]);
        const [initial, saved] = await Promise.all([
          invoke<Snapshot>('snapshot'),
          invoke<Preferences>('preferences'),
        ]);
        if (disposed) return;
        settings = saved;
        if (saved.checkUpdatesOnStartup) {
          void invoke<UpdateCheck>('check_update')
            .then((result) => { startupUpdate = result; })
            .catch((failure) => { startupUpdateError = String(failure); });
        }
        apply(initial);
        pending.sort((a, b) => a.revision - b.revision).forEach(apply);
        ready = true;
      } catch (failure) {
        error = String(failure);
      }
    }

    void initialize();
    return () => {
      disposed = true;
      query.removeEventListener('change', syncTheme);
      subscriptions.forEach((unlisten) => unlisten());
    };
  });

  $effect(() => {
    if (page !== 'details') {
      batteryHistory = [];
      return;
    }
    const range = batteryRange;
    const revisionAtRequest = batteryHistoryRevision;
    const from = Date.now() - range;
    const request = ++historyRequest;
    void invoke<BatteryPoint[]>('battery_history', { from, to: Date.now() }).then((points) => {
      if (request === historyRequest) {
        const byTime = new Map(points.map((point) => [point.at, point]));
        if (revisionAtRequest !== batteryHistoryRevision) {
          batteryHistory.forEach((point) => byTime.set(point.at, point));
        }
        batteryHistory = [...byTime.values()].sort((a, b) => a.at - b.at);
      }
    }).catch((failure) => { error = String(failure); });
  });

  function rssiLevel(value: number | null): number {
    if (value === null || value < -70) return 0;
    if (value >= -50) return 3;
    if (value >= -60) return 2;
    return 1;
  }

  function rssiLabel(value: number | null): string {
    return value === null
      ? t('RSSI 未取得', 'RSSI unavailable')
      : `RSSI ${value} dBm`;
  }

  function openStudio() {
    void invoke('open_studio');
  }

  async function installStartupUpdate() {
    installingStartupUpdate = true;
    startupUpdateInstallError = '';
    try {
      await invoke('install_update');
    } catch (failure) {
      startupUpdateInstallError = String(failure);
    } finally {
      installingStartupUpdate = false;
    }
  }
</script>

<main>
  <header class="top">
    <div>
      <h1>nemu-link <span>Monitor</span></h1>
      {#if status}
        <p class="device-status" aria-live="polite">
          <span class:connected={status.usb === 'connected'} class="lamp"></span>
          {t(...usbLabels[status.usb])}
          {#if status.mock}<span class="mode">{t('モック', 'Mock')}</span>{/if}
        </p>
      {/if}
    </div>
    <nav aria-label={t('画面切り替え', 'Monitor pages')}>
      <button aria-current={page === 'details' ? 'page' : undefined} onclick={() => page = 'details'}>{t('詳細', 'Details')}</button>
      <button aria-current={page === 'settings' ? 'page' : undefined} onclick={() => page = 'settings'}>{t('設定', 'Settings')}</button>
      <button onclick={openStudio}>{t('Studioを開く', 'Open Studio')}</button>
    </nav>
  </header>

  {#if error}
    <p class="panel" role="alert">{t('モニターを開けませんでした。', 'Could not open the monitor.')} {error}</p>
  {:else if page === 'settings' && settings}
    <Settings
      {settings}
      {startupUpdate}
      {startupUpdateError}
      onSave={(saved) => settings = saved}
      onClearHistory={() => batteryHistory = []}
    />
  {:else if status}
    {#if status.usb === 'connected' && !status.batterySupported}
      <p class="muted">{t('このファームウェアでは残量と接続状態を取得できません。', 'Battery and keyboard connection status are unavailable on this firmware.')}</p>
    {/if}
    <div class="keyboards">
      {#each visibleSides as side, index (index)}
        {@const low = side.battery !== null && side.battery <= (settings?.lowThreshold ?? 20)}
        {@const signalStrength = rssiLevel(side.rssi)}
        {@const sideName = singleKeyboard ? t('キーボード', 'Keyboard') : index === 0 ? t('左キーボード', 'Left keyboard') : t('右キーボード', 'Right keyboard')}
        <section class="panel keyboard" class:right={!singleKeyboard && index === 1}>
          <div class="section-heading">
            <h2><span class="side-marker"></span>{sideName}</h2>
            <span class="side-state">
              {side.configured === false ? t('未構成', 'Not configured')
                : side.connected === true ? t('接続中', 'Connected')
                : side.connected === false ? t('未接続', 'Offline') : t('状態不明', 'Unknown')}
            </span>
          </div>
          <div class="battery" class:low>
            <div class="battery-reading">
              {#if side.battery === null}
                <span class="no-reading">{missing}</span>
              {:else}
                <strong onmouseenter={() => showBatteryMv = true} onmouseleave={() => showBatteryMv = false}>
                  {showBatteryMv ? voltage(side.battery) : side.battery}<span>{showBatteryMv ? ' mV' : '%'}</span>
                </strong>
                {#if side.connected !== true}<small>{t('前回値', 'Cached')}</small>{/if}
              {/if}
            </div>
            <span class="signal" role="img" aria-label={rssiLabel(side.rssi)} title={rssiLabel(side.rssi)}>
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <path class:active={signalStrength >= 3} d="M1.2 7.2a10 10 0 0 1 13.6 0" />
                <path class:active={signalStrength >= 2} d="M3.2 9.2a7 7 0 0 1 9.6 0" />
                <path class:active={signalStrength >= 1} d="M5.2 11.2a4 4 0 0 1 5.6 0" />
                <circle class:active={signalStrength > 0} cx="8" cy="14" r="1" />
              </svg>
            </span>
          </div>
          <div class="meter" aria-label={side.battery === null ? undefined : t('バッテリー残量', 'Battery level')} aria-valuenow={side.battery ?? undefined} role={side.battery === null ? undefined : 'meter'} class:low>
            <div style:width={`${side.battery ?? 0}%`}></div>
          </div>
        </section>
      {/each}
    </div>
    <section class="panel graph">
      <div class="section-heading">
        <h2>{t('バッテリー残量の推移', 'Battery history')}</h2>
        <div class="graph-controls">
          <label class="range-select">
            <span>{t('表示期間', 'Range')}</span>
            <select bind:value={batteryRange}>
              {#each batteryRanges as range (range.duration)}
                <option value={range.duration}>{t(range.label[0], range.label[1])}</option>
              {/each}
            </select>
          </label>
        </div>
      </div>
      {#if hasBatteryHistory}
        <BatteryChart history={chartHistory} {language} {dark} {singleKeyboard} swapSides={!singleKeyboard && (settings?.swapSides ?? false)} rangeMs={batteryRange} minMv={settings?.batteryMinMv ?? 3300} maxMv={settings?.batteryMaxMv ?? 4200} />
      {:else}
        <div class="empty">{t('バッテリーデータがありません', 'No battery history yet')}</div>
      {/if}
      <div class="legend">
        {#if singleKeyboard}
          <span><i></i>{t('キーボード', 'Keyboard')}</span>
        {:else}
          <span><i></i>{t('左', 'Left')}</span>
          <span class="right"><i></i>{t('右', 'Right')}</span>
        {/if}
      </div>
    </section>
  {:else}
    <p role="status" class="muted">{t('状態を取得中…', 'Loading monitor status…')}</p>
  {/if}

  <dialog bind:this={startupUpdateDialog} class="startup-update-dialog">
    <h2>{t('アプリの更新があります', 'App update available')}</h2>
    {#if startupUpdate?.status === 'available'}
      <p>{t('新しいバージョン', 'New version')}: {startupUpdate.version}</p>
    {/if}
    <p>{t('更新をダウンロードしてアプリを再起動できます。', 'Download the update and restart the app now?')}</p>
    {#if startupUpdateInstallError}
      <p class="startup-update-error" role="alert">
        {t('更新をインストールできませんでした。', 'Could not install the update.')} {startupUpdateInstallError}
      </p>
    {/if}
    <div class="startup-update-actions">
      <button type="button" onclick={() => startupUpdateDialog.close()} disabled={installingStartupUpdate}>
        {t('後で', 'Later')}
      </button>
      <button class="primary" type="button" onclick={installStartupUpdate} disabled={installingStartupUpdate}>
        {installingStartupUpdate
          ? t('更新中…', 'Installing…')
          : t('ダウンロードして再起動', 'Download and restart')}
      </button>
    </div>
  </dialog>
</main>
