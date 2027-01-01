# RawAccel Rust Mouse (Port)

RawAccel Linux (C++) projesinin Rust portu.
Amaç, C++ portu ve orijinal RawAccel davranışıyla uyumlu; çoklu cihaz, güvenli
IPC, HID++ ve CLI/GUI paritesi tam bir Linux mouse ivme daemon'ı sunmak.

## Bileşenler
- `crates/core`: accel matematiği (`classic`, `power`, `natural`, `jump`,
  `synchronous`, `lookup`, `noaccel`), EMA/smoothing, modifier pipeline,
  `dev_cfg`/`prof` şeması, native C++ config dönüşümü, Windows RawAccel
  içe/dışa aktarımı, migration (`version_lt`), sanitize + açık validation,
  atomik/fsync'li config kaydı, presetler ve Logitech HID++ yardımcıları.
- `crates/cli`: C++ CLI paritesinde komut seti; `--json`, `--no-daemon`/
  `--dry-run`, `-c/--config`, profil CRUD, `set-param`, `export`/`import`/
  `diff`, `validate`, `reload`/`stop`, `status`/`monitor`/`latency`,
  `receivers`/`hidpp`/`hidpp-set-*`, `set-config`/`set-active-app`/
  `set-active-profile`, Windows import/export ve legacy `daemon-*`.
- `crates/daemon`: çoklu cihaz mimarisi — cihaz başına `DeviceState`,
  `Modifier`, subpixel remainder, zaman/telemetri/gecikme histogramı ve ayrı
  uinput sanal cihazı (`<kaynak ad> (RawAccel)`). Nonblocking evdev + epoll +
  inotify hotplug, 200 ms `match_app` debounce, gerçek polling rate ölçümü,
  profil bazlı `disable` ve global `use_raw_input`, güvenli Unix socket IPC.
  Cihaz taraması ayrı thread'de (token'lı sonuç + eventfd), config disk I/O'su
  `shared` kilidi dışında ve SIGHUP reload worker'ında yapılır; uinput
  raporları tek `write()` ile gönderilir, geçici hatalar sınırlı kuyrukta
  yeniden denenir. Cihaz bırakma/ungrab işlemleri 4 worker'lı
  `rawaccel-reap-*` havuzunda paralel yapılır; hareket döngüsü yavaş
  `EVIOCGRAB(0)` ve uinput yok etme çağrılarını beklemez.
- `crates/gui`: GTK4 arayüzü; JSON `status` paneli, telemetri/gecikme,
  `match_app`/`device_id`, presetler, import/export, LUT, HID++ (DPI/rate/LOD/
  battery/pairing/firmware), KDE çift ivme uyarısı + Flat düzeltmesi ve
  pkexec ile shell'siz güvenli config/servis kurulumu.
- `scripts/`: release build, kurulum, sertleştirilmiş systemd unit, udev
  kuralları, libinput quirk'i ve masaüstü kısayolu.

## Derleme / Test
```bash
export PATH="$HOME/.cargo/bin:$PATH"
cd rust-port
cargo test --workspace
cargo build --release -p rawaccel-core -p rawaccel-cli -p rawaccel-daemon
cargo build --release --manifest-path crates/gui/Cargo.toml
```

## Kurulum
```bash
sudo bash scripts/install.sh
```
Script; binary'leri `/usr/bin/rawaccel-daemon-rust`,
`/usr/bin/rawaccel-cli-rust`, `/usr/bin/rawaccel-gui-rust` ve
`/usr/bin/rawaccel-installer-rust` adlarıyla kurar, mevcut
`/etc/rawaccel/settings.json` dosyasına dokunmaz, sertleştirilmiş
`rawaccel-rust.service` unit'ini, udev kurallarını
(`/usr/lib/udev/rules.d/99-rawaccel-rust.rules`), libinput quirk'ini
(`/usr/share/libinput/50-rawaccel-rust.quirks`), masaüstü kısayolunu ve
`uinput` modül yüklemesini (`/etc/modules-load.d/rawaccel-rust.conf`) kurar;
çağıran kullanıcıyı `input` grubuna ekler. Tüm adlar `-rust` ekli olduğu için
C++ portunun `/usr/bin/rawaccel-*`, `99-rawaccel.rules` ve
`/run/rawaccel.sock` dosyalarıyla çakışmaz. **Grup üyeliği için çıkış yapıp
yeniden giriş yapın** (socket `root:input 0660`'dır ve `SO_PEERCRED` denetimi
`input` grubu ister).

### GUI kurulum sihirbazı
```bash
bash rust-port/install-gui.sh
```
Sihirbaz sırasıyla bağımlılık kurulumu, release derleme, sisteme kurulum ve
servis etkinleştirmeyi arka planda çalıştırır. Mevcut
`/etc/rawaccel/settings.json` korunur; `-rust` dışındaki dosyalara dokunulmaz;
kurulum sonrası `input` grubu için oturumu kapatıp yeniden açmanız gerekir.

## IPC
Varsayılan socket yolu sırası: `$RAWACCEL_SOCKET` →
`$XDG_RUNTIME_DIR/rawaccel-rust.sock` → `/run/rawaccel-rust.sock`.
CLI/GUI geçiş döneminde eski `$XDG_RUNTIME_DIR/rawaccel.sock` ve
`/run/rawaccel.sock` yollarını da (yeni yollar bulunamazsa) dener; `/tmp`
altındaki dünya-yazılabilir yollar güvenlik nedeniyle kullanılmaz.
Güvenlik: `flock` tek örnek kilidi, canlı socket/non-socket yolu reddi, stale
socket temizliği, `umask 0177` + `root:input 0660` (grup yoksa `0600`),
`SO_PEERCRED` + NSS `getgrouplist` doğrulaması, 2 sn I/O timeout, 10 sn toplam
istek süresi, 256 B komut satırı, 1 MiB / 5 sn `set_config` gövdesi, en fazla
16 eşzamanlı istemci.

Legacy komutlar (`ping`, `reload`, `get`, `active`, `devices`, `hidraw`,
`hidpp-status`, `set-dpi`, `set-rate`, `set-rate-hz`, `battery`) yanıt
biçimlerini korur. Yeni JSON komutları: `status`, `latency`,
`set_active_app <app>`, `set_active_profile <name>`,
`set_config <len>\n<json>`.

## CLI örnekleri
```bash
rawaccel-cli-rust path
rawaccel-cli-rust list
rawaccel-cli-rust show
rawaccel-cli-rust set gaming
rawaccel-cli-rust create-preset cs2 cs2-ayar
rawaccel-cli-rust set-param default acceleration 0.006
rawaccel-cli-rust export default > default.json
rawaccel-cli-rust import default.json
rawaccel-cli-rust diff default default.json
rawaccel-cli-rust validate
rawaccel-cli-rust status --json
rawaccel-cli-rust monitor 500
rawaccel-cli-rust latency --json
rawaccel-cli-rust set-active-app cs2
rawaccel-cli-rust reload
rawaccel-cli-rust hidpp --json
rawaccel-cli-rust receivers --json
rawaccel-cli-rust hidpp-set-lod /dev/hidraw3 low
rawaccel-cli-rust hidpp-set-dpi /dev/hidraw3 1600 1
rawaccel-cli-rust hidpp-set-rate /dev/hidraw3 1000 1
```

## Logitech HID++ (DPI / rate / LOD)
- GUI HID++ paneli açılışta cihazları tarar ve alıcının paylaşılan HID++
  uç noktasını (`hidraw` çıktısında `hidpp_receiver=true`, örn. PRO X 2
  alıcısında `/dev/hidraw3`) otomatik seçer; `Logitech USB Receiver` yan
  arayüzleri ve `logitech-hidpp-device` alt düğümü listelenmez.
- Başarılı DPI/rate/LOD yazımları cihazı host modunda bırakır; yazma veya
  geri okuma doğrulaması başarısız olursa onboard mod geri açılır. Daemon
  normal kapanışta kendi kapattığı onboard modu yeniden açar.
- DPI değeri cihazın bildirdiği listeyle sınırlıdır (PRO X 2'de 100–44000);
  rate ve LOD yazımları cihazdan geri okunarak doğrulanır.

## Config uyumluluğu
- Rust şeması (`dev_cfg`/`prof`) korunur; mevcut canlı config'e dokunulmaz.
- Native C++ config (`profile`, `dpi`, `polling_rate`, `disable`,
  `speed_processor`, ...) algılanır ve açıkça Rust şemasına dönüştürülür;
  bilinmeyen/bozuk container sessizce varsayılana düşürülmez.
- `output_dpi=0` "output DPI normalizasyonu yok" sentinel'idir; sanitize 0'ı
  korur, negatifi 0'a, `(0,1)` aralığını 1'e, `>32000` değerini 32000'e çeker.
- Orijinal RawAccel'de bulunmayan `linear` accel modu eklenmez.
- `save_config` atomik (temp + fsync + rename), symlink güvenli, izin/owner
  korumalı ve eşzamanlı yazımlara dayanıklıdır.
- Zaman politikası: `poll_time_lock=false` (`keep_time`) gerçek zaman
  damgalarını yalnız `minimum_time`/`maximum_time` penceresine kırpar;
  `polling_rate` bu minimumu ezmez. Böylece 2/4/8 kHz farelerin alt-ms
  rapor aralıkları korunur. `poll_time_lock=true` sabit aralık kullanır;
  `polling_rate=0` otomatik modda ölçülen/sysfs polling rate'e düşer.

## Servis sertleştirmesi
`scripts/rawaccel-rust.service` C++ referans unit ile eşleşir:
`ProtectSystem=strict`, `ProtectHome=true`, `ProtectProc=invisible`,
`ProcSubset=pid`, `MemoryDenyWriteExecute=true`, `NoNewPrivileges=true`,
`RestrictAddressFamilies=AF_UNIX`, `IPAddressDeny=any`,
`CapabilityBoundingSet=CAP_CHOWN CAP_DAC_OVERRIDE CAP_FOWNER`,
`ReadWritePaths=/etc/rawaccel /run`, `SupplementaryGroups=input`,
`CPUSchedulingPolicy=fifo`, `CPUSchedulingPriority=20`, `Nice=-10`,
`RestrictRealtime=false`, `UMask=0077`. Düşük bantlı `SCHED_FIFO` (20/99)
hareket döngüsünün CFS görevleri tarafından bölünmesini engeller; `Nice=-10`
ek olarak korunur. `DeviceAllow`
ve `PrivateNetwork` bilinçli olarak kullanılmaz.

## Gecikme tanılama
- `rawaccel-cli-rust status --json` üst düzeyde `loop_stall_last_us` ve
  `loop_stall_max_us` (epoll uyanışı → hareket thread'i dilim sonu; latency
  reset ile sıfırlanır) döndürür; metin `status` çıktısı bunları `Loop stall`
  satırı olarak, sıfırdan farklı `emit_*` sayaçlarını da cihaz altında
  gösterir.
- Cihaz başına `emit_transient_errors`, `emit_dropped_reports` ve
  `emit_pending_bytes` uinput yazma sağlığını gösterir. Normalde üçü de
  `0`'dır; `pending_bytes > 0` geçici bir yazma hatasının kuyrukta
  beklediğini, `dropped_reports > 0` 64 KiB kuyruğun taştığını gösterir.
- `rawaccel-cli-rust latency --json` ve `SIGUSR1` p50/p95/p99 değerlerini
  histogram klonlamadan, tek geçişli özetle raporlar.

## Bilinen sınırlar
- Gerçek HID++ LOD/metadata/notification davranışı ve batarya yolları yalnızca
  ilgili Logitech donanımıyla doğrulanabilir; kod ve hata yolları unit
  testlerle kapsanır.
- `uinput` çekirdek modülü mevcut değilse/derlenmemişse sanal cihaz
  oluşturulamaz; `modules-load.d/rawaccel-rust.conf` ve unit `ExecStartPre`
  satırı yükleme için iki katman sağlar.
