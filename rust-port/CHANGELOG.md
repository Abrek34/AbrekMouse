# Rust Port Changelog

## [1.2.12-rust] — 2026-12-31

### Eklendi
- **Çoklu cihaz daemon'ı:** cihaz başına `DeviceState`, ayrı `Modifier`
  (DPI faktörü + subpixel remainder + smoother), telemetri, gecikme
  histogramı ve ayrı uinput sanal cihazı (`<kaynak ad> (RawAccel)`).
  Cihaz kimliği `usb:VVVV:PPPP:serial` → `phys:` → stable by-id → yol
  sırasıyla; sysfs polling rate, resolution→DPI ve cihaza özel battery
  algılama port edildi.
- **Güvenli IPC:** yeni socket yolu (`$RAWACCEL_SOCKET`,
  `$XDG_RUNTIME_DIR/rawaccel.sock`, `/run/rawaccel.sock`), `flock` tek örnek
  kilidi, non-socket/canlı socket reddi, stale socket temizliği,
  `root:input 0660`/`0600`, `SO_PEERCRED` + NSS grup doğrulaması, timeout'lar,
  boyut sınırları ve 16 istemci limiti.
- **Yeni IPC komutları:** `status`, `latency`, `set_active_app`,
  `set_active_profile`, `set_config`; legacy yanıtlar korunarak.
- **Hotplug:** `/dev/input` inotify + periyodik self-heal rescan, deny
  backoff, aynı `device_id` için çift grab engeli.
- **`match_app` canlı uygulama:** `set_active_app` + 200 ms debounce
  (C++ `kActiveAppDebounceNs`); C++ `find_profile` öncelik sırası
  (`device_id` → catch-all → `active_profile` → ilk uygun) ve uygun profil
  yoksa cihaz DPI/rate'ini koruyan noaccel neutral profil.
- **CLI paritesi:** `--json`, `--no-daemon/--dry-run`, `-c/--config`,
  profil CRUD, `create-preset`, `set-param`, `export`/`import`/`diff`,
  `validate`, `status`/`monitor`/`latency`, `receivers`/`hidpp`/
  `hidpp-set-dpi|rate|lod`, `set-config`/`set-active-app`/
  `set-active-profile`, Windows import/export, legacy `daemon-*`.
  `import` dört biçimi destekler, isim/LUT sınırlarını doğrular ve migration'ı
  profil başına tam bir kez çalıştırır.
- **Logitech HID++ genişletmesi:** LOD, firmware/meta veri, receiver pairing
  (Bolt LE WPID little-endian), device-index hedefleme, battery ve
  pairing/feature parser'ları; CLI/GUI komutları.
- **GUI:** JSON `status` tabanlı canlı cihaz/telemetri/gecikme paneli,
  `match_app` ve cihaz seçici, tüm presetler, config import/export, LOD,
  KDE çift ivme tespiti + Flat düzeltmesi, ve shell interpolasyonu olmayan
  güvenli `pkexec` config/servis kurulumu (özel 0700 temp dizin, `set_config`
  push, mtime stale-write guard, validation ile kayıt engeli).
- **Servis/kurulum:** C++ referansıyla eşleşen sertleştirilmiş systemd unit,
  libinput quirk (`50-rawaccel.quirks`), sıkılaştırılmış udev kuralları,
  `uinput` modules-load, `input` grubu ekleme ve udev/systemd reload yapan
  `install.sh`.

### Düzeltildi
- Config kaydı atomik/fsync'li, symlink güvenli, owner/izin korumalı ve
  eşzamanlı yazımlara dayanıklı hale getirildi.
- Native C++ config dönüşümü ve `output_dpi=0` sentinel davranışı eklendi.
- Sinyal işleme async-signal-safe hale getirildi (atomic flag + epoll döngüsü).
- Profil değişiminde smoother durumu `Modifier::reconfigure` ile korunur;
  raw passthrough'a geçişte telemetri/gecikme/ölçülen polling sıfırlanır.
- Testler: CLI import/set-param/export testleri, daemon durum/profil seçimi/
  latency testleri, native config ve config validation testleri eklendi.
