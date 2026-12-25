#!/bin/bash
# Gerçek B210 ile yük altında önce/sonra ses kesintisi. Toplam yaklaşık 1 dakika.
#
# B210'u kullanan radyo önce DURDURULMUŞ olmalı. Bu betik onu durdurmaz, yalnız denetler.
# Ağır yükü kendisi başlatır ve kapatır (iki kez 15 sn). Ses Mac hoparlöründen duyulur.
#
#   ONCE=<klasör> tools/olcum/ses_yuk_cihaz.sh                       FM 92,0
#   ONCE=<klasör> ISTASYON=220352:3575 tools/olcum/ses_yuk_cihaz.sh  DAB+ (kHz:servis)
#   SES=0 ...                                         sessiz ölç
#
# ONCE: düzeltmeden önceki, yalnız ölçüm sayaçları eklenmiş sürümün klasörü.
set -euo pipefail
kok=$(cd "$(dirname "$0")/../.." && pwd)
once=${ONCE:?karşılaştırılacak eski sürümün klasörünü verin}
export MEMRE_SOURCE=${MEMRE_SOURCE:-uhd}
cikti=${CIKTI:-$kok/tools/olcum/sonuc-ses-$(date +%H%M%S)}

if [ "$MEMRE_SOURCE" = uhd ] && pgrep -fl 'release/memre-radio'; then
  echo "Yukarıdaki radyo B210'u kullanıyor olabilir. Önce onu durdurun." >&2
  exit 1
fi
mkdir -p "$cikti"
olc() { # <ad> <radyo> <welle-cli>
  [ -x "$2" ] && [ -x "$3" ] || { echo "Derlenmiş dosya yok: $2 / $3" >&2; exit 1; }
  python3 "$kok/tools/olcum/ses_yuk_olc.py" "$1" "$2" "$3" --istasyon "${ISTASYON:-92000}" \
    --ses "${SES:-0.5}" --sakin 4 --yuk 15 --surec 40 --json "$cikti/$1.json"
}
olc once "$once/memre-radio" "$once/welle-cli"
olc sonra "$kok/backend/target/release/memre-radio" "$kok/tools/bin/welle-cli"
python3 - "$cikti" <<'PY'
import json, sys
print("\nYük altında (15 sn)      önce    sonra")
a, b = (json.load(open(f"{sys.argv[1]}/{n}.json"))["yuk"] for n in ("once", "sonra"))
lost = lambda r: 20 * (r["fm"] + r["dab"]) + r["macsessiz"]
print(f"{'kayıp ses (ms)':22}{lost(a):8.0f}{lost(b):9.0f}")
for name, key in (("FM boş çerçeve", "fm"), ("DAB+ boş çerçeve", "dab"), ("Mac tampon boşalması", "mac"),
                  ("UHD taşması", "tasma"), ("tik en geç (ms)", "tik_en_gec"), ("RF en uzun ara (ms)", "rf_en_uzun")):
    print(f"{name:22}{a[key]:8.1f}{b[key]:9.1f}")
PY
echo "Ayrıntı: $cikti"
