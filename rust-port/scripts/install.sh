#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source "$HOME/.cargo/env" 2>/dev/null || true
cargo build --release -p rawaccel-core -p rawaccel-cli -p rawaccel-daemon
sudo install -Dm755 target/release/rawaccel-daemon /usr/bin/rawaccel-daemon
sudo install -Dm755 target/release/rawaccel-cli /usr/bin/rawaccel-cli
sudo mkdir -p /etc/rawaccel
[ -f /etc/rawaccel/settings.json ] || sudo install -Dm644 config/default.json /etc/rawaccel/settings.json
sudo install -Dm644 scripts/rawaccel-rust.service /usr/lib/systemd/system/rawaccel-rust.service
sudo install -Dm644 scripts/99-rawaccel.rules /usr/lib/udev/rules.d/99-rawaccel.rules
sudo install -Dm644 scripts/rawaccel.desktop /usr/share/applications/rawaccel-rust.desktop
sudo udevadm control --reload-rules || true
sudo systemctl daemon-reload || true
echo "Installed. Enable with: sudo systemctl enable --now rawaccel-rust.service"
