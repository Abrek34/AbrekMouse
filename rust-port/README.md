# RawAccel Rust Mouse (Port)

`/home/a/Masaüstü/AbrekMouse-main` (RawAccel Linux, C++) projesinin Rust portu.

## Kapsam (mevcut)
- `crates/core`: math, config JSON/sanitize, accel modları (classic/power/natural/jump/synchronous/lookup/noaccel), EMA/smoothing, modifier pipeline, presets, Logitech discovery + HID++ temel tip/yardımcıları.
- `crates/cli`: profil/listeleme/seçme/preset/parametre ayarı, config gösterme, daemon IPC komutları.
- `crates/daemon`: Linux evdev/uinput daemon, subpixel remainder, raw_passthrough, config mtime reload, basit hotplug rescan, Unix socket IPC, HID++ temel transport/sorgu (DPI/report-rate okuma/yazma fonksiyonları).
- `crates/gui`: GTK4 GUI iskeleti (sistem gtk4 dev paketleri gerekir).
- `scripts/`: build/install/service/udev/desktop dosyaları.

## Derleme/Test
```bash
source "$HOME/.cargo/env"
cd /home/a/Masaüstü/rust-mouse
cargo check
cargo test -p rawaccel-core
bash scripts/build.sh
```

## CLI örnekleri
```bash
cargo run -p rawaccel-cli -- path
cargo run -p rawaccel-cli -- list
cargo run -p rawaccel-cli -- show
cargo run -p rawaccel-cli -- daemon-ping
cargo run -p rawaccel-cli -- daemon-hidpp-status
```

## Not
Bu port temel işlevleri ve derlenir altyapıyı kapsar. Orijinaldeki tüm GUI/HID++ özelliklerinin birebir tam paritesi ve donanım doğrulaması için ek iterasyon gerekir.
