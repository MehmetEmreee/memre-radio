# Birleşik DAB+ ve FM API eki

Bu ek `/api/v1` ve `/ws/control` sözleşmesini genişletir. Eski `Station` kayıtları, bant filtreleri, tek bant taramaları, doğrudan frekans seçimi ve PCM protokolü aynı uçlardan kullanılabilir.

## İstasyon listesi ve oynatma

- `GET /api/v1/stations/unified` → `{ "stations": UnifiedStation[] }`.
- `GET /api/v1/state` ve WS `snapshot` olayında aynı liste `unified_stations` alanında gelir.
- `POST /api/v1/tune` gövdesi `{ "unified_station_id": "fm-92000" }` olduğunda birleşik istasyonu seçer. Yanıt, çalmaya başlayan gerçek kaynağın `TunedState` nesnesidir. Taramada veya kaynak seçilemediğinde mevcut hata zarfıyla HTTP 409 döner.
- Eski `{ "band": "fm", "freq_khz": 92000, "station_id": "fm-92000" }` biçimi doğrudan FM frekansını seçer. Eski DAB biçimi de doğrudan servisi seçer. Birleşik listedeki bir satıra tıklandığında yeni gövdeyi kullanın.
- Birleşik satırın `id` alanı kaynak kayıtlarından biridir. Yeni bir eşleşme sonrası değişebilir. Sunucu birleşik kimliği veya grubun hâlen var olan bir kaynak kimliğini kabul eder. Favori, özel ad ve logo işlemlerinde mevcut kaynağın `Station.id` alanı kullanılır. Kaynak dizileri yayın kayıtlarını ve son ölçümü içerir. Anlık rozet için `active_source` kullanılır.

```ts
// Legacy* türleri API_CONTRACT.md'deki mevcut türlerdir.
export type Band = "dab" | "fm";
export type LinkEvidence = "fig" | "pi_sid" | "name";

export interface StationLink {
  fm_id: string;
  dab_id: string;
  evidence: LinkEvidence;
}

export type FmSource = LegacyStation & { band: "fm"; service_id: null };
export type DabSource = LegacyStation & { band: "dab"; service_id: string };
export type TunedState = LegacyTunedState & { active_source: Band | null };

export interface UnifiedStation {
  id: string;
  name: string;
  fm: FmSource[];   // Kaynak yoksa []
  dab: DabSource[]; // Kaynak yoksa []
  links: StationLink[];
  active_source: Band | null;
}

export type TuneRequest =
  | { unified_station_id: string }
  | { band: Band; freq_khz: number; service_id?: string; station_id?: string };

export type Settings = LegacySettings & { dab_fm_auto: boolean };
export type ScanScope = Band | "all";

export type ScanState = LegacyScanState & { scope: ScanScope | null };
export interface ScanRequest {
  band: ScanScope;
  rds_peek?: boolean;
}

export interface ServiceFollowing {
  enabled: boolean;
  station_id: string | null;   // Birleşik kimlik
  status: "disabled" | "idle" | "dab" | "fm_fallback";
}

export interface SourceSwitched {
  station_id: string;          // Birleşik kimlik
  from: Band | null;
  to: Band;
  reason: "dab_unavailable" | "dab_lost" | "dab_recovered";
}

export type FullState = Omit<LegacyFullState, "tuned" | "scan" | "settings"> & {
  tuned: TunedState;
  scan: ScanState;
  settings: Settings;
  unified_stations: UnifiedStation[];
  service_following: ServiceFollowing;
};

export type FollowingEvent =
  | { type: "service_following"; payload: ServiceFollowing }
  | { type: "source_switched"; payload: SourceSwitched };
```

Aşağıdaki mock satırında kaynak nesneleri okunabilirlik için kısaltılmıştır. API her kaynak için tüm eski `Station` alanlarını gönderir.

```json
{
  "stations": [
    {
      "id": "fm-92000",
      "name": "Kral-FM",
      "fm": [{"id":"fm-92000","band":"fm","freq_khz":92000,"service_id":null,"rds_pi":"3202","rds_ps":"KRAL FM "}],
      "dab": [{"id":"dab-225648-4830","band":"dab","freq_khz":225648,"service_id":"4830","ensemble":"Memre Test"}],
      "links": [{"fm_id":"fm-92000","dab_id":"dab-225648-4830","evidence":"name"}],
      "active_source": "dab"
    }
  ]
}
```

## Otomatik geçiş ve WebSocket

`PUT /api/v1/settings` gövdesi `{"dab_fm_auto":false}` ayarı SQLite'a yazar. Varsayılan açıktır. Kapalıyken yeni birleşik seçim varsa FM'i kullanır. Yalnız DAB servisi olan istasyon DAB'dan seçilebilir. Ayarı değiştirirken mevcut yayın sürer.

Eşleşmiş bir birleşik istasyon seçilince:

- DAB+'ın hızlı açıldığı biliniyorsa `POST /api/v1/tune` doğrudan DAB+ durumuyla döner. İstekten sonra 900 ms içinde DAB+ sesi çözülmezse FM durumuyla döner.
- Bilinmiyorsa ya da sinyal zayıfsa hemen FM durumuyla döner ve `service_following.status` `fm_fallback` olur. Sunucu FM çalarken DAB+'ı arkada dener.
- DAB+ doğrulanınca `tuned` ve `source_switched` (`dab_recovered`) olayları gelir. Başarısız denemeler 25, 50, 100 ve en çok 200 sn arayla yinelenir.

Tek kaynaklı istasyonlar kendi kaynağından açılır. `band` ve `freq_khz` ile kaynak açıkça seçilmişse seçim sabit kalır. Açılışta kayıtlı bir eşleşme varsa aynı kural uygulanır; kullanılabilir DAB+ istasyonu yoksa 92,0 MHz FM açılır.

DAB+ çalarken kilit en az 500 ms kaybolursa veya PCM yaklaşık 1,5 saniye kesilirse otomatik geçiş açıkken eşleşmiş FM kaynağına geçilir (`dab_lost`). PCM bağlantısı ve sıra numarası geçiş boyunca devam eder. Eşikler ve gerekçeler: [`MIMARI.md`](MIMARI.md).

`tuned` her gerçek kaynak değişiminde gelir. `tuned.station_id` eski kaynak kimliği olarak kalır. `service_following.station_id` birleşik istasyon kimliğidir. `status="idle"` seçimin izlenebilir bir FM/DAB çifti yokken veya yayın çalmazken kullanılır. `status="fm_fallback"` FM kullanıldığını ve DAB yoklamasının devrede olduğunu gösterir. Otomatik geçiş olayı bir kez gelir. `from:null` birleşik istasyon ilk seçilirken DAB denemesi başarısız olduğunda kullanılır.

```json
{"type":"source_switched","payload":{"station_id":"fm-92000","from":"dab","to":"fm","reason":"dab_lost"}}
```

```json
{"type":"service_following","payload":{"enabled":true,"station_id":"fm-92000","status":"fm_fallback"}}
```

İstemci `tuned` olayında aktif kaynak rozetini güncelleyebilir. `station_updated` sonrasında birleşik listeyi kısa bir gecikmeyle tekrar alın. `snapshot` ve tarama tamamlanınca listeyi yenileyin.

## Tarama ve eşleşme

`POST /api/v1/scan/start` gövdesi `{"band":"all"}` olduğunda DAB+ ve RDS incelemeli FM sırayla taranır. FM ve DAB tek bant istekleri de kullanılabilir. `scan.scope` bütün isteği, `scan.band` o anda taranan bandı gösterir. Birleşik ilerlemenin ilk yarısı DAB+, ikinci yarısı FM'dir. `found_count` fiziksel kaynak sayısıdır. Bir bant hata verirse diğer bant denenir, bulunan kaynaklar saklanır ve son durum `error` olur.

SQLite eşleşmeleri alımdan gelen üç kanıta dayanır. Etkin ulusal FIG 0/6 hard link ve FIG 0/21 FM/RDS frekans duyuruları önceliklidir. Ardından 16 bit DAB SId ile RDS PI eşitliği gelir. Son olarak noktalama, boşluk, harf büyüklüğü ve Türkçe karakter farklılıkları giderildikten sonra tekil PS ve DAB etiket eşleşmesi değerlendirilir. Yumuşak bağlantılar ve belirsiz ad eşleşmeleri otomatik geçişe alınmaz. [ETSI EN 300 401 §8.1.8 ve §8.1.15](https://www.etsi.org/deliver/etsi_en/300400_300499/300401/02.01.01_60/en_300401v020101p.pdf)

FM seçildiğinde `rds.ps` ve `rds.pi` o istasyonun kayıtlı değerlerini gösterebilir. `rds.locked` her zaman anlık RDS kilidini bildirir. Yeni sekiz karakter doğrulanana kadar son geçerli PS ve eşleşme korunur. Farklı bir PI alındığında önceki PS geçersiz sayılır ve eşleşme eldeki kanıtla yeniden değerlendirilir.

`MEMRE_SOURCE=mock` iki birleşik örneği hazır sunar. `fm-88400` PI/SId ile, `fm-92000` ad ile eşleşir. `fm-95600` yalnız FM örneğidir. Mock ve canlı çalışma için ayrı veri dizini kullanın.

## Ses çıkışı ve kontrol bağlantısı

- Oynat düğmesi için `PUT /api/v1/audio` gövdesi `{"play":true}` olabilir. Sunucu isteğin ağ bağlantısından ve adresinden cihazı belirler. Mac'teki localhost sayfası `mac`, LAN üzerinden giren cihaz `browser` çıkışını alır. `play:true` varsayılan olarak sesi açar. Aynı istekteki açık `output` ve `muted` değerleri önceliklidir. Eski ses ayarı istekleri geçerlidir. `both` çıkışını seçmek için `output:"both"` gönderin.
- Açılışta çıkış `browser` olur. Başarılı bir `POST /api/v1/tune` oynatmayı başlattığı için çıkışı isteği gönderen cihaza yönlendirir ve mevcut sessize alma durumunu korur. `MEMRE_DEFAULT_AUDIO_OUTPUT` açılış çıkışını ve otomatik yönlendirmeyi değiştirir.
- `signal_metrics` saniyede en çok iki kez gönderilir. Mevcut `/ws/control` bağlantısında olay şeması aynıdır. `/ws/control?metrics=delta` bağlantısında ilk ölçüm ve her `tuned` olayından sonraki ilk ölçüm tamdır. Sonraki `signal_metrics` yüklerini son ölçümle birleştirin. Aynı değerler tekrar gönderilmez.
- Sunucu kontrol bağlantısı açıldığında bir kez `snapshot` gönderir. İstemci çok geride kalırsa veya bir istasyon silinirse bağlantı kapanır. Yeniden bağlanınca yeni snapshot alınır. `/ws/audio` ve WAV, 48 kHz stereo PCM ve 20 ms ses çerçevelerini korur.

## DAB+ ölçüm alanları

- DAB+ oynatılırken `signal_metrics` en çok saniyede iki kez güncellenir. `snr_db` welle-cli'nin OFDM faz referansı taşıyıcılarından ve koruma bandından çıkardığı SNR kestirimidir. Bu alanda kilit kaybında 0, ölçüm desteklenmiyorsa `null` gönderilir. DAB+ için kalibre RSSI yoktur, dolayısıyla `rssi_dbm` alanı `null` ve `rssi_calibrated` alanı `false` olur.
- `dab_quality` içinde `locked`, `snr_db`, `fic_crc_pct` ve `aac_success_pct` bulunur. Yüzdeler son yayımlanan ölçümden bu yana sayılan bloklara dayanır. FIC oranı geçerli FIB / toplam FIB, AAC oranı başarılı AAC çağrısı / (AAC çağrısı + AAC öncesi AU CRC hatası) olarak hesaplanır. MSC süperçerçeve senkronu kurulamadığında bazı AU'lar bu hesaba hiç ulaşmaz. Örneksiz veya desteği olmayan oran `null` olur.
- `dab_audio_underrun_frames` ve `dab_audio_dropped_frames` işlem açılışından beri birikir. İlki ilk tamponlama dahil verisiz 20 ms DAB+ dilimlerini, ikincisi PCM kuyruğu doluyken atılan 20 ms dilimlerini gösterir. WS ve WAV 48 kHz stereo PCM paylaşır. DAB+ sesi 160 ms birikince başlar, yedek çalarken 320 ms'ye tamamlanır.
- `MEMRE_DAB_STATS=1` IQ, OFDM/FIC/MSC ve PCM sayaçlarını saniyede yaklaşık bir kez günlükler. `MEMRE_DAB_TRACE=1` welle-cli stderr çıktısını da açar. `--dab-diagnose 227360 3219 120 50` aynı alıcı hattını, ses cihazına çıkış vermeden, 227,360 MHz'deki 3219 servisiyle ve sabit 50 dB kazançla 120 saniye sınar. Son argüman `agc` ile donanım AGC'si denenebilir.
