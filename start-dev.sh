#!/usr/bin/env bash
# Запуск VSunu из исходников с инструментами разработчика.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/src-tauri"
export PATH="$HOME/.cargo/bin:$PATH"
exec cargo run
