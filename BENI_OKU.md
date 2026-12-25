# memre-radio — Beni Oku

SDR kartı (B210) ile FM + DAB+ radyo. İstasyon adları, radyo metni, tür ve DAB+ görselleri yalnızca yayından gelir; internet kullanılmaz.

## Açmak
1. SDR kartını USB 3 porta tak. Gqrx / SDRangel açıksa kapat (kartı meşgul ederler).
2. Radyoyu başlat (kurulum ve komut: `README.md` → Kurulum).
3. Mac'te tarayıcıdan `http://localhost:8765` adresini aç (Mac'te PIN sorulmaz). Terminal penceresi açık kalmalı; kapatmak için orada **Ctrl+C**.

## Telefondan
- Telefon ve Mac aynı Wi-Fi'de olmalı.
- Safari'de: `http://<bilgisayarın-yerel-ip>:8765`. IP adresi Sistem Ayarları → Wi-Fi → Ayrıntılar'da yazar.
- PIN: `MEMRE_PIN` ortam değişkeniyle ya da Ayarlar → PIN Değiştir ile belirlenir. İlk kurulumda mutlaka kendi PIN'ini ver.
- **Bağlanmıyorsa:** macOS "gelen ağ bağlantılarını kabul etsin mi?" diye sorarsa **İzin Ver**. Sormazsa: Sistem Ayarları → Ağ → Güvenlik Duvarı → Seçenekler → `memre-radio` için "Gelen bağlantılara izin ver".
- İlk dokunuşta "Sesi Başlat"a bas (iPhone kuralı). Kilit ekranında çalması için Ses → "Safari Arka Plan Akışı".
- İstersen Safari → Paylaş → "Ana Ekrana Ekle" ile uygulama gibi kullan.

## Kullanım
- **Tara:** FM + DAB+ birlikte taranır. FM bandı yaklaşık 3 saniye sürer ve dolu bir şehirde 90'dan fazla istasyon bulabilir; DAB+ daha uzun sürer. Tarama sırasında ses kısa süre susabilir.
- **Kaydır:** Ortaya gelen istasyon çalar. Önceki/Sonraki istasyon atlar, basılı tutunca hızlanır. Alttaki frekans cetveli sürüklenerek ince ayar yapılır.
- **Hız:** FM istasyonları yaklaşık 0,1 saniyede, aynı gruptaki DAB+ istasyonları neredeyse anında değişir. Başka bir DAB+ grubuna geçiş 1 saniyeye kadar sürer.
- **DAB+ hızlıysa DAB+, değilse FM:** Hem FM hem DAB+ yayını olan istasyon, DAB+ hızlı açılabiliyorsa doğrudan DAB+ ile başlar. Açılamıyorsa hemen FM'den çalar, DAB+'ı arkada arar ve hazır olunca kendiliğinden geçer; bu birkaç dakika sürebilir. DAB+ koparsa aynı istasyonun FM'ine döner. Karttaki rozet çalan kaynağı gösterir. Otomatik geçiş Ayarlar'dan kapatılabilir.
- **Ses:** Mac hoparlörü / bu cihaz / ikisi / sessiz.
- **Logo:** Kapaktaki resim düğmesiyle istasyona kendi resmini yükle. DAB+ yayını görsel gönderiyorsa o da kullanılır.

## Bilinen eksikler
- Gerçek iPhone'da uzun süreli dinleme denenmedi.
- Bazı istasyonlar radyo metni göndermiyor; bu yayının kendisinden.
- Eski istasyon kayıtları yeni taramayla silinmez.
- AM yok (kart 70 MHz altını alamıyor).

Nasıl çalıştığı ve neden böyle olduğu: `docs/MIMARI.md`.
