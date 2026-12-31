#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$DIR"

source "$HOME/.cargo/env" 2>/dev/null || true

if ! command -v cargo >/dev/null 2>&1; then
  if [ -x "$DIR/crates/gui/target/release/installer" ]; then
    exec "$DIR/crates/gui/target/release/installer" "$@"
  fi
  echo "cargo/rust bulunamadı. Önce rust kurulmalı."
  echo "Arch/CachyOS: sudo pacman -S --needed rust gtk4 base-devel pkgconf libevdev"
  exit 1
fi

# Build the installer from the current source tree (incremental, fast) so an
# older system-wide /usr/bin/rawaccel-installer-rust never shadows local fixes.
cargo build --release --manifest-path crates/gui/Cargo.toml --bin installer
exec "$DIR/crates/gui/target/release/installer" "$@"
