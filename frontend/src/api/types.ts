// docs/API_CONTRACT.md §3 ile birebir.
export type Band = 'fm' | 'dab';
export type AudioOutput = 'mac' | 'browser' | 'both' | 'muted';
export type LogoSource = 'manual' | 'dab_mot' | 'generated';

export interface HardwareStatus {
  state: 'connected' | 'mock' | 'busy' | 'disconnected' | 'error';
  source_mode: 'auto' | 'uhd' | 'mock' | 'iq_file';
  device_name?: string | null;
  serial?: string | null;
  fpga_ok: boolean;
  fpga_message?: string | null;
  warning?: string | null;
}

export interface Station {
  id: string;
  band: Band;
  freq_khz: number;
  service_id?: string | null;
  ensemble?: string | null;
  name: string;
  custom_name?: string | null;
  rds_pi?: string | null;
  rds_ps?: string | null;
  rds_rt?: string | null;
  rds_pty?: string | null;
  dab_dls?: string | null;
  signal_db: number;
  stereo: boolean;
  favorite: boolean;
  logo_source: LogoSource;
  logo_url?: string | null;
  logo_thumb_url?: string | null;
  dominant_color: string;
  accent_color: string;
  last_heard_at?: string | null;
}

export interface TunedState {
  band: Band;
  freq_khz: number;
  service_id?: string | null;
  station_id?: string | null;
  playing: boolean;
  /** Gerçekte çalan kaynak; yayın yokken null. */
  active_source?: Band | null;
}

export interface RdsState {
  freq_khz: number;
  pi?: string | null;
  ps?: string | null;
  rt?: string | null;
  pty?: number | null;
  pty_label?: string | null;
  tp: boolean;
  ta: boolean;
  locked: boolean;
}

export interface DabState {
  available: boolean;
  weak_signal?: boolean;
  message?: string | null;
  ensemble?: string | null;
  service_id?: string | null;
  label?: string | null;
  dls?: string | null;
  slideshow_url?: string | null;
  dominant_color?: string | null;
  accent_color?: string | null;
}

export interface AudioState {
  output: AudioOutput;
  mac_volume: number;
  mac_available: boolean;
  mac_device_name?: string | null;
  muted: boolean;
  sample_rate: 48000;
  channels: 2;
}

export interface ScanState {
  status: 'idle' | 'running' | 'complete' | 'stopped' | 'error';
  /** İsteğin tamamı; band ise o anda taranan bant. */
  scope?: ScanScope | null;
  band?: Band | null;
  phase?: 'spectrum' | 'rds_peek' | 'dab_channels' | 'done' | null;
  progress_pct: number;
  current_freq_khz?: number | null;
  found_count: number;
  audio_continuous?: boolean;
  message?: string | null;
}

export type GainMode = 'channel_auto' | 'hw_agc' | 'manual';

export interface Settings {
  rf_gain_db: number;
  rf_agc: boolean;
  rf_gain_mode: GainMode;
  dab_gain_mode?: GainMode;
  dab_gain_db?: number;
  fm_diversity: boolean;
  deemphasis_us: 50 | 75;
  fm_scan_threshold_db: number;
  source_mode: 'auto' | 'uhd' | 'mock';
  dab_fm_auto: boolean;
}

export type SettingsPatch = Partial<Settings> & {
  optimize_channel_gain?: boolean;
  optimize_dab_gain?: boolean;
};

export interface DabQuality {
  snr_db?: number | null;
  fic_crc_pct?: number | null;
  aac_success_pct?: number | null;
  locked?: boolean | null;
}

export interface SignalMetrics {
  freq_khz: number;
  rssi_dbm: number;
  snr_db: number;
  stereo: boolean;
  pilot_locked: boolean;
  rds_locked: boolean;
  audio_level: number;
  actual_gain_db?: number | null;
  adc_peak?: number;
  adc_clip_pct?: number;
  fm_underruns?: number;
  mac_underruns?: number;
  diversity_active?: boolean;
  weak_signal?: boolean;
  dab_quality?: DabQuality | null;
}

export interface FullState {
  tuned: TunedState;
  rds: RdsState;
  dab: DabState;
  audio: AudioState;
  scan: ScanState;
  hardware: HardwareStatus;
  settings: Settings;
  stations: Station[];
  unified_stations: UnifiedStation[];
  service_following: ServiceFollowing;
}

// docs/API_EK_DAB_FM.md
export type ScanScope = Band | 'all';

export interface UnifiedStation {
  id: string;
  name: string;
  fm: Station[];
  dab: Station[];
  links: { fm_id: string; dab_id: string; evidence: 'fig' | 'pi_sid' | 'name' }[];
  active_source: Band | null;
}

export interface ServiceFollowing {
  enabled: boolean;
  station_id: string | null;
  status: 'disabled' | 'idle' | 'dab' | 'fm_fallback';
}

export interface SourceSwitched {
  station_id: string;
  from: Band | null;
  to: Band;
  reason: 'dab_unavailable' | 'dab_lost' | 'dab_recovered';
}

export interface AuthStatus {
  authenticated: boolean;
  auth_required: boolean;
  is_localhost: boolean;
}

export interface Health {
  status: string;
  version: string;
  hardware: HardwareStatus;
  dab_available: boolean;
  dab_signal_available?: boolean;
  dab_weak_signal?: boolean;
  dab_message?: string | null;
  lan_urls: string[];
}

export type TuneRequest =
  | { unified_station_id: string }
  | { band: Band; freq_khz: number; service_id?: string; station_id?: string };

export type ControlEvent =
  | { type: 'snapshot'; payload: FullState }
  | { type: 'tuned'; payload: TunedState }
  | { type: 'signal_metrics'; payload: SignalMetrics }
  | { type: 'rds_update'; payload: RdsState & { station_id?: string } }
  | { type: 'dab_update'; payload: DabState }
  | { type: 'scan_progress'; payload: ScanState & { found_station?: Station } }
  | { type: 'station_updated'; payload: Station }
  | { type: 'audio_state'; payload: AudioState }
  | { type: 'hardware_status'; payload: HardwareStatus }
  | { type: 'service_following'; payload: ServiceFollowing }
  | { type: 'source_switched'; payload: SourceSwitched };

/** Gerçek sunucu ve geliştirme taklidi aynı arayüzü uygular. */
export interface Backend {
  authStatus(): Promise<AuthStatus>;
  login(pin: string): Promise<void>;
  logout(): Promise<void>;
  changePin(newPin: string, currentPin?: string): Promise<void>;
  health(): Promise<Health>;
  state(): Promise<FullState>;
  reconnectHardware(mode?: 'auto' | 'uhd' | 'mock'): Promise<HardwareStatus>;
  stations(band?: Band): Promise<Station[]>;
  patchStation(id: string, patch: { favorite?: boolean; custom_name?: string | null }): Promise<Station>;
  unifiedStations(): Promise<UnifiedStation[]>;
  deleteStation(id: string): Promise<void>;
  uploadLogo(id: string, file: File): Promise<Station>;
  deleteLogo(id: string): Promise<Station>;
  tune(request: TuneRequest, options?: { signal?: AbortSignal }): Promise<TunedState>;
  startScan(band: ScanScope, rdsPeek?: boolean): Promise<{ scan_id: string; status: 'running' }>;
  stopScan(): Promise<void>;
  putAudio(patch: { output?: AudioOutput; mac_volume?: number; muted?: boolean }): Promise<AudioState>;
  settings(): Promise<Settings>;
  putSettings(patch: SettingsPatch): Promise<Settings>;
  connectControl(onEvent: (event: ControlEvent) => void, onStatus: (open: boolean) => void): () => void;
}
