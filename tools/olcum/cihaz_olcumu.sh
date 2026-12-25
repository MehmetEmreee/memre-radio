#!/bin/bash
# Gerçek B210 ile önce/sonra istasyon geçişi ölçümü. Toplam yaklaşık 1 dakika.
#
# B210'u kullanan radyo önce DURDURULMUŞ olmalı. Bu betik onu durdurmaz, yalnız denetler.
# Veri klasörünün geçici kopyasıyla ayrı bir kapıda çalışır; gerçek kayıtlara yazmaz.
#
#   ONCE=<eski depo klasörü> VERI=<veri klasörü> tools/olcum/cihaz_olcumu.sh
#
# FM, DAB, DAB2: ölçülecek istasyonlar. İlk FM yalnız başlangıçtır; sonrakiler kayıtlı kazancı
# yoksa "ilk ziyaret" sayılır.
set -euo pipefail
kok=$(cd "$(dirname "$0")/../.." && pwd)
once=${ONCE:?karşılaştırılacak eski sürümün depo klasörünü verin}
veri=${VERI:-$kok/backend/data}
export MEMRE_SOURCE=${MEMRE_SOURCE:-uhd}
fm=${FM:-92800,92000,99600,107000} dab=${DAB:-220352:3575,3209,3213} dab2=${DAB2:-227360:3219}
kapi=${KAPI:-8799}
cikti=${CIKTI:-$kok/tools/olcum/sonuc-$(date +%H%M%S)}

if [ "$MEMRE_SOURCE" = uhd ] && pgrep -fl 'release/memre-radio'; then
  echo "Yukarıdaki radyo B210'u kullanıyor olabilir. Önce onu durdurun." >&2
  exit 1
fi
for depo in "$once" "$kok"; do
  [ -x "$depo/backend/target/release/memre-radio" ] || { echo "Derlenmiş radyo yok: $depo" >&2; exit 1; }
done
mkdir -p "$cikti"
gecici=$(mktemp -d)
surec=
temizle() {
  [ -z "$surec" ] || { kill "$surec" 2>/dev/null || true; wait "$surec" 2>/dev/null || true; }
  surec=
}
trap 'temizle; rm -rf "$gecici"' EXIT

olc() { # <ad> <depo>
  mkdir -p "$gecici/$1"
  if [ -f "$veri/radio.sqlite3" ]; then
    sqlite3 "file:$veri/radio.sqlite3?mode=ro" ".backup '$gecici/$1/radio.sqlite3'"
  fi
  MEMRE_HOST=127.0.0.1 MEMRE_PORT=$kapi MEMRE_DATA_DIR=$gecici/$1 MEMRE_DEFAULT_AUDIO_OUTPUT=browser \
    MEMRE_LOCALHOST_BYPASS=true MEMRE_WELLE_CLI=$2/tools/bin/welle-cli \
    "$2/backend/target/release/memre-radio" >"$cikti/$1.log" 2>&1 &
  surec=$!
  for _ in $(seq 100); do
    curl -sf "localhost:$kapi/api/v1/health" >/dev/null && break
    sleep 0.2
  done
  # Kendiliğinden kaynak değiştirme ölçümü bozar. İstek, açılış ayarı bitince yanıtlanır.
  curl -sf -m 40 -X PUT -H 'Content-Type: application/json' -d '{"dab_fm_auto":false}' \
    "localhost:$kapi/api/v1/settings" >/dev/null || {
    echo "Radyo hazır olmadı. Son günlük satırları ($cikti/$1.log):" >&2
    tail -n 15 "$cikti/$1.log" >&2
    exit 1
  }
  echo "== $1"
  python3 "$kok/tools/olcum/gecis_olc.py" olc "http://localhost:$kapi" "$cikti/$1.json" \
    --fm "$fm" --dab "$dab" ${dab2:+--dab2 "$dab2"}
  temizle
}

olc once "$once"
olc sonra "$kok"
python3 "$kok/tools/olcum/gecis_olc.py" karsilastir "$cikti/once.json" "$cikti/sonra.json" | tee "$cikti/tablo.md"
grep -h 'İstasyon geçişi' "$cikti/sonra.log" | sed $'s/\x1b\\[[0-9;]*m//g' >"$cikti/asamalar.txt" || true
echo "Aşama süreleri: $cikti/asamalar.txt"
