#!/bin/bash
# Gerçek B210 ile uçtan uca canlı denetim: açılış, tarama, eşleşen istasyon, RDS. Ses yalnız tarayıcı yoluna gider.
# Kartı ve 8765 kapısını kullanan radyo önce durdurulmuş olmalı. Sonuçlar MEMRE_VERIFY_OUT klasörüne yazılır.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
out="${MEMRE_VERIFY_OUT:-$(mktemp -d)}"
echo "Sonuçlar: $out"
mkdir -p "$out"
export MEMRE_SOURCE=uhd MEMRE_HOST=127.0.0.1 MEMRE_PORT=8765
export MEMRE_DEFAULT_AUDIO_OUTPUT=browser MEMRE_DATA_DIR="$out/data"
export RUST_LOG="${RUST_LOG:-info}" NO_COLOR=1
base=http://127.0.0.1:8765/api/v1
"$root/backend/target/release/memre-radio" > "$out/server.log" 2>&1 &
pid=$!
trap 'kill -TERM "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT
for ((n = 0; n < 60; n++)); do
    kill -0 "$pid"
    if curl -fsS --max-time 1 "$base/health" > "$out/health.json" 2>/dev/null; then break; fi
    sleep 0.25
done
for ((n = 0; n < 18; n++)); do
    curl -fsS --max-time 2 "$base/state" > "$out/startup.json"
    if jq -e '.tuned.playing' "$out/startup.json" >/dev/null; then break; fi
    sleep 1
done
jq -e '.hardware.state == "connected" and .audio.output == "browser"' "$out/startup.json" >/dev/null
if jq -e '.tuned.active_source == "dab"' "$out/startup.json" >/dev/null; then
    curl -fsS --max-time 3 "$base/audio/stream.wav" > "$out/startup-dab.wav" 2>"$out/startup-wav.log" || test "$?" -eq 28
fi
if [[ -n "${MEMRE_VERIFY_GAIN:-}" ]]; then
    curl -fsS -X PUT -H 'Content-Type: application/json' \
        -d "$(jq -nc --argjson gain "$MEMRE_VERIFY_GAIN" '{rf_gain_db:$gain,rf_agc:false}')" \
        "$base/settings" > "$out/settings.json"
fi
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"band":"all"}' "$base/scan/start" > "$out/scan-start.json"
for ((n = 0; n < 240; n++)); do
    sleep 1
    curl -fsS --max-time 2 "$base/state" > "$out/scan-state.json"
    if jq -e '.scan.status != "running"' "$out/scan-state.json" >/dev/null; then break; fi
done
jq -e '.scan.status == "complete"' "$out/scan-state.json" >/dev/null
curl -fsS "$base/stations/unified" > "$out/unified.json"
linked="$(jq -r '.stations | map(select(.dab[0].freq_khz == 220352 and (.fm | length > 0))) | first | .id // empty' "$out/unified.json")"
if [[ -n "$linked" ]]; then
    if curl -fsS --max-time 12 -X POST -H 'Content-Type: application/json'         -d "$(jq -nc --arg id "$linked" '{unified_station_id:$id}')" "$base/tune" > "$out/linked-tune.json"; then
        curl -fsS --max-time 3 "$base/audio/stream.wav" > "$out/linked.wav" 2>"$out/linked-wav.log" || test "$?" -eq 28
        curl -fsS "$base/state" > "$out/linked-state.json"
        if [[ "${MEMRE_VERIFY_FOLLOW:-0}" == "1" ]] && jq -e '.tuned.active_source == "dab"' "$out/linked-state.json" >/dev/null; then
            node "$root/scripts/verify-follow.mjs" "$out"
        fi
    fi
fi
MEMRE_MEASURE_MS=6500 node "$root/scripts/measure-fm.mjs" "$out" 92000 92600 102400 102800 103600 | tee "$out/rds.log"
