#!/bin/bash
set -euo pipefail
export HOMEBREW_NO_AUTO_UPDATE=1
root="$(cd "$(dirname "$0")/.." && pwd)"
source_dir="$root/tools/welle.io"
for dependency in cmake pkg-config faad2 fftw lame mpg123; do
    if ! brew list --versions "$dependency" >/dev/null; then
        brew install "$dependency"
    fi
done

if [[ ! -d "$source_dir/.git" ]]; then
    git clone --depth 1 --branch v2.7 https://github.com/AlbrechtL/welle.io.git "$source_dir"
fi
cp "$root/tools/memre-dab.h" "$source_dir/src/welle-cli/memre-dab.h"
if ! grep -q '^#include "memre-dab.h"$' "$source_dir/src/welle-cli/welle-cli.cpp"; then
    git -C "$source_dir" apply "$root/tools/welle-stdio.patch"
fi
reception_patch="$root/tools/welle-dab-reception.patch"
if ! git -C "$source_dir" apply --reverse --check "$reception_patch"; then
    git -C "$source_dir" apply "$reception_patch"
fi
mot_patch="$root/tools/welle-mot-fast.patch"
if [[ -f "$mot_patch" ]] && ! git -C "$source_dir" apply --reverse --check "$mot_patch"; then
    git -C "$source_dir" apply "$mot_patch"
fi
fast_patch="$root/tools/welle-fast-tune.patch"
if ! git -C "$source_dir" apply --reverse --check "$fast_patch"; then
    git -C "$source_dir" apply "$fast_patch"
fi
cmake -S "$source_dir" -B "$root/tools/welle-build"     -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DBUILD_WELLE_IO=OFF     -DBUILD_WELLE_CLI=ON -DWITH_APP_BUNDLE=OFF -DCMAKE_BUILD_TYPE=Release
cmake --build "$root/tools/welle-build" --target welle-cli -j "$(sysctl -n hw.ncpu)"
install -d "$root/tools/bin"
install -m 755 "$root/tools/welle-build/welle-cli" "$root/tools/bin/welle-cli"
"$root/tools/bin/welle-cli" --memre-probe
