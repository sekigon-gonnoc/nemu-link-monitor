export type Language = 'ja' | 'en';
export type Theme = 'system' | 'light' | 'dark';
export type Page = 'details' | 'settings';
export type Usb = 'disconnected' | 'unavailable' | 'unsupported' | 'connected';
export type Diagnostic = 'waiting' | 'disabled' | 'noPort' | 'busy' | 'locked' | 'unsupported' | 'available' | 'released' | 'timedOut' | 'deferred';

export interface Preferences {
  autostart: boolean;
  notifications: boolean;
  swapSides: boolean;
  lowThreshold: number;
  batteryMinMv: number;
  batteryMaxMv: number;
  theme: Theme;
  language: Language;
  studioRssi: boolean;
  studioPort: string;
  checkUpdatesOnStartup: boolean;
}

export interface Side {
  configured: boolean | null;
  connected: boolean | null;
  battery: number | null;
  rssi: number | null;
}

export interface Status {
  usb: Usb;
  batterySupported: boolean;
  diagnostics: Diagnostic;
  sides: [Side, Side];
  mock: boolean;
}

export interface Sample {
  at: number;
  rssi: [number | null, number | null];
}

export interface BatteryPoint {
  at: number;
  left: number | null;
  right: number | null;
}

export interface Update {
  revision: number;
  generation: number;
  status: Status;
  point: Sample | null;
}

export interface Snapshot extends Update {
  history: Sample[];
  capacity: number;
}

export type UpdateCheck =
  | { status: 'unconfigured' }
  | { status: 'current' }
  | { status: 'available'; version: string };
