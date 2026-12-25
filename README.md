# memre-radio

SDR tabanlı **FM + DAB+ radyo tarayıcı ve oynatıcı**. İstasyon adı, açıklama, program türü ve logolar yalnızca yayının kendisinden okunur (FM RDS, DAB+ FIC/DLS/MOT). İnternetten hiçbir istasyon verisi alınmaz.

Telefon öncelikli, masaüstünde de tam çalışan modern bir web arayüzü sunar. Ses, yerel bilgisayarın hoparlöründen veya tarayıcıdan (aynı ağdaki telefon) çalınabilir.

## Ekran görüntüleri

![Masaüstü — DAB+ görünümü](screenshots/masaustu-dab.png)

<table>
  <tr>
    <td align="center"><img src="screenshots/mobil-ana.png" width="200" alt="Telefon — çalan istasyon"><br><sub>Çalan istasyon</sub></td>
    <td align="center"><img src="screenshots/mobil-kaydirma.png" width="200" alt="Telefon — kaydırma sırasında kartlar"><br><sub>Kartlar parmağı izler</sub></td>
    <td align="center"><img src="screenshots/mobil-liste.png" width="200" alt="Telefon — istasyon listesi"><br><sub>İstasyon listesi</sub></td>
    <td align="center"><img src="screenshots/mobil-gecis.png" width="200" alt="Telefon — DAB+ → FM geçişi"><br><sub>DAB+ → FM otomatik geçiş</sub></td>
  </tr>
</table>

<sub>Görüntüler SDR kartı olmadan, uydurma yayın verisiyle alındı. İstasyon adları ve logolar gerçek yayınlara ait değildir.</sub>

## Özellikler

- **FM:** stereo, RDS (PS, RT, PTY, PI; EBU Latin → Türkçe karakter).
- **FM taraması:** her adayı içeriğiyle doğrular. Dolu bir şehir bandında yaklaşık 3 saniyede 90'dan fazla istasyon buldu.
- **Hızlı geçiş:** FM istasyonları yaklaşık 0,1 sn'de, aynı gruptaki DAB+ servisleri 0,02 sn'de değişir (B210 ile ölçüldü).
- **DAB+:** `welle-cli` yan süreci üzerinden ensemble tarama, servis çözme, DLS metni, MOT slayt/logo.
- **Birleşik istasyon listesi:** aynı istasyonun FM ve DAB+ yayınını RDS PI ↔ DAB SId ve ad benzerliğiyle eşleştirir.
- **Doğrudan DAB+:** eşleşmiş istasyon, DAB+ hızlı açılabiliyorsa yaklaşık 1 saniye içinde DAB+ ile başlar, yoksa hemen FM çalar. DAB+ kaybolursa FM'e, geri gelince DAB+'a döner.
- **Arayüz:** parmağı izleyen cover-flow istasyon seçici, istasyon rengine uyan ışık, kaynak rozetleri, sinyal göstergesi, favoriler, elle logo yükleme.
- **Ses yolları:** Mac hoparlörü (CoreAudio), tarayıcı (AudioWorklet / WAV akışı), ikisi birden veya sessiz.
- **Erişim:** localhost şifresiz; yerel ağdan erişimde PIN + oturum token'ı.

## Donanım

- AD9361 tabanlı USRP B210 / B210 mini (UHD 4.x). Alım aralığı 70 MHz – 6 GHz; bu yüzden AM desteklenmez.
- FM (87.5–108 MHz) ve DAB+ Band III (174–240 MHz) için uygun anten.
- Not: B210'un iki RX kanalı ortak LO kullanır; FM ve DAB+ aynı anda alınamaz (ayrıntı: [`docs/MIMARI.md`](docs/MIMARI.md)).

## Mimari

| Katman | Teknoloji |
|---|---|
| Backend | Rust (tokio, axum, rusqlite, cpal), libuhd C API (FFI), yerel RDS çözücü |
| DAB+ | `welle-cli` 2.7 (yamalı; `tools/*.patch`) |
| Frontend | React 19, TypeScript, Vite 6, Tailwind CSS v4, motion |
| Test | `cargo test`, Playwright E2E (mock backend) |

Ayrıntılar: [`docs/API_CONTRACT.md`](docs/API_CONTRACT.md), [`docs/API_EK_DAB_FM.md`](docs/API_EK_DAB_FM.md), [`docs/MIMARI.md`](docs/MIMARI.md).

## Kurulum

Gereksinimler: macOS, [Homebrew](https://brew.sh), Rust (stable), Node.js 20+, UHD 4.x (`brew install uhd`).

```bash
# DAB+ çözücüsü: welle.io 2.7'yi indirir, tools/*.patch dosyalarını uygular, tools/bin/welle-cli üretir
scripts/install-dab-deps.sh

# Backend
(cd backend && cargo build --release)

# Frontend
(cd frontend && npm ci && npm run build)

# Çalıştırma (kendi PIN'inizi verin)
cd backend
MEMRE_PIN=<4-8 rakam> MEMRE_WELLE_CLI=../tools/bin/welle-cli ./target/release/memre-radio
```

İlk adım yalnız DAB+ içindir; atlanırsa FM çalışır. Kartın FPGA dosyasını `scripts/check-uhd.sh` denetler.

Uygulama `http://localhost:8765` adresinde açılır; aynı ağdaki telefondan `http://<bilgisayarın-yerel-ip>:8765`.

### Yapılandırma

| Değişken | Varsayılan | Açıklama |
|---|---|---|
| `MEMRE_PORT` | `8765` | HTTP/WS portu |
| `MEMRE_PIN` | geliştirme varsayılanı | LAN erişim PIN'i (4–8 rakam). **Üretimde mutlaka verin.** |
| `MEMRE_LOCALHOST_BYPASS` | `true` | localhost'ta PIN istenmez |
| `MEMRE_SOURCE` | `auto` | `auto` / `uhd` / `mock` / `iq_file` |
| `MEMRE_DEFAULT_AUDIO_OUTPUT` | `browser` | `browser` / `mac` / `both` / `muted` |
| `MEMRE_DATA_DIR` | `./data` | SQLite veritabanı ve logolar |
| `MEMRE_FRONTEND_DIR` | `../frontend/dist` | derlenmiş arayüz |
| `MEMRE_WELLE_CLI` | — | `welle-cli` yolu |

## Test

```bash
(cd backend && cargo test && cargo clippy --all-targets && cargo build --release)
(cd frontend && npm ci && npm run build && npm run check:dist)
(cd e2e && npm ci && npx playwright install chromium && npm run refresh-bin && npx playwright test)
```

E2E testleri gerçek donanım olmadan simülasyon kaynağıyla (port 8766) çalışır. `npm run shots` ekran görüntülerini yeniler.

## Durum

FM, DAB+, tarama ve otomatik geçiş B210 ile denendi. Bilinen eksikler: gerçek iPhone'da uzun süreli dinleme denenmedi, DAB+ ağır işlemci yükü altında kartla ölçülmedi.

## Lisans

Bu projenin kendi kaynak kodu [MIT](LICENSE) lisanslıdır. Üçüncü taraf bileşenler: [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
