# Rust Port Changelog

## [2.1.3-rust] — 2027-01-01 — Logitech HID++ DPI / rate / LOD düzeltmesi

### Düzeltildi
- **HID++ DPI/rate/LOD yazımları artık kalıcı:** Yazma yolları başarılı host
  yazımından hemen sonra `0x8100` onboard profillerini yeniden açıyor, fare
  onboard profili yükleyip DPI'ı 800'e geri döndürüyordu. Artık başarılı
  yazımlar cihazı host modunda bırakır; onboard modu yalnız yazma/doğrulama
  başarısız olduğunda geri açılır (C++ referansındaki davranış).
- **Kapanışta onboard mod geri yükleme:** Daemon'un kapattığı onboard mod
  `(hidraw yolu, cihaz indeksi)` kaydıyla izlenir; normal kapanışta
  `0x8100` fn1 parametre `0x01` ile onboard mod yeniden açılır ve günlüğe
  yazılır.
- **Yazma doğrulaması:** DPI (0x2202 X/Y ve 0x2201), rapor hızı
  (0x8061/0x8060) ve LOD yazımları geri okunarak doğrulanır; istenen değer
  etkin değilse onboard mod geri yüklenip `false` döndürülür. Rate
  yazımında desteklenen yol önce çözülür, desteklenmeyen değer cihaz modunu
  geçici olarak değiştirmez.
- **Alıcı HID++ uç noktası seçimi:** Tarama yalnız HID++ rapor kimliklerini
  (0x10/0x11) taşıyan Logitech hidraw düğümlerini listeler; alıcının
  klavye/fare yan arayüzleri ve `logitech-hidpp-device` alt düğümü elenir.
  Logitech PRO X 2 alıcısında (`046d:c54d`) `/dev/hidraw3` paylaşılan HID++
  uç noktasıdır ve `hidraw` IPC çıktısında `hidpp_receiver=true` ile işaretlenir.
- **GUI cihaz seçimi:** HID++ paneli açılışta cihazları otomatik tarar,
  `hidpp_receiver=true` uç noktasını tercih eder ve `/dev/hidraw0`
  varsayılanına bağlı kalmaz. GUI/CLI/daemon DPI üst sınırı cihazın
  bildirdiği 44000'e kadar destekler.
- **Hızlı hata yanıtı:** Alıcı, uyuyan/kapalı fare için HID++ 1.0 `0x8F`
  `UNKNOWN_DEVICE` hatası döndürdüğünde istek artık zaman aşımını beklemeden
  başarısız olur; doğrudan cihaz ve alıcı problarında slot 1 önce denenir.
- **Testler:** HID++ 1.0 hata eşleşmesi, HID++ tanımlayıcı filtresi, prob
  sırası ve onboard mod kayıt defteri için birim testleri eklendi.

### Doğrulama
- `cargo test --workspace --locked`: tüm testler geçti (daemon 22 test).
- Gerçek Logitech PRO X 2 (VMware, `046d:c54d`, `/dev/hidraw3`, cihaz 1)
  canlı testi: onboard moddan DPI 1600 yazıldı, host modu (2) korundu ve
  2 saniye sonra geri okuma 1600 kaldı; 800'e dönüş kalıcı doğrulandı.
  Rate 2000↔1000 Hz ve LOD high↔medium anında doğrulandı. Desteklenmeyen
  DPI onboard modu değiştirmeden reddedildi. Servis yeniden başlatılırken
  onboard mod (1) geri açıldı ve kapanış günlüğü doğrulandı.

## [2.1.2-rust] — 2026-12-31 — Gecikme / stutter düzeltmeleri

### Düzeltildi / Geliştirildi
- **Cihaz taraması hareket thread'inden çıkarıldı:** `/dev/input` taraması,
  `Device::open` + capability ioctl'leri ve `/dev/input/by-id` çözümlemesi
  artık ayrı `rawaccel-scan` thread'inde çalışır. Tarama isteği
  `sync_channel(1)` + `try_send`, sonuç `mpsc` + uyandırma `eventfd`'si ile
  iletilir; token eşleşmeyen eski sonuçlar atılır ve hareket thread'i asla
  tarama beklemez. Aynı taramada by-id dizini bir kez indekslenir, açık/
  reddedilmiş yollar `open()` öncesi filtrelenir.
- **Sıcak döngüde `Shared` kilidi ve disk I/O kaldırıldı:** IPC/config
  değişiklikleri `eventfd` tabanlı uyandırıcı ile bildirilir; hareket döngüsü
  generation sayaçlarını yalnız bu uyandırmada okur, sıradan cihaz
  epoll olaylarında `shared` mutex'ine dokunmaz. `DaemonState` config dosyası
  işlemlerini ayrı `io` kilidiyle serileştirir ve `save_config`/`fsync`/
  `load_config` çalışırken `shared` kilidini tutmaz. `SIGHUP` reload'ı ayrı
  `rawaccel-reload` worker thread'inde çalışır; hareket döngüsü yalnız
  non-blocking `try_send` yapar (koalesan istekler en güncel dosyayı okur).
- **Yüksek polling rate zaman politikası düzeltildi:** `keep_time=true`
  (`poll_time_lock=false`) iken `polling_rate` artık `minimum_time`'ı
  `1000/rate` ile ezmez; kernel zaman damgaları yalnız yapılandırılmış
  `[minimum_time, maximum_time]` penceresine kırpılır. Böylece 2/4/8 kHz
  farelerin 0.125–0.5 ms'lik gerçek rapor aralıkları 1 ms'ye yuvarlanmaz.
  `poll_time_lock=true` + `polling_rate=0` (otomatik) modu, ölçülen
  `real_polling_rate` veya sysfs `detected_polling_rate` değerini kullanır.
- **10 Hz yayın maliyeti azaltıldı:** Cihaz snapshot'ları artık 1000 bucket'lık
  histogramı klonlamaz; `LatencyStats::summary()` p50/p95/p99 değerlerini tek
  geçişte, tahsissiz (allocation-free) hesaplar. `SIGUSR1` dökümü de aynı
  özeti kullanır.
- **uinput yolu sağlamlaştırıldı:** Bir raporun tüm event'leri + `SYN_REPORT`
  tek bir `write()` için bitişik tamponda birleştirilir. Geçici yazma
  hatalarında (`EAGAIN`/`EWOULDBLOCK`, `EINTR`, `ETIMEDOUT`) rapor artık
  düşürülmez; sınırlı (64 KiB) kuyrukta sırası korunarak tutulur ve hareket
  döngüsü yeni olay beklemeden yeniden dener. Kuyruk taşması
  `emit_dropped_reports` ile sayılır; `emit_transient_errors` ve
  `emit_pending_bytes` status JSON'una eklendi.
- **Cihaz bırakma hareket döngüsünden çıkarıldı:** Profil `disable` /
  `use_raw_input=false` / odak değişimi cihazları bırakırken `EVIOCGRAB(0)`
  ioctl'i çekirdekte cihaz başına ~8–13 ms, uinput fd kapatma ise ~20–45 ms
  sürebiliyor (3 cihazda ~100 ms döngü kesintisi). Bırakılan `DeviceState`
  artık 4 worker'lı `rawaccel-reap-*` havuzuna devrediliyor; worker'lar
  cihazları paralel ungrablayıp sanal cihazlarını yok ediyor. Canlı testte
  3 cihazı serbest bırakma kesintisi ~98.6 ms'den ~96 µs'ye düştü.
- **Tanılama:** `status` JSON'una `loop_stall_last_us` / `loop_stall_max_us`
  eklendi (epoll uyanışından dilim sonuna kadar hareket thread'i işlem süresi;
  latency reset ile sıfırlanır); CLI `status` bunları ve metin çıktısındaki
  `Loop stall` satırını da gösterir, cihazların `emit_*` sayaçları JSON'da
  yer alır.
- **Servis zamanlaması:** `rawaccel-rust.service` ve GUI'deki gömülü unit
  `RestrictRealtime=false`, `CPUSchedulingPolicy=fifo`,
  `CPUSchedulingPriority=20` ile düşük bantlı gerçek zamanlı zamanlama ister;
  `Nice=-10` ek öncelik olarak korunur.
- **Testler:** Zaman politikası (yüksek polling + otomatik rate), tek geçişli
  latency özeti, uinput rapor kodlama / kuyruk sınırı, CLI `status` loop-stall
  aktarımı ve eventfd uyandırıcı / `DaemonState` disk-dışı kilit davranışı
  için birim testleri eklendi.


## [2.1.1-rust] — 2026-12-31 — Kararlı Sürüm (InstallGUI güncellemesi)

### Düzeltildi / Geliştirildi
- **Rust GUI kurulum sihirbazı (`rawaccel-installer-rust`):** Uzun süren
  bağımlılık, derleme, kurulum ve servis işlemleri arka plan thread'ine
  alındı; GTK arayüzü artık kilitlenmiyor ve aynı anda ikinci bir işlem
  başlatılamıyor.
- **Sisteme Kur:** Mevcut `/etc/rawaccel/settings.json` korunurken dizin/dosya
  sahipliği ve izinleri (`root:root`, `0755`/`0644`) düzenleniyor; `uinput`
  modülü yükleniyor, udev kuralları yeniden yüklenip `input`/`hidraw`/`uinput`
  tetikleniyor; çağıran kullanıcı `input` grubuna ekleniyor ve oturum
  yenileme notu loglanıyor. Installer kendini de
  `/usr/bin/rawaccel-installer-rust` olarak güncelliyor.
- **Kaldır:** Yalnız `-rust` dosyaları silinirken stale
  `/run/rawaccel-rust.sock` ve kilit dosyası da temizleniyor; udev kuralları
  yeniden yükleniyor.
- **Ana GUI servis kurulumu:** Gömülü systemd unit'i
  `scripts/rawaccel-rust.service` ile senkronlandı (`Documentation=`), servis
  kurulumunda config izinleri düzenleniyor ve `input` grubu oturum notu
  durum satırına ekleniyor.
- **README:** GUI kurulum sihirbazı kullanımı belgelendi.

## [2.1.0-rust] — 2026-12-31 — Kararlı Sürüm

İlk kararlı Rust portu sürümü. C++ portuyla aynı sistemde çakışmadan çalışır;
mevcut `/etc/rawaccel/settings.json` dosyasına dokunmaz. Config/CLI sürüm
damgası uyumluluk için `1.2.12-rust` olarak korunur.

### Eklendi
- **Çoklu cihaz daemon'ı:** cihaz başına `DeviceState`, ayrı `Modifier`
  (DPI faktörü + subpixel remainder + smoother), telemetri, gecikme
  histogramı ve ayrı uinput sanal cihazı (`<kaynak ad> (RawAccel)`).
  Cihaz kimliği `usb:VVVV:PPPP:serial` → `phys:` → stable by-id → yol
  sırasıyla; sysfs polling rate, resolution→DPI ve cihaza özel battery
  algılama port edildi.
- **Güvenli IPC:** socket sırası `$RAWACCEL_SOCKET` →
  `$XDG_RUNTIME_DIR/rawaccel-rust.sock` → `/run/rawaccel-rust.sock`;
  `flock` tek örnek kilidi, non-socket/canlı socket reddi, stale socket
  temizliği, `root:input 0660`/`0600`, `SO_PEERCRED` + NSS grup doğrulaması,
  timeout'lar, boyut sınırları ve 16 istemci limiti. Dünya-yazılabilir `/tmp`
  socket yolları kullanılmaz; CLI/GUI eski `/run/rawaccel.sock` yolunu yalnızca
  geçiş fallback'i olarak dener.
- **Yeni IPC komutları:** `status`, `latency`, `set_active_app`,
  `set_active_profile`, `set_config`; legacy yanıtlar korunarak.
- **Hotplug:** `/dev/input` inotify + periyodik self-heal rescan, deny
  backoff, aynı `device_id` için çift grab engeli; boş `device_id` için
  yanlış deny kaydı oluşturulmaz.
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
  pairing/feature parser'ları; CLI/GUI komutları. Yalnız `/dev/hidrawN`
  kabul edilir (`O_NOFOLLOW|O_CLOEXEC`, karakter aygıtı ve vendor `046d`
  doğrulaması); keyfi dosya yolu ve `_any` fallback yoktur.
- **GUI:** JSON `status` tabanlı canlı cihaz/telemetri/gecikme paneli,
  `match_app` ve cihaz seçici, tüm presetler, config import/export, LOD,
  KDE çift ivme tespiti + Flat düzeltmesi, shell interpolasyonu olmayan
  güvenli `pkexec` config/servis kurulumu (özel 0700 temp dizin, `set_config`
  push, mtime stale-write guard, validation ile kayıt engeli).
- **`-rust` adlandırması:** binary'ler `/usr/bin/rawaccel-{daemon,cli,gui,installer}-rust`;
  servis `rawaccel-rust.service`; udev `99-rawaccel-rust.rules`; libinput
  quirk `50-rawaccel-rust.quirks`; masaüstü kısayolu `rawaccel-rust.desktop`;
  `modules-load.d/rawaccel-rust.conf`. C++ portunun dosyaları etkilenmez.
- **CI:** Rust job'u eklendi (`cargo test --workspace`, workspace + GUI
  `clippy -D warnings`, release build/check).

### Düzeltildi
- Accel matematiği: Jump, Synchronous ve Lookup düzeltmeleri; C++ referanslı
  gain parity testleri (`parity_gain`).
- HID++ kısa/uzun paket wire formatı ve 2.0 (`0xFF`) / 1.0 (`0x8F`) hata
  çerçeveleri düzeltildi; onboard mod geçici kapatılıp fn `0x10` param `0x01`
  ile geri yükleniyor.
- GUI: `load_error` varken kayıt/uygulama engellendi; import `load_error`'ı
  temizlemiyor; `cap.x`/`cap.y` ayrıldı; Y ekseni `gain`/`decay_rate`/`gamma`/
  `motivity`/`smooth`/`sync_speed` değerlerini X'ten kopyalamıyor; `limit` ile
  `cap.y` karışması giderildi; kayıt/uygulama arka planda; root servis kurulumu
  güvenli binary doğrulamasıyla yapılıyor.
- Config kaydı atomik/fsync'li, symlink güvenli, owner/izin korumalı ve
  eşzamanlı yazımlara dayanıklı hale getirildi.
- Native C++ config dönüşümü ve `output_dpi=0` sentinel davranışı eklendi.
- Sinyal işleme async-signal-safe hale getirildi (atomic flag + epoll döngüsü).
- Profil değişiminde smoother durumu `Modifier::reconfigure` ile korunur;
  raw passthrough'a geçişte telemetri/gecikme/ölçülen polling sıfırlanır.
- Eski `/tmp/rawaccel-rust.sock` fallback'i kaldırıldı; izin hataları artık
  `input` grubu oturum ipucuyla açık raporlanır.
- Testler: CLI import/set-param/export, daemon durum/profil seçimi/latency,
  native config, config validation, HID++ hata çerçevesi/roundtrip ve GUI
  parity testleri eklendi.

### Doğrulama
- `cargo test --workspace` geçti (parity gain 4/4, daemon 8/8 dahil).
- Workspace ve GUI `cargo clippy --all-targets -- -D warnings` uyarısız.
- Release build (core/CLI/daemon) ve GUI release build geçti.
- Gerçek Logitech PRO X 2 HID++ testi: %83 batarya, 800 DPI, `medium` LOD,
  1000 Hz, firmware BL1 113.5.41; DPI/rate/LOD yazma ve geri okuma doğrulandı.
- 3 fiziksel cihaz grab + sentetik uinput mouse ile uçtan uca 1:1 akış,
  tekerlek/tık ve hotplug attach/detach doğrulandı.
- `/etc/rawaccel/settings.json` SHA-256 korunarak yüklendi.
