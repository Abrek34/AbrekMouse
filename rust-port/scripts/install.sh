#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source "$HOME/.cargo/env" 2>/dev/null || true
cargo build --release -p rawaccel-core -p rawaccel-cli -p rawaccel-daemon
cargo build --release --manifest-path crates/gui/Cargo.toml
sudo install -Dm755 target/release/rawaccel-daemon /usr/bin/rawaccel-daemon
sudo install -Dm755 target/release/rawaccel-cli /usr/bin/rawaccel-cli
sudo install -Dm755 crates/gui/target/release/rawaccel-gui /usr/bin/rawaccel-gui
sudo install -Dm755 crates/gui/target/release/installer /usr/bin/rawaccel-installer
sudo mkdir -p /etc/rawaccel
[ -f /etc/rawaccel/settings.json ] || sudo install -Dm644 config/default.json /etc/rawaccel/settings.json
sudo install -Dm644 scripts/rawaccel-rust.service /usr/lib/systemd/system/rawaccel-rust.service
sudo install -Dm644 scripts/99-rawaccel.rules /usr/lib/udev/rules.d/99-rawaccel.rules
sudo install -Dm644 scripts/rawaccel.desktop /usr/share/applications/rawaccel-rust.desktop
sudo udevadm control --reload-rules || true
sudo udevadm trigger --subsystem-match=hidraw || true
sudo systemctl daemon-reload || true
sudo systemctl try-restart rawaccel-rust.service || true
echo "Installed. Enable/restart with: sudo systemctl enable --now rawaccel-rust.service && sudo systemctl restart rawaccel-rust.service"
