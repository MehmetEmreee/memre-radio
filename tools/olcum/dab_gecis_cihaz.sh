#!/bin/bash
# Gerçek B210 ile yeni sürümün FM <-> DAB+ geçişlerini ölçer. En çok ~75 saniye.
# Sonunda GEÇTİ ya da KALDI yazar (çıkış kodu 0 / 1).
#
# B210'u kullanan radyo önce DURDURULMUŞ olmalı. Bu betik onu durdurmaz, yalnız denetler.
# Veri klasörünün geçici kopyasıyla ayrı bir kapıda çalışır; hoparlöre ses vermez.
#
#   [VERI=<veri klasörü>] tools/olcum/dab_gecis_cihaz.sh
#
# KALDI ise 220,352 MHz'in iki antenden 2'şer saniyelik IQ kaydını da alır.
set -euo pipefail
kok=$(cd "$(dirname "$0")/../.." && pwd)
veri=${VERI:-$kok/backend/data}
export MEMRE_SOURCE=${MEMRE_SOURCE:-uhd}
kapi=${KAPI:-8846} fm=${FM:-92000}
bir=${ISTASYON:-fm-101000} iki=${ISTASYON2:-fm-92800} komsu=${KOMSU:-fm-98400}
cikti=${CIKTI:-$HOME/memre-olcum/dab-gecis/cihaz-$(date +%H%M%S)}
radyo=$kok/backend/target/release/memre-radio

if [ "$MEMRE_SOURCE" = uhd ] && pgrep -fl 'memre-radio$'; then
  echo "Yukarıdaki radyo B210'u kullanıyor olabilir. Önce onu durdurun." >&2
  exit 1
fi
if lsof -tiTCP:"$kapi" -sTCP:LISTEN >/dev/null; then
  echo "$kapi kapısı dolu. KAPI=<boş kapı> verin." >&2
  exit 1
fi
[ -f "$veri/radio.sqlite3" ] || { echo "İstasyon kaydı yok: $veri" >&2; exit 1; }
[ -x "$radyo" ] || { echo "Derlenmiş radyo yok: $radyo" >&2; exit 1; }
mkdir -p "$cikti"
gecici=$(mktemp -d)
surec=
temizle() {
  [ -z "$surec" ] || { kill "$surec" 2>/dev/null || true; wait "$surec" 2>/dev/null || true; }
  surec=
}
trap 'temizle; rm -rf "$gecici"' EXIT

sqlite3 "file:$veri/radio.sqlite3?mode=ro" ".backup '$gecici/radio.sqlite3'"
MEMRE_HOST=127.0.0.1 MEMRE_PORT=$kapi MEMRE_DATA_DIR=$gecici MEMRE_DEFAULT_AUDIO_OUTPUT=browser \
  MEMRE_LOCALHOST_BYPASS=true MEMRE_WELLE_CLI=$kok/tools/bin/welle-cli "$radyo" >"$cikti/radyo.log" 2>&1 &
surec=$!
for _ in $(seq 100); do
  curl -sf "localhost:$kapi/api/v1/health" >/dev/null && break
  sleep 0.2
done
# Açılışta DAB+ ensemble'ları denenir. Erken gelen istek bunu keser, bu yüzden ses başlayana kadar beklenir.
for _ in $(seq 60); do
  curl -sf "localhost:$kapi/api/v1/state" | grep -q '"playing":true' && break
  sleep 0.2
done
curl -sf -m 30 -X PUT -H 'Content-Type: application/json' -d '{"dab_fm_auto":true}' \
  "localhost:$kapi/api/v1/settings" >/dev/null || {
  echo "Radyo hazır olmadı:" >&2
  tail -n 15 "$cikti/radyo.log" >&2
  exit 1
}

kaldi=0
python3 "$kok/tools/olcum/gecis_sesi.py" dizi "http://localhost:$kapi" "$cikti/gecisler.wav" \
  --tolerans "${TOLERANS:-40}" \
  --adim "FM başlangıç|$fm|3|1300" \
  --adim "ilk kez DAB+|$bir|7|1300" \
  --adim "FM'e dönüş|$fm|4|1300" \
  --adim "ikinci kez DAB+|$bir|7|1300" \
  --adim "ikinci ensemble|$iki|7|1300" \
  --adim "aynı ensemble|$komsu|5|300" \
  --adim "FM'e dönüş 2|$fm|3|1300" \
  --adim "ikinci ensemble tekrar|$iki|6|1300" | tee "$cikti/sonuc.txt" || kaldi=1
temizle
sed $'s/\x1b\\[[0-9;]*m//g' "$cikti/radyo.log" | grep -E 'İstasyon geçişi|DAB\+ (başlamadı|ensemble|yoklaması)' >"$cikti/asamalar.txt" || true
grep 'DAB+ ensemble' "$cikti/asamalar.txt" | cut -c1-200 || true

kaydedici=$(ls /opt/homebrew/Cellar/uhd/*/lib/uhd/examples/rx_samples_to_file 2>/dev/null | tail -1 || true)
if [ $kaldi = 1 ] && [ "$MEMRE_SOURCE" = uhd ] && [ -n "$kaydedici" ]; then
  echo "Çözümleme için IQ kaydı alınıyor…"
  for giris in "A:A RX2" "A:B TX/RX"; do
    read -r alt anten <<<"$giris"
    "$kaydedici" --args master_clock_rate=32.768e6 --freq 220.352e6 --rate 2.048e6 --gain 34 --subdev "$alt" \
      --ant "$anten" --type float --duration 2 --file "$cikti/220352-${anten//\//}.cf32" >>"$cikti/iq.log" 2>&1 ||
      echo "IQ kaydı alınamadı ($anten), ayrıntı: $cikti/iq.log"
  done
fi
echo "Kayıtlar: $cikti"
exit $kaldi
