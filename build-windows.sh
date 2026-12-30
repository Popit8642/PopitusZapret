#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")" && pwd)"
APP_DIR="$ROOT_DIR/popitus-app"

if ! command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
    echo "Не найден x86_64-w64-mingw32-gcc. Установите mingw-w64:"
    echo "  sudo apt update && sudo apt install -y mingw-w64"
    exit 1
fi

cd "$APP_DIR"
rustup target add x86_64-pc-windows-gnu >/dev/null 2>&1 || true
cargo build --release --bin PopitusZapret --target x86_64-pc-windows-gnu

cp target/x86_64-pc-windows-gnu/release/PopitusZapret.exe "$ROOT_DIR/PopitusZapret.exe"
ls -lh "$ROOT_DIR/PopitusZapret.exe"
echo "Готово! Файл собран: $ROOT_DIR/PopitusZapret.exe"
