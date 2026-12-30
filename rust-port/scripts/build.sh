#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source "$HOME/.cargo/env" 2>/dev/null || true
cargo build --release -p rawaccel-core -p rawaccel-cli -p rawaccel-daemon
echo "Built binaries in target/release/"
