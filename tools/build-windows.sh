#!/usr/bin/env bash
# Собирает установщик для Windows на Linux.
# Нужны: x86_64-w64-mingw32-gcc, makensis и цель Rust x86_64-pc-windows-gnu.
# Если они лежат в отдельной папке, она указывается в VSUNU_TOOLS (по умолчанию ~/.cache/vsunu-build/bin).
set -euo pipefail
project=$(dirname "$(dirname "$(readlink -f "$0")")")
export PATH="$HOME/.cargo/bin:${VSUNU_TOOLS:-$HOME/.cache/vsunu-build/bin}:$PATH"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
# без этого в программе остаются пути того, кто её собирал
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=~"$'\x1f'"--remap-path-prefix=$project=vsunu"
for file in audiocpp_server.exe ggml-vulkan.dll ffmpeg.exe; do
  [ -f "$project/engine/windows/$file" ] || { echo "Нет engine/windows/$file, смотри README" >&2; exit 1; }
done
cd "$project/src-tauri"
cargo tauri build --target x86_64-pc-windows-gnu --bundles nsis "$@"
mkdir -p "$project/dist"
cp "$(ls -t target/x86_64-pc-windows-gnu/release/bundle/nsis/*-setup.exe | head -1)" "$project/dist/"
