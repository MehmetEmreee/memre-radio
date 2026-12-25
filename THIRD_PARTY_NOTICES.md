# Üçüncü Taraf Bileşenler

## welle.io / welle-cli — GPL-2.0-or-later
`scripts/install-dab-deps.sh`, [welle.io](https://github.com/AlbrechtL/welle.io) 2.7 kaynağını indirir, bu depodaki değişiklikleri uygular ve `tools/bin/welle-cli` dosyasını derler. Derlenmiş dosya bu depoda dağıtılmaz. Program ayrı bir süreç olarak çalışır; memre-radio koduna bağlanmaz (link edilmez). Değişiklikler: `tools/welle-stdio.patch`, `tools/welle-dab-reception.patch`, `tools/welle-mot-fast.patch`, `tools/welle-fast-tune.patch`, `tools/memre-dab.h`. Lisans: GNU GPL v2 veya sonrası.

## UHD (Ettus Research) — GPL-3.0-or-later
Çalışma zamanında sistemdeki libuhd dinamik olarak kullanılır; bu depoda dağıtılmaz.

## Manrope yazı tipi — SIL Open Font License 1.1
npm paketi üzerinden derleme sırasında eklenir.

## Rust ve npm bağımlılıkları
Her biri kendi lisansıyla (`backend/Cargo.lock`, `frontend/package-lock.json`, `e2e/package-lock.json`).
