#!/usr/bin/env bash
# RawAccel Rust port installer: builds, installs binaries + hardened service,
# udev rules, libinput quirk, and adds the invoking user to the 'input' group.
# Never overwrites an existing /etc/rawaccel/settings.json.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

source "$HOME/.cargo/env" 2>/dev/null || true
if ! command -v cargo >/dev/null 2>&1; then
    echo "ERROR: cargo not found (install Rust or add ~/.cargo/bin to PATH)." >&2
    exit 1
fi

echo "==> Building release binaries"
cargo build --release -p rawaccel-core -p rawaccel-cli -p rawaccel-daemon
cargo build --release --manifest-path crates/gui/Cargo.toml

SUDO=""
if [[ ${EUID:-$(id -u)} -ne 0 ]]; then
    if command -v sudo >/dev/null 2>&1; then
        SUDO="sudo"
    else
        echo "ERROR: root privileges required (sudo not found)." >&2
        exit 1
    fi
fi

echo "==> Installing binaries"
$SUDO install -Dm755 target/release/rawaccel-daemon /usr/bin/rawaccel-daemon-rust
$SUDO install -Dm755 target/release/rawaccel-cli /usr/bin/rawaccel-cli-rust
$SUDO install -Dm755 crates/gui/target/release/rawaccel-gui /usr/bin/rawaccel-gui-rust
if [[ -x crates/gui/target/release/installer ]]; then
    $SUDO install -Dm755 crates/gui/target/release/installer /usr/bin/rawaccel-installer-rust
fi

echo "==> Config (preserving any existing settings.json)"
$SUDO mkdir -p /etc/rawaccel
if [[ ! -f /etc/rawaccel/settings.json ]]; then
    $SUDO install -Dm644 config/default.json /etc/rawaccel/settings.json
fi
# Keep group read access for the 'input' group and the GUI's file-stamp check.
$SUDO chown root:root /etc/rawaccel /etc/rawaccel/settings.json 2>/dev/null || true
$SUDO chmod 0755 /etc/rawaccel 2>/dev/null || true
$SUDO chmod 0644 /etc/rawaccel/settings.json 2>/dev/null || true

echo "==> System files"
$SUDO install -Dm644 scripts/rawaccel-rust.service /usr/lib/systemd/system/rawaccel-rust.service
$SUDO install -Dm644 scripts/99-rawaccel-rust.rules /usr/lib/udev/rules.d/99-rawaccel-rust.rules
$SUDO install -Dm644 scripts/50-rawaccel-rust.quirks /usr/share/libinput/50-rawaccel-rust.quirks
$SUDO install -Dm644 scripts/rawaccel-rust.desktop /usr/share/applications/rawaccel-rust.desktop

# Ensure the uinput module loads at boot (primary path; the unit also has a
# failure-tolerant ExecStartPre fallback).
if $SUDO sh -c 'mkdir -p /etc/modules-load.d && echo uinput > /etc/modules-load.d/rawaccel-rust.conf'; then
    : # ok
else
    echo "WARN: could not write /etc/modules-load.d/rawaccel-rust.conf (optional)" >&2
fi
$SUDO modprobe uinput 2>/dev/null || echo "WARN: modprobe uinput failed (module may be builtin or reboot needed)" >&2

$SUDO udevadm control --reload-rules 2>/dev/null || true
$SUDO udevadm trigger --subsystem-match=input 2>/dev/null || true
$SUDO udevadm trigger --subsystem-match=hidraw 2>/dev/null || true
$SUDO udevadm trigger --subsystem-match=misc --sysname-match=uinput 2>/dev/null || true

# GUI/CLI reach the daemon IPC socket through the 'input' group (the socket
# is root:input 0660 and SO_PEERCRED checks group membership).
TARGET_USER="${SUDO_USER:-}"
if [[ -z "$TARGET_USER" && ${EUID:-$(id -u)} -ne 0 ]]; then
    TARGET_USER="$(id -un)"
fi
if [[ -n "$TARGET_USER" && "$TARGET_USER" != "root" ]] && id "$TARGET_USER" >/dev/null 2>&1; then
    if ! id -nG "$TARGET_USER" | tr ' ' '\n' | grep -qx input; then
        $SUDO usermod -aG input "$TARGET_USER" && \
            echo "Added '$TARGET_USER' to the 'input' group."
    fi
    if [[ -n "${SUDO_USER:-}" ]] && ! id -nG | tr ' ' '\n' | grep -qx input; then
        echo "NOTE: log out and back in so the new 'input' group membership applies to GUI/CLI."
    fi
fi

$SUDO systemctl daemon-reload 2>/dev/null || true
if $SUDO systemctl enable --now rawaccel-rust.service >/dev/null 2>&1; then
    # enable --now starts a stopped service; try-restart also refreshes an
    # already-running daemon with the newly installed binary.
    $SUDO systemctl try-restart rawaccel-rust.service >/dev/null 2>&1 || true
    echo "Service enabled and started."
else
    echo "Start the service with: sudo systemctl enable --now rawaccel-rust.service"
fi

echo "Installed. Config: /etc/rawaccel/settings.json (untouched if it already existed)."
