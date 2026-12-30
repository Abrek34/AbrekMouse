#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$DIR"
if command -v rawaccel-installer >/dev/null 2>&1; then
  exec rawaccel-installer "$@"
fi
# Try to run built binary
if [ -x "$DIR/crates/gui/target/release/installer" ]; then
  exec "$DIR/crates/gui/target/release/installer" "$@"
fi
# Build installer (needs rust + gtk4 dev)
source "$HOME/.cargo/env" 2>/dev/null || true
if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo/rust bulunamadı. Önce rust kurulmalı."
  echo "Arch/CachyOS: sudo pacman -S --needed rust gtk4 base-devel pkgconf libevdev"
  exit 1
fi
cargo build --release --manifest-path crates/gui/Cargo.toml --bin installer
exec "$DIR/crates/gui/target/release/installer" "$@"
