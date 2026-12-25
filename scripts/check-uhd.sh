#!/usr/bin/env bash
set -eu
export UHD_IMAGES_DIR="${UHD_IMAGES_DIR:-/opt/homebrew/share/uhd/images}"
image="$UHD_IMAGES_DIR/usrp_b210_fpga.bin"
bad=0
if [[ -f "$image" ]] && [[ "$(wc -c < "$image" | tr -d '[:space:]')" == 3825788 ]] &&
   [[ "$(shasum -a 256 < "$image" | awk '{print $1}')" == 8e2acce1f987d8452d845705c9c27879171724a99b87c640d0e1473e256fe69a ]]; then
    echo "B210 FPGA boyutu ve SHA-256 özeti doğru."
else
    bad=1
    echo "FPGA eksik veya doğrulanamadı: $image" >&2
    cat >&2 <<'REPAIR'
Kartınızla gelen FPGA dosyasını (<fpga-dosyası>) UHD görüntü klasörüne koyun:
UHD_IMG_DIR="$(brew --prefix uhd)/share/uhd/images"
cp -n "$UHD_IMG_DIR/usrp_b210_fpga.bin" "$UHD_IMG_DIR/usrp_b210_fpga.bin.ettus.bak"
cp "<fpga-dosyası>" "$UHD_IMG_DIR/usrp_b210_fpga.bin"
REPAIR
fi
matches=$(pgrep -fl "Gqrx|SDRangel" || true)
active=$(while read -r pid _; do
    [[ "$pid" =~ ^[0-9]+$ ]] || continue
    name=$(ps -p "$pid" -o comm= || true)
    if [[ "${name##*/}" =~ ^(Gqrx|gqrx|SDRangel|sdrangel)$ ]]; then
        printf '%s %s\n' "$pid" "$name"
    fi
done <<< "$matches")
if [[ -n "$active" ]]; then
    printf '%s\n' "$active"
    echo "Uyarı: Gqrx veya SDRangel B210'u kullanıyor olabilir."
fi
if result=$(uhd_find_devices --args="type=b200" 2>&1) && [[ "$result" == *"Device Address:"* ]]; then
    echo "UHD bir B200/B210 cihazı buldu."
else
    echo "UHD kullanılabilir bir B200/B210 cihazı bulamadı."
fi
printf '%s\n' "$result"
exit "$bad"
