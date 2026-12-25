#!/bin/bash
# Gerçek B210 ile FM taraması: önceki ve yeni sürümle üçer tarama, sonra 87,5-108 MHz arasını
# dar bantta tek tek açan bağımsız ölçüm. Yaklaşık 1 dakika.
#
# B210'u kullanan radyo önce DURDURULMUŞ olmalı. Bu betik onu durdurmaz, yalnız denetler.
# Geçici veri klasörü ve ayrı kapı kullanır; gerçek kayıtlara yazmaz.
#
#   ONCE=<eski depo klasörü> tools/olcum/fm_tarama_olc.sh
#
# IQ_SN=3   3 sn'lik ham geniş bant kaydı da alır (saniyesi 102 MB, en çok 5 sn; repo dışına).
#           Sonra cihazsız denemek için: memre-radio --fm-tara-dosya <genis.cs16>
# MEMRE_SOURCE=mock  cihazsız deneme.
set -euo pipefail
kok=$(cd "$(dirname "$0")/../.." && pwd)
once=${ONCE:?karşılaştırılacak eski sürümün depo klasörünü verin}
export MEMRE_SOURCE=${MEMRE_SOURCE:-uhd}
kapi=${KAPI:-8799}
cikti=${CIKTI:-$HOME/memre-olcum/fm-$(date +%Y%m%d-%H%M%S)}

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

tara() { # <ad> <depo>
  echo "== $1: 3 tarama"
  RUST_LOG=info,memre_radio::dsp=debug MEMRE_HOST=127.0.0.1 MEMRE_PORT=$kapi MEMRE_DATA_DIR=$gecici/$1 \
    MEMRE_DEFAULT_AUDIO_OUTPUT=browser MEMRE_LOCALHOST_BYPASS=true MEMRE_WELLE_CLI=$2/tools/bin/welle-cli \
    "$2/backend/target/release/memre-radio" >"$cikti/$1.log" 2>&1 &
  surec=$!
  python3 "$kok/tools/olcum/fm_tarama_olc.py" tara "http://localhost:$kapi" "$cikti/$1.json" || {
    tail -n 15 "$cikti/$1.log" >&2
    exit 1
  }
  temizle
}

tara once "$once"
tara sonra "$kok"
echo "== bağımsız dar bant ölçümü (206 frekans)"
"$kok/backend/target/release/memre-radio" --fm-olc "$cikti" "${IQ_SN:-0}" >"$cikti/olcum.log" 2>&1 || {
  tail -n 15 "$cikti/olcum.log" >&2
  exit 1
}
python3 "$kok/tools/olcum/fm_tarama_olc.py" tablo "$cikti" | tee "$cikti/tablo.md"
echo "Çıktılar: $cikti"
