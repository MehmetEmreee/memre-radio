# Mimari ve kalıcı kararlar

Kodun neden böyle olduğunu anlatan kısa özet. API biçimleri: [`API_CONTRACT.md`](API_CONTRACT.md) ve [`API_EK_DAB_FM.md`](API_EK_DAB_FM.md).

## Genel yapı

- **Kapsam:** yalnız FM (87,5–108 MHz) ve DAB+ (Band III, 174–240 MHz). AM yok, çünkü kart 70 MHz'in altını almaz.
- **İnternet yok:** istasyon adı, metin ve görsel yalnız yayından ya da kullanıcının yüklediği dosyadan gelir. Arka uçta dış HTTP istemcisi bulunmaz; arayüz `default-src 'self'` ile sunulur ve `npm run check:dist` dış adres arar.
- **Kartın tek sahibi** Rust arka ucudur. DAB+ için IQ akışını `welle-cli` sürecine borudan verir.
- **Ses tek yerden dağılır:** aynı 20 ms'lik çerçeveler Mac hoparlörüne, WebSocket'e ve WAV akışına gider.
- **Telefonda ses:** düz HTTP'de tarayıcı `AudioWorklet` vermez. O durumda zamanlanmış `AudioBufferSourceNode` kullanılır; kilit ekranı için WAV akışı vardır.

## B210 sınırları

- İki alıcı girişi aynı yerel osilatörü paylaşır, bu yüzden FM ile DAB+ **aynı anda alınamaz**. Kartta ölçüldü: bir girişin frekansını değiştirmek ötekini de değiştirir.
- Tek kanalda en çok 56 MHz bant alınır; FM ile Band III arası bundan geniştir.
- Canlı dinleme iki bantta da 32,768 MHz ana saat ve 2,048 MS/s kullanır. Bant değişince akış yeniden kurulmaz.
- UHD, 100 MHz'den büyük her frekans sıçramasında DC kalibrasyonunu yineler. Bu kalibrasyon bir kez, iki bandın arasında yapılır.
- Anten girişi ve kazanç, DAB+ grubu başına ölçülüp kart seri numarasıyla saklanır.
- FPGA dosyası açılışta boyut ve SHA-256 ile denetlenir (`scripts/check-uhd.sh`).

## Hızlı istasyon değiştirme

- **DAB+ çözücüsü kapatılmaz:** DAB+'tan çıkınca veri almadan en çok 10 dakika bekler. Dönüşte servis listesi ve taşıyıcı ayarı hazırdır.
- **FM ilk ziyaret:** en yakın bilinen istasyonun kazancıyla hemen çalar. Kazanç gerekirse dinlerken aranır.
- **Alt sınır:** DAB+ yayını 384 ms'ye yayılarak gönderilir. Yeni bir DAB+ grubunun ilk sesi bu yüzden güvenilir biçimde 0,5 saniyenin altına inmez.

Kartla ölçülen ilk ses süreleri (ortanca):

| Geçiş | Süre |
|---|---:|
| FM → FM | 0,10 sn |
| DAB+ aynı grup | 0,02 sn |
| DAB+ → FM | 0,22 sn |
| FM → DAB+, başka grup | 0,6–0,95 sn |

## DAB+ / FM geçiş kuralı

1. Açılışta, ses başlamadan önce eşleşmiş en çok 3 DAB+ grubu denenir ve ilk sesin süresi ölçülür.
2. Eşleşmiş istasyon seçilince DAB+ doğrudan ancak şu durumda başlar: kazancı kayıtlıdır ve aynı grup zaten çalıyordur, son deneme 750 ms içinde ses vermiştir ya da çözücüsü hazır bekliyordur.
3. Önce spektruma bakılır (yaklaşık 40 ms). OFDM bloğunun kenarı gürültüden 5 dB yüksek değilse FM çalar.
4. İstekten sonra 900 ms içinde ses çözülmezse FM'e dönülür. Testte bu yoldaki en uzun sessizlik 960 ms'dir.
5. FM çalarken ses yedeği arkada birikir (yavaşlatma en çok %2, yalnız sesin kendini tekrarladığı yerde). Yedek yetince DAB+ denenir ve kısa bir çapraz geçişle değiştirilir. İlk geçiş yaklaşık 2 dakika 20 saniye sürer.
6. FM açıkça seçilirse FM'de kalınır, arkada DAB+ aranmaz.

Hızlı yedek için sesi %10–20 yavaşlatmak denendi ve bırakıldı: ses duyulur biçimde kalınlaşıyordu.

## FM taraması

- **Gürültü tabanı** yumuşatılmış bant spektrumunun %3'lük diliminden alınır. Ortanca kullanılmaz: dolu bir bantta ortanca dilim gürültü değil, istasyondur.
- Eşiğin 4 dB altına kadar **bütün 100 kHz dilimleri** denenir ve içerikle doğrulanır (0,25 sn).
  - Ortalama frekans kayması 20 kHz'i aşarsa komşu kanaldır.
  - 19 kHz pilotun iki yanındaki gürültü −33 dB/kHz'in altındaysa yayın temizdir, −27,5'in üstündeyse gürültü ya da sızıntıdır. Arada kalan aday ancak pilot veya RDS ile listeye girer.
- Kartla, dolu bir şehir bandında üç tarama: 94, 94 ve 95 istasyon, tarama başına 2,8 sn. Dar bantta net duyulan 84 istasyonun hepsi bulundu. Tarama başına 2 kayıt dar bant ölçümüyle doğrulanamadı.
- Eşikler gerçek B210 kayıtlarından seçildi. Yeni kayıtla denemek için: `memre-radio --fm-tara-dosya <genis.cs16>`.

## Ses önceliği

- 20 ms'lik ses tiki kendi iş parçacığında, zaman kısıtlı öncelikle çalışır. Geciken tik atlanmaz, hemen telafi edilir.
- SDR okuma, FM çözme, UHD ve `welle-cli` iş parçacıkları `USER_INTERACTIVE` QoS ister. macOS bunu yeni iş parçacığına ya da sürece kendiliğinden aktarmaz.
- API, veritabanı ve görsel işleri normal öncelikte kalır.
- Kartla, FM çalarken 15 saniyelik ağır yükte kayıp ses 3380 ms'den 0'a indi. DAB+ yük altında yalnız kayıtlı yayınla sınandı.

## Ölçüm araçları (`tools/olcum/`)

| Araç | İşi |
|---|---|
| `dab_gecis_cihaz.sh` | Kartla FM ↔ DAB+ geçişleri; sonunda GEÇTİ ya da KALDI yazar |
| `cihaz_olcumu.sh` | İki sürümün istasyon değiştirme hızını karşılaştırır |
| `fm_tarama_olc.sh` | FM taramasını dar bantta tek tek dinlemeyle karşılaştırır |
| `ses_yuk_cihaz.sh` | Ağır yük altında ses kesintisini ölçer |
| `dab_replay.py` | Kayıtlı IQ ile yalnız DAB+ çözücüsünü ölçer |

Kart olmadan kayıtlı yayınla çalıştırmak için: `cargo build --release --features replay`, `MEMRE_SOURCE=replay` ve `<kHz>.cf32` dosyalarının klasörü olarak `MEMRE_IQ_DIR`.

## Kaynaklar

- [USRP B2x0 kılavuzu](https://files.ettus.com/manual/page_usrp_b200.html) ve [UHD AD9361 sürücüsü](https://raw.githubusercontent.com/EttusResearch/uhd/v4.9.0.0/host/lib/usrp/common/ad9361_driver/ad9361_device.cpp)
- [ETSI EN 300 401](https://www.etsi.org/deliver/etsi_en/300400_300499/300401/02.01.01_60/en_300401v020101p.pdf) (DAB), [ETSI TS 102 563](https://etsi.org/deliver/etsi_TS/102500_102599/102563/02.01.01_60/ts_102563v020101p.pdf) (DAB+ ses), [ETSI TS 103 176](https://www.etsi.org/deliver/etsi_ts/103100_103199/103176/02.06.01_60/ts_103176v020601p.pdf) (servis izleme)
- [ITU-R BS.412](https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.412-9-199812-I!!PDF-E.pdf) (FM koruma oranları), [Skyworks AN332](https://www.skyworksinc.com/-/media/skyworks/sL/documents/public/application-notes/aN332.pdf) (istasyon arama)
- [FCME gürültü tabanı kestirimi](https://doaj.org/article/3fa766d616c04bc08b43821ff3adee6b)
- [Driedger ve Müller, zaman esnetme derlemesi](https://mdpi.com/2076-3417/6/2/57), [Quené, konuşma temposunda fark eşiği](https://cspeech.ucd.ie/rppw/rppw10/quene/abstract.html)
- [libpthread QoS](https://opensource.apple.com/source/libpthread/libpthread-218.1.3/pthread/qos.h.auto.html)
