#!/usr/bin/env bash
# Собирает пакет .deb для Linux.
set -euo pipefail
project=$(dirname "$(dirname "$(readlink -f "$0")")")
export PATH="$HOME/.cargo/bin:$PATH"
# без этого в программе остаются пути того, кто её собирал
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=~"$'\x1f'"--remap-path-prefix=$project=vsunu"
for file in audiocpp_server libggml-vulkan.so; do
  [ -f "$project/engine/linux/$file" ] || { echo "Нет engine/linux/$file, смотри README" >&2; exit 1; }
done
cd "$project/src-tauri"
cargo tauri build --target x86_64-unknown-linux-gnu --bundles deb "$@"
mkdir -p "$project/dist"
cp "$(ls -t target/x86_64-unknown-linux-gnu/release/bundle/deb/*.deb | head -1)" "$project/dist/"
