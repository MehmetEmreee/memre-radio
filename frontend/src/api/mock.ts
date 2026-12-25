/** Yalnızca VITE_MOCK_API=true iken yüklenir: arayüz önizlemesi (ses yok). */
import type { Backend, ControlEvent, FullState, Station } from './types';

const station = (
  id: string,
  freq_khz: number,
  name: string,
  dominant_color: string,
  accent_color: string,
  extra: Partial<Station> = {},
): Station => ({
  id,
  band: 'fm',
  freq_khz,
  name,
  signal_db: 28,
  stereo: true,
  favorite: false,
  logo_source: 'generated',
  dominant_color,
  accent_color,
  ...extra,
});

export function createMock(): Backend {
  let emit: (event: ControlEvent) => void = () => undefined;
  let scanTimer: number | undefined;
  const state: FullState = {
    tuned: { band: 'fm', freq_khz: 92000, station_id: 's2', playing: true },
    rds: {
      freq_khz: 92000,
      ps: 'MAVİ DALGA',
      rt: 'Şimdi yayında: Gün batımı seçkisi — kesintisiz müzik, canlı yayın',
      pty: 10,
      pty_label: 'Pop Müzik',
      tp: false,
      ta: false,
      locked: true,
    },
    dab: { available: false },
    audio: {
      output: 'both',
      mac_volume: 0.7,
      mac_available: true,
      mac_device_name: 'Mac Hoparlörü',
      muted: false,
      sample_rate: 48000,
      channels: 2,
    },
    scan: { status: 'idle', progress_pct: 0, found_count: 0 },
    hardware: { state: 'mock', source_mode: 'mock', fpga_ok: true },
    settings: {
      rf_gain_db: 44,
      rf_agc: false,
      rf_gain_mode: 'channel_auto',
      dab_gain_mode: 'channel_auto',
      dab_gain_db: 50,
      fm_diversity: false,
      deemphasis_us: 50,
      fm_scan_threshold_db: 10,
      source_mode: 'mock',
      dab_fm_auto: true,
    },
    unified_stations: [],
    service_following: { enabled: true, station_id: null, status: 'idle' },
    stations: [
      station('s1', 89400, 'Kent Haber', '#7c2d12', '#fb923c'),
      station('s2', 92000, 'Mavi Dalga', '#0c4a6e', '#38bdf8', { favorite: true }),
      station('s3', 96600, 'Nostalji Saati', '#4c1d95', '#c084fc'),
      station('s4', 100200, 'Boğaz FM', '#064e3b', '#34d399', { favorite: true }),
      station('s5', 104800, 'Gece Caz', '#831843', '#f472b6'),
    ],
  };
  const clone = <T>(value: T): T => structuredClone(value);
  const find = (id: string) => {
    const found = state.stations.find((item) => item.id === id);
    if (!found) throw new Error('İstasyon bulunamadı');
    return found;
  };
  const changed = (item: Station) => {
    emit({ type: 'station_updated', payload: clone(item) });
    return clone(item);
  };

  return {
    authStatus: async () => ({ authenticated: true, auth_required: false, is_localhost: true }),
    login: async () => undefined,
    logout: async () => undefined,
    changePin: async () => undefined,
    health: async () => ({
      status: 'ok',
      version: 'taklit',
      hardware: clone(state.hardware),
      dab_available: false,
      lan_urls: [location.origin],
    }),
    state: async () => clone(state),
    reconnectHardware: async () => clone(state.hardware),
    stations: async () => clone(state.stations),
    unifiedStations: async () => [],
    patchStation: async (id, patch) => changed(Object.assign(find(id), patch)),
    deleteStation: async (id) => {
      state.stations = state.stations.filter((item) => item.id !== id);
    },
    uploadLogo: async (id, file) => {
      const url = URL.createObjectURL(file);
      return changed(Object.assign(find(id), { logo_source: 'manual', logo_url: url, logo_thumb_url: url }));
    },
    deleteLogo: async (id) =>
      changed(Object.assign(find(id), { logo_source: 'generated', logo_url: null, logo_thumb_url: null })),
    tune: async (request) => {
      const target =
        'unified_station_id' in request ? find(request.unified_station_id) : { ...request, id: request.station_id };
      state.tuned = {
        band: target.band,
        freq_khz: target.freq_khz,
        station_id: target.id,
        playing: true,
        active_source: target.band,
      };
      return clone(state.tuned);
    },
    startScan: async (band) => {
      let pct = 0;
      window.clearInterval(scanTimer);
      scanTimer = window.setInterval(() => {
        pct += 4;
        state.scan = {
          status: pct >= 100 ? 'complete' : 'running',
          scope: band,
          band: band === 'dab' ? 'dab' : 'fm',
          progress_pct: Math.min(100, pct),
          current_freq_khz: 87500 + pct * 205,
          found_count: Math.floor(pct / 20),
        };
        emit({ type: 'scan_progress', payload: clone(state.scan) });
        if (pct >= 100) window.clearInterval(scanTimer);
      }, 250);
      return { scan_id: 'mock', status: 'running' };
    },
    stopScan: async () => {
      window.clearInterval(scanTimer);
      state.scan = { ...state.scan, status: 'stopped' };
      emit({ type: 'scan_progress', payload: clone(state.scan) });
    },
    putAudio: async (patch) => clone(Object.assign(state.audio, patch)),
    settings: async () => clone(state.settings),
    putSettings: async (patch) => clone(Object.assign(state.settings, patch)),
    connectControl(onEvent, onStatus) {
      emit = onEvent;
      onStatus(true);
      onEvent({ type: 'snapshot', payload: clone(state) });
      const metrics = window.setInterval(() => {
        onEvent({
          type: 'signal_metrics',
          payload: {
            freq_khz: state.tuned.freq_khz,
            rssi_dbm: -52 + Math.random() * 3,
            snr_db: 29 + Math.random() * 3,
            stereo: true,
            pilot_locked: true,
            rds_locked: true,
            audio_level: 0.2 + Math.random() * 0.6,
          },
        });
      }, 200);
      return () => window.clearInterval(metrics);
    },
  };
}
