import type { Diagnostic, Language, Usb } from './types';

type Pair = readonly [string, string];

export const translate = (language: Language) => (ja: string, en: string) =>
  language === 'ja' ? ja : en;

export const usbLabels: Record<Usb, Pair> = {
  connected: ['ドングル接続済み', 'Dongle connected'],
  disconnected: ['ドングル未接続', 'Dongle disconnected'],
  unavailable: ['ドングルを読み取れません', 'Dongle unavailable'],
  unsupported: ['未対応のHIDバージョン', 'Unsupported HID version'],
};

export const diagnosticLabels: Record<Diagnostic, Pair> = {
  waiting: ['診断データを待機中', 'Waiting for diagnostics'],
  disabled: ['RSSIの取得は無効です', 'RSSI monitoring is disabled'],
  noPort: ['ドングルのStudio応答がありません', 'No Studio response from the dongle'],
  busy: ['Studioポートが使用中か、アクセスできません', 'Studio port is busy or inaccessible'],
  locked: ['RSSIの取得にはStudioのロック解除が必要です', 'Unlock Studio to read RSSI'],
  unsupported: ['このファームウェアはStudioのRSSI診断に対応していません', 'Studio RSSI diagnostics are unavailable on this firmware'],
  released: ['ブラウザ用にUSB CDCを解放中', 'USB CDC released to the browser'],
  timedOut: ['ドングルのStudio応答がタイムアウトしました', 'Studio response timed out'],
  deferred: ['Studioの要求を処理中', 'Waiting for a Studio request'],
  available: ['Studio診断に接続済み', 'Studio diagnostics available'],
};

export const dongleName = (id: string) => `nemu-link Dongle (${id})`;
