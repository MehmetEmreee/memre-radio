# memre-radio — Dondurulmuş API ve Protokol Sözleşmesi (`API_CONTRACT.md`)

**Sürüm:** `1.0.0` (AM kapsam dışı; FM + DAB+, Çift Ses Çıkışı, Tek Kullanıcı PIN Auth)  
**Sunucu Varsayılanı:** `0.0.0.0:8765` (`MEMRE_HOST`, `MEMRE_PORT`)  
**Statik Dosyalar:** `MEMRE_FRONTEND_DIR` (`../frontend/dist`) kök `/` altından sunulur; API dışı yollar SPA `index.html`'e düşer.

---

## 1. Güvenlik Başlıkları (Tüm Yanıtlarda)
- `X-Content-Type-Options: nosniff`
- `Referrer-Policy: no-referrer`
- `Content-Security-Policy`:
  `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; media-src 'self' blob:; connect-src 'self' ws: wss:; object-src 'none'; base-uri 'self'; frame-ancestors 'none'`

---

## 2. Kimlik Doğrulama (Single-User PIN)

### Kurallar
- PIN: `MEMRE_PIN` ile verilir ya da SQLite'ta güncellenir (örnek: `482913`).
- `MEMRE_LOCALHOST_BYPASS=true` (varsayılan) iken istemci socket adresi loopback (`127.0.0.1` / `::1`) **ve** `Host` başlığı `localhost` / `127.0.0.1` / `[::1]` ise (veya `X-Forwarded-For` yoksa) istek doğrudan yetkilendirilmiş sayılır.
- Aksi halde tüm `/api/v1/*` (hariç: `GET /api/v1/auth/status`, `POST /api/v1/auth/login`, `GET /api/v1/health`) ve `/ws/*`, `/api/v1/audio/stream.wav` isteklerinde geçerli oturum aranır:
  1. Cookie: `memre_token=<token>`
  2. Header: `Authorization: Bearer <token>`
  3. Query param (WS ve `<audio>` için): `?token=<token>`
- Yetkisiz istekte HTTP `401 Unauthorized` (`{ "error": "unauthorized", "message": "PIN doğrulaması gerekiyor" }`) döner.

### Uçlar
- `GET /api/v1/auth/status`
  ```json
  {
    "authenticated": true,
    "auth_required": false,
    "is_localhost": true
  }
  ```
- `POST /api/v1/auth/login`
  - İstek: `{ "pin": "482913" }`
  - Başarılı (`200`): `{ "ok": true, "token": "<hex-token>" }` + `Set-Cookie: memre_token=<hex-token>; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000`
  - Hatalı PIN (`401`): `{ "error": "invalid_pin", "message": "PIN hatalı" }`
- `POST /api/v1/auth/logout` -> `200 { "ok": true }` (cookie temizlenir)
- `PUT /api/v1/auth/pin` (auth gerekli)
  - İstek: `{ "current_pin": "482913", "new_pin": "1234" }` (`new_pin` 4–8 rakam; `is_localhost` iken `current_pin` opsiyonel ama gönderilirse doğrulanır)
  - Başarılı (`200`): `{ "ok": true }`

---

## 3. Veri Modelleri (TypeScript & Rust Birebir Uyumlu)

```ts
export type Band = "fm" | "dab";
export type AudioOutput = "mac" | "browser" | "both" | "muted";
export type LogoSource = "manual" | "dab_mot" | "generated";

export interface HardwareStatus {
  state: "connected" | "mock" | "busy" | "disconnected" | "error";
  source_mode: "auto" | "uhd" | "mock" | "iq_file";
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
  mac_volume: number; // 0.0 .. 1.0
  mac_available: boolean;
  mac_device_name?: string | null;
  muted: boolean;
  sample_rate: 48000;
  channels: 2;
}

export interface ScanState {
  status: "idle" | "running" | "complete" | "stopped" | "error";
  band?: Band | null;
  phase?: "spectrum" | "rds_peek" | "dab_channels" | "done" | null;
  progress_pct: number; // 0..100
  current_freq_khz?: number | null;
  found_count: number;
  message?: string | null;
}

export interface Settings {
  rf_gain_db: number; // 0..76
  rf_agc: boolean;
  deemphasis_us: 50 | 75;
  fm_scan_threshold_db: number; // ör. 10.0
  source_mode: "auto" | "uhd" | "mock";
}

export interface SignalMetrics {
  freq_khz: number;
  rssi_dbm: number;
  snr_db: number;
  stereo: boolean;
  pilot_locked: boolean;
  rds_locked: boolean;
  audio_level: number; // 0.0 .. 1.0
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
}
```

---

## 4. REST Uçları (`/api/v1`)

| Metot & Yol | Açıklama | İstek / Yanıt |
|---|---|---|
| `GET /api/v1/health` | Sağlık & donanım özeti | `{ "status": "ok", "version": "0.1.0", "hardware": HardwareStatus, "dab_available": bool, "lan_urls": string[] }` |
| `GET /api/v1/state` | Tam anlık durum | `FullState` |
| `POST /api/v1/hardware/reconnect` | B210 yeniden bağlan / mod değiştir | İstek opsiyonel `{ "source_mode"?: "auto"\|"uhd"\|"mock" }` -> `HardwareStatus` |
| `GET /api/v1/stations` | İstasyon listesi (`?band=fm\|dab`) | `{ "stations": Station[] }` |
| `PATCH /api/v1/stations/:id` | Favori / özel ad güncelle | İstek `{ "favorite"?: bool, "custom_name"?: string \| null }` -> `Station` |
| `DELETE /api/v1/stations/:id` | İstasyonu sil | `{ "ok": true }` |
| `POST /api/v1/stations/:id/logo` | Özel logo yükle (`multipart/form-data`, field `file`, max 5 MB, PNG/JPG/WebP) | `Station` (`logo_source: "manual"`, `logo_url`, `logo_thumb_url`, `dominant_color`, `accent_color`) |
| `DELETE /api/v1/stations/:id/logo` | Özel logoyu kaldır | `Station` |
| `GET /api/v1/logos/:filename` | Kayıtlı logo görselini sun | Görsel byte'ları (`image/webp` veya `image/png`) |
| `POST /api/v1/tune` | Frekans/istasyon ayarla | İstek `{ "band": Band, "freq_khz": number, "service_id"?: string, "station_id"?: string }` -> `TunedState` |
| `POST /api/v1/scan/start` | Band taraması başlat | İstek `{ "band": Band, "rds_peek"?: bool }` -> `{ "scan_id": string, "status": "running" }` |
| `POST /api/v1/scan/stop` | Taramayı durdur | `{ "ok": true }` |
| `PUT /api/v1/audio` | Ses çıkışı & Mac sesi güncelle | İstek `{ "output"?: AudioOutput, "mac_volume"?: number, "muted"?: bool }` -> `AudioState` |
| `GET /api/v1/settings` | Ayarları getir | `Settings` |
| `PUT /api/v1/settings` | Ayarları güncelle | İstek kısmi/tam `Settings` -> `Settings` |
| `GET /api/v1/audio/stream.wav` | Kesintisiz WAV PCM16 akışı (48 kHz stereo) | `audio/wav` stream (Safari arka plan / fallback) |

---

## 5. WebSocket Protokolleri

### `WS /ws/control`
Bağlandığı anda sunucu önce `{ "type": "snapshot", "payload": FullState }` yollar. Ardından tüm olaylar şu zarfla gönderilir:
```json
{ "type": "<event_name>", "payload": { ... } }
```
Desteklenen `type` değerleri:
- `"snapshot"` -> `FullState`
- `"tuned"` -> `TunedState`
- `"signal_metrics"` -> `SignalMetrics` (saniyede ~5 kez)
- `"rds_update"` -> `{ "station_id"?: string, "freq_khz": number, "pi"?: string, "ps"?: string, "rt"?: string, "pty"?: number, "pty_label"?: string, "tp": boolean, "ta": boolean, "locked": boolean }`
- `"dab_update"` -> `DabState`
- `"scan_progress"` -> `ScanState & { "found_station"?: Station }`
- `"station_updated"` -> `Station`
- `"audio_state"` -> `AudioState`
- `"hardware_status"` -> `HardwareStatus`

### `WS /ws/audio`
Sunucu 20 ms'lik (960 stereo örnek @ 48.000 Hz) binary WebSocket çerçeveleri (`Message::Binary`) yollar:
- **16-byte Little-Endian Başlık:**
  - `0..4`: ASCII `"MRAD"` (`[0x4d, 0x52, 0x41, 0x44]`)
  - `4`: `u8` versiyon = `1`
  - `5`: `u8` codec = `0` (`PCM_S16LE` interleaved L, R)
  - `6..8`: `u16` flags = `0` (bit 0 = stereo=1 / mono=0, ileride kullanım için `0`)
  - `8..12`: `u32` sequence number (artan sayaç)
  - `12..16`: `u32` sample rate = `48000`
- **Payload (`16..3856`):** `960 * 2` adet `i16` little-endian ses örneği (`3840` byte; toplam çerçeve `3856` byte).
