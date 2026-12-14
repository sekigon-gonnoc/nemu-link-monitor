export type Language = 'ja' | 'en';
export type Theme = 'system' | 'light' | 'dark';
export type Page = 'details' | 'settings';
export type Usb = 'disconnected' | 'unavailable' | 'unsupported' | 'connected';
export type Diagnostic = 'waiting' | 'disabled' | 'noPort' | 'busy' | 'locked' | 'unsupported' | 'available' | 'released' | 'timedOut' | 'deferred';

export interface Profile {
  swapSides: boolean;
  batteryMinMv: number;
  batteryMaxMv: number;
  studioPort: string;
}

export const defaultProfile: Profile = {
  swapSides: false, batteryMinMv: 3300, batteryMaxMv: 4200, studioPort: '',
};

export interface Preferences {
  pendingFirstProfile?: Profile;
  primary: string;
  showDisconnectedHistory: boolean;
  profiles: Record<string, Profile>;
  autostart: boolean;
  notifications: boolean;
  lowThreshold: number;
  theme: Theme;
  language: Language;
  studioRssi: boolean;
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

export interface Snapshot {
  revision: number;
  tray: string;
  devices: Record<string, Status>;
  fallback: Status;
  histories: string[];
  first: string | null;
}

export interface ChartGroup {
  id: string;
  points: BatteryPoint[];
  profile: Profile;
  lines: { key: 'left' | 'right'; label: string; color: string }[];
}

export type UpdateCheck =
  | { status: 'unconfigured' }
  | { status: 'current' }
  | { status: 'available'; version: string };
