use gtk4::prelude::*;
use gtk4::{
    Application, ApplicationWindow, Box as GtkBox, Button, CheckButton, ComboBoxText, DrawingArea, Grid,
    Label, Orientation, ScrolledWindow, SpinButton, MessageDialog, DialogFlags, MessageType, ButtonsType,
};
use rawaccel_core::config::{
    find_config_path, load_config, save_config, validate_accel_args, AccelArgs, AccelMode,
    AppConfig, DeviceProfile, MAX_NAME_LEN, MAX_PROFILES, RAWACCEL_VERSION,
};
use rawaccel_core::presets;
use std::cell::RefCell;
use std::rc::Rc;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// Socket search order: explicit override, the Rust port's dedicated socket,
/// then legacy Rust/C++ paths during the transition so an older daemon can
/// still be reached if no dedicated Rust socket exists.
fn socket_candidates() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut push = |p: std::path::PathBuf| {
        if !out.contains(&p) { out.push(p); }
    };
    if let Ok(p) = std::env::var("RAWACCEL_SOCKET") {
        if !p.is_empty() { push(std::path::PathBuf::from(p)); }
    }
    let rt = std::env::var("XDG_RUNTIME_DIR").ok().filter(|s| !s.is_empty());
    if let Some(rt) = &rt {
        push(std::path::PathBuf::from(rt).join("rawaccel-rust.sock"));
    }
    push(std::path::PathBuf::from("/run/rawaccel-rust.sock"));
    if let Some(rt) = &rt {
        push(std::path::PathBuf::from(rt).join("rawaccel.sock"));
    }
    push(std::path::PathBuf::from("/run/rawaccel.sock"));
    out
}

/// Verify a system binary before launching/installing it via root pkexec.
/// Only root-owned regular files that are not group/world-writable qualify;
/// user-writable binaries from `$HOME/.local/bin` must never be run as root.
fn safe_root_binary(path: &str) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("{path} bulunamadı veya erişilemiyor: {e}"))?;
    if !meta.file_type().is_file() {
        return Err(format!("{path} normal bir dosya değil (symlink/aygıt reddedildi)"));
    }
    if meta.uid() != 0 {
        return Err(format!("{path} root kullanıcısına ait değil (uid={})", meta.uid()));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(format!("{path} grup veya diğer kullanıcılar tarafından yazılabilir"));
    }
    Ok(())
}

fn daemon_send_raw(request: &[u8], timeout: Duration) -> Result<String, String> {
    let mut last = String::from("no socket candidates");
    let mut permission_denied: Option<String> = None;
    for p in socket_candidates() {
        match UnixStream::connect(&p) {
            Ok(mut stream) => {
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
                stream.write_all(request).map_err(|e| format!("{}: write failed: {e}", p.display()))?;
                let _ = stream.shutdown(std::net::Shutdown::Write);
                let mut out = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    match stream.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            out.extend_from_slice(&buf[..n]);
                            if out.len() > 16 * 1024 * 1024 {
                                return Err("daemon response exceeds 16 MB".into());
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(format!("{}: read failed: {e}", p.display())),
                    }
                }
                return Ok(String::from_utf8_lossy(&out).trim_end().to_string());
            }
            Err(e) => {
                let msg = if e.kind() == std::io::ErrorKind::PermissionDenied {
                    format!(
                        "{}: {e} — 'input' grubu üyeliği için oturumu kapatıp açın (veya sudo kullanın)",
                        p.display()
                    )
                } else {
                    format!("{}: {e}", p.display())
                };
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    // Do not let a later stale/missing fallback hide the real
                    // permission error on the primary socket.
                    permission_denied.get_or_insert(msg);
                } else {
                    last = msg;
                }
            }
        }
    }
    Err(format!("socket: {}", permission_denied.unwrap_or(last)))
}

fn daemon_cmd_timeout(cmd: &str, timeout: Duration) -> Result<String, String> {
    daemon_send_raw(format!("{cmd}\n").as_bytes(), timeout)
}

/// Run an IPC query on a helper thread and deliver the result back on the GTK
/// main thread, so slow HID++ operations never freeze the window.
fn spawn_daemon_cmd<F>(cmd: String, timeout: Duration, cb: F)
where
    F: FnOnce(Result<String, String>) + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
    std::thread::spawn(move || {
        let _ = tx.send(daemon_cmd_timeout(&cmd, timeout));
    });
    let cb = RefCell::new(Some(cb));
    gtk4::glib::timeout_add_local(Duration::from_millis(40), move || {
        match rx.try_recv() {
            Ok(res) => {
                if let Some(f) = cb.borrow_mut().take() { f(res); }
                gtk4::glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => gtk4::glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                if let Some(f) = cb.borrow_mut().take() {
                    f(Err("daemon istek iş parçacığı beklenmedik şekilde kapandı".into()));
                }
                gtk4::glib::ControlFlow::Break
            }
        }
    });
}

/// Run a blocking non-GTK job (pkexec, file copy) on a worker thread and hand
/// the resulting message string to the GTK main thread.
fn spawn_worker_to_gtk<F, C>(work: F, cb: C)
where
    F: FnOnce() -> String + Send + 'static,
    C: FnOnce(String) + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    let cb = RefCell::new(Some(cb));
    gtk4::glib::timeout_add_local(Duration::from_millis(40), move || {
        match rx.try_recv() {
            Ok(msg) => {
                if let Some(f) = cb.borrow_mut().take() { f(msg); }
                gtk4::glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => gtk4::glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                if let Some(f) = cb.borrow_mut().take() {
                    f("İşlem beklenmedik şekilde kesildi.".into());
                }
                gtk4::glib::ControlFlow::Break
            }
        }
    });
}

enum PushOutcome {
    Applied,
    Rejected(String),
    Unreachable(String),
}

fn push_config_to_daemon(json: &str) -> PushOutcome {
    let head = format!("set_config {}\n", json.len());
    let mut req = Vec::with_capacity(head.len() + json.len());
    req.extend_from_slice(head.as_bytes());
    req.extend_from_slice(json.as_bytes());
    match daemon_send_raw(&req, Duration::from_secs(5)) {
        Ok(resp) => {
            let t = resp.trim();
            if t == "ok" || t.contains("\"ok\":true") || t.contains("\"ok\": true") {
                PushOutcome::Applied
            } else {
                PushOutcome::Rejected(resp)
            }
        }
        Err(e) => PushOutcome::Unreachable(e),
    }
}

fn validate_or_err(cfg: &AppConfig) -> Result<(), String> {
    let errors = rawaccel_core::config::validate_config(cfg);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Config doğrulanamadı ({} hata):\n- {}",
            errors.len(),
            errors.iter().take(10).cloned().collect::<Vec<_>>().join("\n- ")
        ))
    }
}

/// True when the two axes are identical across every user-editable field.
/// Used only to seed the "Y = X" checkbox; distinct Y-only values (including
/// cap.x/cap.y and advanced mode parameters) must not be reported as "same".
fn accel_axes_equal(a: &AccelArgs, b: &AccelArgs) -> bool {
    let close = |x: f64, y: f64| (x - y).abs() < 1e-9;
    a.mode == b.mode
        && a.gain == b.gain
        && close(a.acceleration, b.acceleration)
        && close(a.exponent_classic, b.exponent_classic)
        && close(a.scale, b.scale)
        && close(a.exponent_power, b.exponent_power)
        && close(a.limit, b.limit)
        && close(a.cap.x, b.cap.x)
        && close(a.cap.y, b.cap.y)
        && close(a.input_offset, b.input_offset)
        && close(a.output_offset, b.output_offset)
        && close(a.decay_rate, b.decay_rate)
        && close(a.gamma, b.gamma)
        && close(a.motivity, b.motivity)
        && close(a.smooth, b.smooth)
        && close(a.sync_speed, b.sync_speed)
}

/// Refuse to overwrite a config file that changed on disk since it was loaded
/// (C++ GUI stale-write guard).  A missing file or unavailable mtime is allowed.
fn stale_config_check(
    path: &std::path::Path,
    loaded: &Rc<RefCell<Option<std::time::SystemTime>>>,
) -> Result<(), String> {
    let Some(prev) = *loaded.borrow() else { return Ok(()); };
    let cur = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
    match cur {
        Some(now) if now != prev => Err(
            "Config dosyası diskte değişti (başka bir araç tarafından yazılmış olabilir). Üzerine yazmak için önce Yükle'ye basın.".into(),
        ),
        _ => Ok(()),
    }
}

/// Write `cfg` to `path` as root via pkexec without interpolating any
/// user-controlled value into a shell string: the paths travel as positional
/// parameters of a fixed `sh -c` script, and the JSON is produced by the core
/// `save_config` into a private 0700 directory first.
fn save_config_via_pkexec(cfg: &AppConfig, path: &std::path::Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("rawaccel-gui-{}-{stamp}", std::process::id()));
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    builder.create(&dir).map_err(|e| format!("geçici klasör oluşturulamadı: {e}"))?;
    let tmp = dir.join("settings.json");
    let res = (|| -> Result<(), String> {
        save_config(cfg, &tmp).map_err(|e| e.to_string())?;
        let script = "install -Dm644 -o root -g root -- \"$1\" \"$2.rawaccel-new\" && mv -f -- \"$2.rawaccel-new\" \"$2\"";
        let out = std::process::Command::new("pkexec")
            .arg("/bin/sh")
            .arg("-c")
            .arg(script)
            .arg("rawaccel-save")
            .arg(&tmp)
            .arg(path)
            .output()
            .map_err(|e| format!("pkexec çalıştırılamadı: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let mut s = String::new();
            s.push_str(&String::from_utf8_lossy(&out.stdout));
            s.push_str(&String::from_utf8_lossy(&out.stderr));
            let t = s.trim();
            Err(if t.is_empty() { format!("pkexec çıkış kodu: {:?}", out.status.code()) } else { t.to_string() })
        }
    })();
    let _ = std::fs::remove_dir_all(&dir);
    res
}

/// Validate, then persist and live-apply.  Prefer the daemon's `set_config`
/// RPC (the root daemon writes its own config file atomically and applies it
/// immediately); fall back to a local write or pkexec when unreachable.
fn save_config_secure(cfg: &AppConfig, path: &std::path::Path) -> Result<String, String> {
    validate_or_err(cfg)?;
    let json = rawaccel_core::config::app_config_to_json(cfg).map_err(|e| e.to_string())?;
    match push_config_to_daemon(&json) {
        PushOutcome::Applied => Ok("Kaydedildi ve daemon'a uygulandı.".into()),
        PushOutcome::Rejected(msg) => Err(format!("Daemon config'i reddetti: {msg}")),
        PushOutcome::Unreachable(err) => {
            if path.starts_with("/etc") {
                save_config_via_pkexec(cfg, path)?;
                Ok(format!("Kaydedildi (pkexec). Daemon'a uygulanamadı: {err}"))
            } else {
                save_config(cfg, path).map_err(|e| e.to_string())?;
                Ok(format!("Kaydedildi. Daemon'a uygulanamadı: {err}"))
            }
        }
    }
}

/// Parse an import payload (single profile object, {"profiles":[...]},
/// JSON array, or export line-stream) and append the profiles to `cfg`.
fn import_profiles_from_text(cfg: &mut AppConfig, content: &str) -> Result<usize, String> {
    fn parse_frag(frag: &str) -> Result<DeviceProfile, String> {
        // Embedded version stamp wins so legacy lookup+gain migration runs
        // exactly once, matching the CLI import semantics.
        let version = serde_json::from_str::<serde_json::Value>(frag)
            .ok()
            .and_then(|v| v.get("version").and_then(|x| x.as_str()).map(str::to_string))
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| RAWACCEL_VERSION.to_string());
        let wrapper = format!("{{\"version\":{},\"profiles\":[{}]}}", serde_json::to_string(&version).unwrap_or_else(|_| format!("\"{RAWACCEL_VERSION}\"")), frag);
        let mut parsed = rawaccel_core::config::app_config_from_json(&wrapper)
            .map_err(|e| format!("Geçersiz profil JSON: {e}"))?;
        if parsed.profiles.len() != 1 {
            return Err("Geçersiz profil JSON: tam olarak bir profil bekleniyordu".into());
        }
        let mut dp = parsed.profiles.remove(0);
        dp.sanitize();
        if dp.name.is_empty() {
            return Err("İçe aktarılan profilin adı yok — reddedildi.".into());
        }
        if dp.name.chars().count() > MAX_NAME_LEN {
            return Err(format!("Profil adı çok uzun (en fazla {MAX_NAME_LEN} karakter)."));
        }
        Ok(dp)
    }
    let mut frags: Vec<String> = Vec::new();
    match serde_json::from_str::<serde_json::Value>(content) {
        Ok(serde_json::Value::Object(map)) => {
            if let Some(profiles) = map.get("profiles") {
                let arr = profiles.as_array().ok_or_else(|| "'profiles' bir dizi olmalı".to_string())?;
                for v in arr {
                    frags.push(serde_json::to_string(v).map_err(|e| e.to_string())?);
                }
            } else {
                frags.push(content.to_string());
            }
        }
        Ok(serde_json::Value::Array(arr)) => {
            if !arr.iter().all(|v| v.is_object()) {
                return Err("Dizideki tüm girdiler profil nesnesi olmalı".into());
            }
            for v in &arr {
                frags.push(serde_json::to_string(v).map_err(|e| e.to_string())?);
            }
        }
        Ok(_) => return Err("Beklenen biçim: profil nesnesi, {\"profiles\":[...]} veya satır akışı".into()),
        Err(_) => {
            for line in content.lines() {
                let t = line.trim();
                if t.is_empty() { continue; }
                match serde_json::from_str::<serde_json::Value>(t) {
                    Ok(serde_json::Value::Object(_)) => frags.push(t.to_string()),
                    _ => return Err(format!("Satır akışında geçersiz JSON: {t}")),
                }
            }
        }
    }
    if frags.is_empty() {
        return Err("Dosyada profil bulunamadı".into());
    }
    let mut batch = Vec::new();
    for fr in &frags {
        let dp = parse_frag(fr)?;
        if cfg.profiles.iter().any(|p| p.name == dp.name) {
            return Err(format!("'{}' profili zaten var. Önce silin veya JSON içindeki adı değiştirin.", dp.name));
        }
        if batch.iter().any(|p: &DeviceProfile| p.name == dp.name) {
            return Err(format!("İçe aktarma dosyasında yinelenen profil: {}", dp.name));
        }
        batch.push(dp);
    }
    if cfg.profiles.len() + batch.len() > MAX_PROFILES {
        return Err(format!("Profil sınırı aşılıyor (en fazla {MAX_PROFILES})."));
    }
    let n = batch.len();
    for dp in batch {
        cfg.profiles.push(dp);
    }
    if !cfg.profiles.iter().any(|p| p.name == cfg.active_profile) {
        if let Some(first) = cfg.profiles.first() {
            cfg.active_profile = first.name.clone();
        }
    }
    Ok(n)
}

// ── KDE double acceleration detection ───────────────────────────────────────
fn is_kde_session() -> bool {
    for k in ["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION"] {
        if let Ok(v) = std::env::var(k) {
            let l = v.to_ascii_lowercase();
            if l.contains("kde") || l.contains("plasma") {
                return true;
            }
        }
    }
    false
}

fn kde_kwinrc_path() -> Option<std::path::PathBuf> {
    if let Ok(cfg) = std::env::var("XDG_CONFIG_HOME") {
        if !cfg.is_empty() {
            return Some(std::path::PathBuf::from(cfg).join("kwinrc"));
        }
    }
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(|h| std::path::PathBuf::from(h).join(".config/kwinrc"))
}

/// 0 = flat/disabled (good), 1 = acceleration enabled (warn), -1 = unknown.
fn kde_libinput_accel_state() -> i32 {
    let Some(p) = kde_kwinrc_path() else { return -1 };
    let Ok(text) = std::fs::read_to_string(p) else { return -1 };
    let mut in_libinput = false;
    let mut result = -1;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_libinput = line.starts_with("[Libinput]");
            continue;
        }
        if !in_libinput {
            continue;
        }
        if let Some(v) = line.strip_prefix("PointerAccelerationProfile=") {
            result = if v.trim() == "1" { 0 } else { 1 };
        } else if let Some(v) = line.strip_prefix("PointerAcceleration=") {
            if let Ok(f) = v.trim().parse::<f64>() {
                if f.abs() > 1e-9 && result != 0 {
                    result = 1;
                }
            }
        }
    }
    result
}

fn run_first_program(candidates: &[(&str, Vec<String>)]) -> bool {
    for (prog, args) in candidates {
        if let Ok(status) = std::process::Command::new(prog).args(args).status() {
            if status.success() {
                return true;
            }
        }
    }
    false
}

fn kwrite_args(key: &str, val: &str) -> Vec<String> {
    vec![
        "--file".into(), "kwinrc".into(), "--group".into(), "Libinput".into(),
        "--key".into(), key.into(), val.into(),
    ]
}

fn kde_apply_flat_accel() -> bool {
    let ok = run_first_program(&[
        ("kwriteconfig6", kwrite_args("PointerAccelerationProfile", "1")),
        ("kwriteconfig5", kwrite_args("PointerAccelerationProfile", "1")),
    ]);
    if !ok {
        return false;
    }
    let _ = run_first_program(&[
        ("kwriteconfig6", kwrite_args("PointerAcceleration", "0")),
        ("kwriteconfig5", kwrite_args("PointerAcceleration", "0")),
    ]);
    let _ = run_first_program(&[
        ("qdbus6", vec!["org.kde.KWin".into(), "/KWin".into(), "reconfigure".into()]),
        ("qdbus", vec!["org.kde.KWin".into(), "/KWin".into(), "reconfigure".into()]),
    ]);
    true
}

/// Hardened unit embedded for the GUI's "install service" action.  Keep in
/// sync with scripts/rawaccel-rust.service.
const HARDENED_SERVICE_UNIT: &str = r#"[Unit]
Description=RawAccel Rust Mouse Daemon
Documentation=https://github.com/Abrek34/AbrekMouse
After=systemd-udevd.service systemd-modules-load.service
StartLimitIntervalSec=60
StartLimitBurst=10

[Service]
Type=simple
ExecStartPre=-/bin/sh -c 'test -e /dev/uinput || /sbin/modprobe uinput 2>/dev/null'
ExecStart=/usr/bin/rawaccel-daemon-rust /etc/rawaccel/settings.json
ExecReload=/bin/kill -HUP $MAINPID
Restart=on-failure
RestartSec=3
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ProtectKernelModules=true
ProtectKernelTunables=true
ProtectKernelLogs=true
ProtectControlGroups=true
ProtectClock=true
ProtectProc=invisible
ProcSubset=pid
RestrictNamespaces=true
RestrictRealtime=false
RestrictSUIDSGID=true
LockPersonality=true
MemoryDenyWriteExecute=true
NoNewPrivileges=true
RemoveIPC=true
ProtectHostname=true
SystemCallArchitectures=native
UMask=0077
ReadWritePaths=/etc/rawaccel /run
CapabilityBoundingSet=CAP_CHOWN CAP_DAC_OVERRIDE CAP_FOWNER
AmbientCapabilities=
RestrictAddressFamilies=AF_UNIX
IPAddressDeny=any
SupplementaryGroups=input
CPUSchedulingPolicy=fifo
CPUSchedulingPriority=20
Nice=-10
StandardOutput=journal
StandardError=journal
SyslogIdentifier=rawaccel-rust

[Install]
WantedBy=multi-user.target
"#;

fn ui_button(label: &str) -> Button {
    let b = Button::with_label(label);
    b.add_css_class("btn");
    b
}

fn show_help(parent: &ApplicationWindow, title: &str, text: &str) {
    let d = MessageDialog::new(Some(parent), DialogFlags::MODAL, MessageType::Info, ButtonsType::Ok, text);
    d.set_title(Some(title));
    d.connect_response(|d, _| d.close());
    d.show();
}

fn help_btn(parent: &ApplicationWindow, title: &str, text: &str) -> Button {
    let b = ui_button("?");
    b.add_css_class("help-btn");
    b.set_valign(gtk4::Align::Center);
    b.set_tooltip_text(Some(title));
    let p = parent.clone();
    let t = title.to_string();
    let m = text.to_string();
    b.connect_clicked(move |_| show_help(&p, &t, &m));
    b
}

fn main() {
    let app = Application::builder()
        .application_id("io.github.rawaccel.rustmouse")
        .build();
    app.connect_activate(build_ui);
    app.run();
}

fn mode_to_str(m: AccelMode) -> &'static str {
    match m {
        AccelMode::Noaccel => "noaccel",
        AccelMode::Classic => "classic",
        AccelMode::Power => "power",
        AccelMode::Natural => "natural",
        AccelMode::Synchronous => "synchronous",
        AccelMode::Jump => "jump",
        AccelMode::Lookup => "lookup",
    }
}
fn parse_mode_str(v: &str) -> Result<rawaccel_core::config::AccelMode, ()> {
    use rawaccel_core::config::AccelMode::*;
    Ok(match v.trim().to_ascii_lowercase().as_str() {
        "classic" => Classic,
        "power" => Power,
        "noaccel" | "none" | "off" | "kapalı" => Noaccel,
        "natural" => Natural,
        "synchronous" | "sync" => Synchronous,
        "jump" => Jump,
        "lookup" | "lut" => Lookup,
        _ => return Err(()),
    })
}

fn parse_f32_array(values: &[serde_json::Value]) -> Result<Vec<f32>, String> {
    let mut out = Vec::with_capacity(values.len());
    for (i, item) in values.iter().enumerate() {
        let n = item
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| format!("LUT değeri #{i} sonlu bir sayı değil"))?;
        let f = n as f32;
        if !f.is_finite() {
            return Err(format!("LUT değeri #{i} float aralığının dışında"));
        }
        out.push(f);
    }
    Ok(out)
}

fn parse_lut_json(v: &serde_json::Value) -> Result<(Vec<f32>, i32), String> {
    let (data, len) = if let Some(obj) = v.as_object() {
        let arr = obj
            .get("data")
            .and_then(|d| d.as_array())
            .ok_or_else(|| "JSON içinde 'data' dizisi yok".to_string())?;
        let data = parse_f32_array(arr)?;
        let len = if let Some(lv) = obj.get("length") {
            let n = lv
                .as_i64()
                .ok_or_else(|| "'length' bir tam sayı olmalı".to_string())?;
            i32::try_from(n).map_err(|_| "'length' 32-bit aralığının dışında".to_string())?
        } else {
            i32::try_from(data.len()).map_err(|_| "LUT çok büyük".to_string())?
        };
        (data, len)
    } else if let Some(arr) = v.as_array() {
        let data = parse_f32_array(arr)?;
        let len = i32::try_from(data.len()).map_err(|_| "LUT çok büyük".to_string())?;
        (data, len)
    } else {
        return Err("LUT JSON'u bir dizi ya da {data,length} nesnesi olmalı".to_string());
    };

    let check = AccelArgs {
        mode: AccelMode::Lookup,
        length: len,
        data: data.clone(),
        ..AccelArgs::default()
    };
    let errors = validate_accel_args(&check);
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok((data, len))
}

const ALL_REPORT_RATES_HZ: [u32; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];

fn populate_rate_combo(combo: &ComboBoxText, rates: &[u32], selected_hz: Option<u32>) {
    let mut values: Vec<u32> = rates.iter().copied().filter(|&hz| ALL_REPORT_RATES_HZ.contains(&hz)).collect();
    if values.is_empty() {
        values = ALL_REPORT_RATES_HZ.to_vec();
    }
    values.sort_unstable();
    values.dedup();
    let current = combo.active_id().and_then(|s| s.parse::<u32>().ok());
    let chosen = selected_hz
        .filter(|hz| values.contains(hz))
        .or_else(|| current.filter(|hz| values.contains(hz)))
        .or_else(|| if values.contains(&1000) { Some(1000) } else { values.first().copied() });
    combo.remove_all();
    for hz in &values {
        combo.append(Some(&hz.to_string()), &format!("{hz} Hz"));
    }
    if let Some(hz) = chosen {
        combo.set_active_id(Some(&hz.to_string()));
    }
}

fn update_rate_combo_from_status(combo: &ComboBoxText, selected_path: &str, status: &str) {
    fn parse_line(line: &str) -> Option<(String, Option<u32>, Vec<u32>)> {
        let path = line.strip_prefix("path=")?.split_whitespace().next()?.to_string();
        let current_hz = line.find("rate_hz=").and_then(|pos| {
            let rest = &line[pos + "rate_hz=".len()..];
            let token = rest.split_whitespace().next()?;
            token.strip_prefix("Some(")?.strip_suffix(')')?.parse::<u32>().ok()
        });
        let supported = line.find("rate_supported_hz=").map(|pos| {
            let rest = &line[pos + "rate_supported_hz=".len()..];
            let list = rest.split(']').next().unwrap_or("").trim_start_matches('[');
            list.split(',')
                .filter_map(|s| s.trim().parse::<u32>().ok())
                .collect::<Vec<u32>>()
        }).unwrap_or_default();
        Some((path, current_hz, supported))
    }

    let mut chosen: Option<(Option<u32>, Vec<u32>)> = None;
    let mut fallback: Option<(Option<u32>, Vec<u32>)> = None;
    for line in status.lines() {
        let Some((path, current_hz, supported)) = parse_line(line) else { continue; };
        if path == selected_path && (current_hz.is_some() || !supported.is_empty()) {
            chosen = Some((current_hz, supported));
            break;
        }
        if fallback.is_none() && (current_hz.is_some() || !supported.is_empty()) {
            fallback = Some((current_hz, supported));
        }
    }
    if let Some((current_hz, supported)) = chosen.or(fallback) {
        populate_rate_combo(combo, &supported, current_hz);
    }
}

/// Scan Logitech hidraw nodes via the daemon and populate the HIDRAW picker.
/// The receiver's shared HID++ endpoint (reported by the daemon as
/// `hidpp_receiver=true`) is the canonical control path for paired wireless
/// mice; prefer it over the child/consumer HID node of the same mouse.
fn scan_hidraw_devices(hc: ComboBoxText, status: Label) {
    spawn_daemon_cmd("hidraw".into(), Duration::from_secs(20), move |res| {
        match res {
            Ok(r) => {
                hc.remove_all();
                let mut first_id: Option<String> = None;
                let mut receiver_endpoint_id: Option<String> = None;
                let mut non_receiver_id: Option<String> = None;
                for line in r.lines() {
                    let p = line.split_whitespace().next().unwrap_or("").trim();
                    if !p.starts_with("/dev/hidraw") { continue; }
                    let name = line
                        .split_once("name=")
                        .map(|(_, n)| n.trim())
                        .unwrap_or("");
                    let is_receiver_hidpp = line
                        .split_whitespace()
                        .any(|tok| tok == "hidpp_receiver=true");
                    let label = if name.is_empty() {
                        p.to_string()
                    } else if is_receiver_hidpp {
                        format!("{}  —  {} (HID++ alıcı)", p, name)
                    } else {
                        format!("{}  —  {}", p, name)
                    };
                    if first_id.is_none() { first_id = Some(p.to_string()); }
                    if is_receiver_hidpp && receiver_endpoint_id.is_none() {
                        receiver_endpoint_id = Some(p.to_string());
                    }
                    if non_receiver_id.is_none()
                        && !is_receiver_hidpp
                        && !name.is_empty()
                        && !name.to_ascii_lowercase().contains("receiver")
                    {
                        non_receiver_id = Some(p.to_string());
                    }
                    hc.append(Some(p), &label);
                }
                if let Some(id) = receiver_endpoint_id.or(non_receiver_id).or(first_id) {
                    hc.set_active_id(Some(&id));
                } else {
                    hc.append(Some("/dev/hidraw0"), "/dev/hidraw0");
                    hc.set_active_id(Some("/dev/hidraw0"));
                }
                status.set_text("HIDRAW cihazları tarandı.");
            }
            Err(e) => status.set_text(&format!("Tarama hata: {e}")),
        }
    });
}

fn make_card(title: &str) -> (GtkBox, GtkBox) {
    let card = GtkBox::new(Orientation::Vertical, 10);
    card.add_css_class("card");
    let heading = Label::new(Some(title));
    heading.set_xalign(0.0);
    heading.add_css_class("card-title");
    card.append(&heading);
    let body = GtkBox::new(Orientation::Vertical, 10);
    body.set_hexpand(true);
    card.append(&body);
    (card, body)
}

fn build_ui(app: &Application) {
    let provider = gtk4::CssProvider::new();
    provider.load_from_data(r#"
        window.background { background-color: #12141a; }
        window { color: #e8ecf3; }
        headerbar {
            background-color: #171a22;
            border-bottom: 1px solid rgba(255, 255, 255, 0.07);
            min-height: 46px;
        }
        .title { font-size: 17px; font-weight: 800; color: #f3f5f9; }
        .badge {
            background-color: rgba(96, 165, 250, 0.16);
            color: #7db7ff;
            border: 1px solid rgba(96, 165, 250, 0.35);
            border-radius: 999px;
            padding: 2px 10px;
            font-size: 11px;
            font-weight: 700;
        }
        .hero-title { font-size: 27px; font-weight: 800; color: #f3f5f9; }
        .hero-subtitle { font-size: 13px; color: #98a2b3; }
        .config-chip {
            background-color: rgba(255, 255, 255, 0.035);
            border: 1px solid rgba(255, 255, 255, 0.08);
            border-radius: 10px;
            padding: 8px 12px;
        }
        .config-label {
            font-size: 10px;
            font-weight: 700;
            color: #7f8a9c;
        }
        .config-path { font-size: 12px; color: #aeb7c6; }
        .card {
            background-color: #1a1e27;
            border: 1px solid rgba(255, 255, 255, 0.075);
            border-radius: 14px;
            padding: 16px;
        }
        .card-title { font-size: 15px; font-weight: 700; color: #f1f4f9; }
        .section-title { font-size: 13px; font-weight: 700; color: #cbd3df; }
        .hint { font-size: 12px; color: #8b95a7; }
        .field-label { font-size: 13px; color: #c5cddb; }
        .status {
            padding: 10px 14px;
            border-radius: 10px;
            background-color: rgba(96, 165, 250, 0.10);
            border: 1px solid rgba(96, 165, 250, 0.22);
            color: #d7e6ff;
            font-weight: 600;
            font-size: 13px;
        }
        .status-line { font-size: 13px; color: #c9d2df; }
        .output-panel {
            background-color: #0e1116;
            border: 1px solid rgba(255, 255, 255, 0.08);
            border-radius: 10px;
            padding: 10px 12px;
        }
        .output-text {
            font-family: monospace;
            font-size: 12px;
            color: #b9c6d8;
        }
        .btn { border-radius: 8px; padding: 6px 12px; font-size: 13px; }
        .help-btn {
            min-width: 20px;
            min-height: 20px;
            padding: 0;
            border-radius: 999px;
            font-size: 11px;
            font-weight: 700;
        }
        entry, spinbutton, combobox { border-radius: 8px; }
        paned > separator { background-color: transparent; min-width: 14px; }
    "#);
    if let Some(display) = gtk4::gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(&display, &provider, gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    let window = ApplicationWindow::builder()
        .application(app)
        .title("RawAccel - Rust Mouse")
        .default_width(1280)
        .default_height(820)
        .build();
    let hb = gtk4::HeaderBar::new();
    let hb_title_box = GtkBox::new(Orientation::Horizontal, 8);
    let hb_title = Label::new(Some("RawAccel"));
    hb_title.add_css_class("title");
    let hb_badge = Label::new(Some("Rust Port"));
    hb_badge.add_css_class("badge");
    hb_title_box.append(&hb_title);
    hb_title_box.append(&hb_badge);
    hb.set_title_widget(Some(&hb_title_box));
    window.set_titlebar(Some(&hb));

    let root = GtkBox::new(Orientation::Vertical, 16);
    root.set_margin_top(20); root.set_margin_bottom(22); root.set_margin_start(22); root.set_margin_end(22);

    let path = {
        let p = find_config_path();
        if p.exists() {
            p
        } else {
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = save_config(&AppConfig::default(), &p);
            p
        }
    };
    // Never silently default-and-overwrite a corrupt existing config: remember
    // the load error and refuse to save until the user reloads a valid file.
    let initial_load = load_config(&path);
    let load_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(match &initial_load {
        Ok(_) => None,
        Err(e) => Some(format!("Config okunamadı ({}): {e}", path.display())),
    }));
    let cfg = Rc::new(RefCell::new(initial_load.unwrap_or_default()));
    let loaded_mtime: Rc<RefCell<Option<std::time::SystemTime>>> = Rc::new(RefCell::new(
        std::fs::metadata(&path).ok().and_then(|m| m.modified().ok()),
    ));

    // Hero
    let hero = GtkBox::new(Orientation::Horizontal, 16);
    let hero_text = GtkBox::new(Orientation::Vertical, 3);
    let title = Label::new(Some("RawAccel"));
    title.set_halign(gtk4::Align::Start);
    title.add_css_class("hero-title");
    let subtitle = Label::new(Some("Hızlı ayar, net durum göstergesi, evdev/uinput tabanlı Linux daemon"));
    subtitle.set_halign(gtk4::Align::Start);
    subtitle.add_css_class("hero-subtitle");
    hero_text.append(&title);
    hero_text.append(&subtitle);
    hero_text.set_hexpand(true);
    hero.append(&hero_text);
    let config_chip = GtkBox::new(Orientation::Vertical, 1);
    config_chip.add_css_class("config-chip");
    config_chip.set_halign(gtk4::Align::End);
    config_chip.set_valign(gtk4::Align::Center);
    let config_label = Label::new(Some("YAPILANDIRMA DOSYASI"));
    config_label.set_xalign(1.0);
    config_label.add_css_class("config-label");
    let info = Label::new(Some(&path.display().to_string()));
    info.set_xalign(1.0);
    info.set_justify(gtk4::Justification::Right);
    info.set_wrap(true);
    info.set_max_width_chars(42);
    info.add_css_class("config-path");
    info.set_tooltip_text(Some(&path.display().to_string()));
    config_chip.append(&config_label);
    config_chip.append(&info);
    hero.append(&config_chip);
    root.append(&hero);

    // Profile card
    let (profile_card, profile_body) = make_card("Profil ve Cihaz");
    let profile_row = GtkBox::new(Orientation::Horizontal, 8);
    let profile_lbl = Label::new(Some("Profil"));
    profile_lbl.add_css_class("field-label");
    profile_row.append(&profile_lbl);
    let profile_combo = ComboBoxText::new();
    profile_combo.set_hexpand(true);
    profile_row.append(&profile_combo);
    let profile_name_entry = gtk4::Entry::builder().placeholder_text("Yeni profil adı").width_chars(14).build();
    profile_row.append(&profile_name_entry);
    let btn_rename_profile = ui_button("Adlandır");
    let btn_copy_profile = ui_button("Kopyala");
    let btn_delete_profile = ui_button("Sil");
    btn_delete_profile.add_css_class("destructive-action");
    profile_row.append(&btn_rename_profile);
    profile_row.append(&btn_copy_profile);
    profile_row.append(&btn_delete_profile);
    profile_body.append(&profile_row);

    let profile_actions = GtkBox::new(Orientation::Horizontal, 8);
    let btn_apply = ui_button("Ayarları Uygula");
    btn_apply.add_css_class("suggested-action");
    let btn_save = ui_button("Kaydet");
    let btn_reload = ui_button("Yükle");
    let preset_combo = ComboBoxText::new();
    for name in presets::preset_names() {
        preset_combo.append(Some(name), name);
    }
    preset_combo.set_active(Some(0));
    let btn_new_preset = ui_button("Preset Ekle");
    let btn_start_daemon = ui_button("Daemon Başlat (pkexec)");
    profile_actions.append(&btn_apply);
    profile_actions.append(&btn_save);
    profile_actions.append(&btn_reload);
    profile_actions.append(&preset_combo);
    profile_actions.append(&btn_new_preset);
    let actions_spacer = GtkBox::new(Orientation::Horizontal, 0);
    actions_spacer.set_hexpand(true);
    profile_actions.append(&actions_spacer);
    profile_actions.append(&btn_start_daemon);
    profile_body.append(&profile_actions);

    let dev_row = GtkBox::new(Orientation::Horizontal, 8);
    let dev_lbl = Label::new(Some("Cihaz eşleşmesi (device_id)"));
    dev_lbl.add_css_class("field-label");
    dev_row.append(&dev_lbl);
    let device_match_entry = gtk4::Entry::builder().placeholder_text("örn. usb:046d:c09b:... (boş = tüm cihazlar)").hexpand(true).build();
    dev_row.append(&device_match_entry);
    let device_pick_combo = ComboBoxText::new();
    device_pick_combo.append(Some(""), "Cihaz seç…");
    device_pick_combo.set_active_id(Some(""));
    dev_row.append(&device_pick_combo);
    dev_row.append(&help_btn(&window, "Cihaz eşleşme", "Bu profilin hangi mouse için kullanılacağını belirler. Tam device_id eşleşmesi önceliklidir; boş bırakılan profiller tüm cihazlar için geçerlidir.\nÇocuk anlatımı: Bu ayar hangi mouse'a ait?"));
    profile_body.append(&dev_row);

    let app_row = GtkBox::new(Orientation::Horizontal, 8);
    let app_lbl = Label::new(Some("Uygulama eşleşmesi (match_app)"));
    app_lbl.add_css_class("field-label");
    app_row.append(&app_lbl);
    let match_app_entry = gtk4::Entry::builder().placeholder_text("örn. cs2 (boş = her uygulama)").hexpand(true).build();
    app_row.append(&match_app_entry);
    app_row.append(&help_btn(&window, "Uygulama eşleşme", "Bu profil yalnızca odaktaki uygulama adı bu metni içerdiğinde uygulanır. Boş bırakılırsa her uygulamada geçerlidir."));
    profile_body.append(&app_row);

    let io_row = GtkBox::new(Orientation::Horizontal, 8);
    let io_lbl = Label::new(Some("JSON dosyası"));
    io_lbl.add_css_class("field-label");
    io_row.append(&io_lbl);
    let io_path = gtk4::Entry::builder().placeholder_text("/path/to/profiles.json").hexpand(true).build();
    io_row.append(&io_path);
    let btn_export_cfg = ui_button("Dışa Aktar");
    let btn_import_cfg = ui_button("İçe Aktar");
    io_row.append(&btn_export_cfg);
    io_row.append(&btn_import_cfg);
    io_row.append(&help_btn(&window, "İçe/Dışa Aktarma", "Dışa Aktar: tüm config'i JSON dosyasına yazar. İçe Aktar: tek profil nesnesi, {\"profiles\":[...]}, dizi veya satır akışı biçimini okur ve profilleri ekler."));
    profile_body.append(&io_row);
    root.append(&profile_card);

    let status = Label::new(Some("Hazır"));
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.set_selectable(true);
    status.add_css_class("status");
    if let Some(err) = load_error.borrow().as_ref() {
        status.set_text(&format!("⚠️ {err}"));
    }
    root.append(&status);

    // KDE double-acceleration warning bar
    let kde_warn_bar = GtkBox::new(Orientation::Horizontal, 8);
    let kde_warn_label = Label::new(None);
    kde_warn_label.set_xalign(0.0);
    kde_warn_label.set_wrap(true);
    kde_warn_label.set_hexpand(true);
    let btn_kde_fix = ui_button("Şimdi Düzelt (Flat)");
    kde_warn_bar.append(&kde_warn_label);
    kde_warn_bar.append(&btn_kde_fix);
    kde_warn_bar.set_visible(false);
    root.append(&kde_warn_bar);
    let update_kde_warn: Rc<dyn Fn()> = {
        let bar = kde_warn_bar.clone();
        let lbl = kde_warn_label.clone();
        Rc::new(move || {
            if !is_kde_session() {
                bar.set_visible(false);
                return;
            }
            match kde_libinput_accel_state() {
                1 => {
                    lbl.set_markup("<b>KDE: Fare ivmesi devre dışı değil!</b> KDE, RawAccel'in üzerine kendi ivme eğrisini uygular → çift ivme. Sistem Ayarları → Giriş Aygıtları → Fare → İşaretçi ivmesi = Düz (Flat) yapın ya da sağdaki düğmeyi kullanın.");
                    bar.set_visible(true);
                }
                _ => bar.set_visible(false),
            }
        })
    };
    update_kde_warn();
    {
        let update = update_kde_warn.clone();
        let status_c = status.clone();
        btn_kde_fix.connect_clicked(move |_| {
            if kde_apply_flat_accel() {
                update();
                status_c.set_text("KDE libinput ivmesi kapatıldı (Flat).");
            } else {
                status_c.set_text("kwriteconfig6/5 bulunamadı — Sistem Ayarları → Fare → İşaretçi ivmesi = Düz seçin.");
            }
        });
    }

    let left = GtkBox::new(Orientation::Vertical, 14);
    let right = GtkBox::new(Orientation::Vertical, 14);
    left.set_hexpand(true); right.set_hexpand(true);
    left.set_size_request(560, -1); right.set_size_request(420, -1);
    let main_paned = gtk4::Paned::new(Orientation::Horizontal);
    main_paned.set_start_child(Some(&left));
    main_paned.set_end_child(Some(&right));
    main_paned.set_position(720);
    main_paned.set_resize_start_child(true);
    main_paned.set_resize_end_child(true);
    main_paned.set_shrink_start_child(false);
    main_paned.set_shrink_end_child(false);
    main_paned.set_wide_handle(true);
    main_paned.set_vexpand(true);
    root.append(&main_paned);

    // Shared grid helpers
    fn add_row<W: IsA<gtk4::Widget>>(grid: &Grid, row: i32, label: &str, widget: &W, help: &str, win: &ApplicationWindow) {
        let l = Label::new(Some(label));
        l.set_xalign(0.0);
        l.add_css_class("field-label");
        grid.attach(&l, 0, row, 1, 1);
        widget.set_hexpand(true);
        grid.attach(widget, 1, row, 1, 1);
        grid.attach(&help_btn(win, label, help), 2, row, 1, 1);
    }
    fn disable_scroll_spin(s: &SpinButton) {
        let c = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
        c.connect_scroll(|_, _, _| gtk4::glib::Propagation::Stop);
        s.add_controller(c);
    }
    fn add_spin(grid: &Grid, row: i32, label: &str, min: f64, max: f64, step: f64, value: f64, digits: u32, help: &str, win: &ApplicationWindow) -> SpinButton {
        let s = SpinButton::with_range(min, max, step); s.set_digits(digits); s.set_value(value);
        disable_scroll_spin(&s);
        add_row(grid, row, label, &s, help, win);
        s
    }

    // Basic settings card
    let grid = Grid::builder().row_spacing(9).column_spacing(12).build();
    grid.set_hexpand(true);
    let mut row = 0i32;

    let raw_passthrough = CheckButton::with_label("Açık (ivmeyi tamamen kapat)");
    add_row(&grid, row, "İvme Kapalı (Raw Passthrough)", &raw_passthrough,
        "Bu açıkken mouse hareketi hiç değiştirilmez. Yani program mouse'u olduğu gibi geçirir. İvme/ayarlar uygulanmaz. Çocuk anlatımı: Mouse'un hızına hiç karışma.", &window);
    row += 1;

    let mode_combo = ComboBoxText::new();
    mode_combo.append(Some("noaccel"), "noaccel (kapalı)");
    mode_combo.append(Some("classic"), "classic");
    mode_combo.append(Some("power"), "power");
    mode_combo.append(Some("natural"), "natural");
    mode_combo.append(Some("jump"), "jump");
    mode_combo.append(Some("synchronous"), "synchronous");
    mode_combo.append(Some("lookup"), "lookup (tablo)");
    add_row(&grid, row, "Mod", &mode_combo,
        "Hangi ivme türünü kullanacağını seçer.\n- noaccel: İvme yok.\n- classic: Klasik ivme.\n- power: Power ivmesi.\n- natural/jump/synchronous: RawAccel ileri modları.\n- lookup: tablo tabanlı eğri (JSON’dan).\nÇocuk anlatımı: Mouse hızlı gidince nasıl hızlanacağını seçen kural.", &window);
    row += 1;

    let output_dpi = add_spin(&grid, row, "Output DPI", 0.0, 100000.0, 50.0, 1000.0, 2,
        "Çıkış DPI değeri. Mouse'un temel hassasiyet ölçeğidir. Yüksek olursa genel hareket daha hızlı hissedilebilir. 0 = çıkış DPI normalizasyonu kapalı (1:1).\nÇocuk anlatımı: Mouse'un genel hız ayarı. 0 seçilirse ekstra hız ölçeklemesi yapılmaz.", &window); row+=1;

    let rotation = add_spin(&grid, row, "Rotation (derece)", -360.0, 360.0, 1.0, 0.0, 2,
        "Mouse hareketini döndürür. Örn 10 derece sağa yatırır.\nÇocuk anlatımı: Mouse yönünü hafif çevirir.", &window); row+=1;
    let snap = add_spin(&grid, row, "Snap (derece)", 0.0, 45.0, 1.0, 0.0, 2,
        "Çok küçük açılı hareketleri yatay/dikey yöne yapıştırır.\nÇocuk anlatımı: Çizgiyi düz tutmaya yardım eder.", &window); row+=1;

    let limit = add_spin(&grid, row, "Limit", 0.0, 100.0, 0.05, 1.5, 3,
        "İvmenin ulaşabileceği üst sınır (kazanç limiti). Mouse çok hızlı olsa bile bunun üstüne çıkmaz.\nÇocuk anlatımı: Hızlanmanın tavanı.", &window); row+=1;
    let cap_x = add_spin(&grid, row, "Cap X", 0.0, 500.0, 1.0, 15.0, 2,
        "Classic/Power/Jump modlarında hız eşiği (cap.x). Jump modunda adımın başladığı hızdır.", &window); row+=1;
    let cap_y = add_spin(&grid, row, "Cap Y", 0.0, 100.0, 0.05, 1.5, 3,
        "Classic/Power/Jump modlarında tavan değeri (cap.y). Jump modunda adım miktarıdır; Limit alanından ayrıdır.", &window); row+=1;
    let offset = add_spin(&grid, row, "Input Offset", 0.0, 500.0, 0.1, 0.0, 2,
        "Bu hızdan önce ivme başlamaz. Küçük/yavaş hareketlerde ivme yok gibi davranır.\nÇocuk anlatımı: Şu kadar hızlı hareket edene kadar ivme uyusun.", &window); row+=1;
    let output_offset = add_spin(&grid, row, "Output Offset", 0.0, 100.0, 0.1, 0.0, 2,
        "İvme başladıktan sonra çıkışa eklenen temel değer.\nÇocuk anlatımı: İvme başlayınca ek başlangıç itişi.", &window); row+=1;

    let gain = CheckButton::with_label("Açık (önerilen)");
    add_row(&grid, row, "Gain Mode", &gain,
        "Gain açıkken ivme daha yumuşak/modern şekilde hesaplanır (RawAccel gain modu). Kapalıysa legacy davranış.\nÇocuk anlatımı: Daha düzgün çalışan hesaplama açık olsun mu?", &window); row+=1;

    let y_same = CheckButton::with_label("Açık (X ile aynı)");
    y_same.set_active(true);
    add_row(&grid, row, "Y ekseni X ile aynı", &y_same,
        "Açıkken Y ekseni X ile aynı ayarları kullanır. Kapalıysa aşağıdaki Y alanları kullanılır.\nÇocuk anlatımı: Yukarı-aşağı hareket sağ-sol ile aynı olsun mu?", &window); row+=1;

    let speed_min = add_spin(&grid, row, "Speed Min", 0.0, 100000.0, 1.0, 0.0, 2,
        "Çıkış hızı bunun altına düşerse yükseltilir.\nÇocuk anlatımı: Çok yavaş çıkmasın.", &window); row+=1;
    let speed_max = add_spin(&grid, row, "Speed Max", 0.0, 100000.0, 1.0, 0.0, 2,
        "Çıkış hızı bunun üstüne çıkarsa kısılır. 0 = kapalı.\nÇocuk anlatımı: Çok uçmasın.", &window);

    let (base_card, base_body) = make_card("Temel Ayarlar");
    base_body.append(&grid);
    left.append(&base_card);

    // Classic
    let (classic_box, classic_body) = make_card("Classic Ayarları");
    let classic_grid = Grid::builder().row_spacing(9).column_spacing(12).build();
    classic_grid.set_hexpand(true);
    let accel = add_spin(&classic_grid, 0, "Acceleration (classic)", 0.0, 20.0, 0.001, 0.005, 4,
        "Classic modda ivmenin ne kadar güçlü olduğunu belirler. Değer büyüdükçe hızlı hareketlerde daha çok hız artar.\nÇocuk anlatımı: Mouse'u hızlı çekince ne kadar ekstra hızlanacağı (sadece Classic).", &window);
    let exponent = add_spin(&classic_grid, 1, "Exponent (classic)", 0.01, 10.0, 0.01, 2.0, 3,
        "Classic modda eğrinin şeklini değiştirir. 2 yaygın değerdir. Büyük değer hızlı hareketleri daha çok etkiler.\nÇocuk anlatımı: Hızlanmanın şekli (sadece Classic).", &window);
    classic_body.append(&classic_grid);
    left.append(&classic_box);

    // Power
    let (power_box, power_body) = make_card("Power Ayarları");
    let power_grid = Grid::builder().row_spacing(9).column_spacing(12).build();
    power_grid.set_hexpand(true);
    let scale = add_spin(&power_grid, 0, "Scale (power)", 0.01, 100.0, 0.01, 1.0, 3,
        "Power modunda eğrinin ölçeğini ayarlar.\nÇocuk anlatımı: Power modunun güç düğmesi.", &window);
    let power_exp = add_spin(&power_grid, 1, "Exponent (power)", 0.0001, 5.0, 0.001, 0.05, 4,
        "Power modunda eğrinin ne kadar sert büyüdüğünü ayarlar.\nÇocuk anlatımı: Power modunda hızlanma ne kadar keskin olsun.", &window);
    power_body.append(&power_grid);
    left.append(&power_box);

    // Advanced + LUT
    let (adv_box, adv_body) = make_card("Gelişmiş Mod Ayarları (natural / jump / synchronous / lookup)");
    let adv_grid = Grid::builder().row_spacing(9).column_spacing(12).build();
    adv_grid.set_hexpand(true);
    let decay_rate = add_spin(&adv_grid, 0, "Decay Rate", 0.0, 10.0, 0.001, 0.1, 4,
        "Natural/Synchronous modlarında ivmenin toparlanma hızını etkiler.\nÇocuk anlatımı: Hızlanma ne kadar çabuk normalleşsin.", &window);
    let gamma = add_spin(&adv_grid, 1, "Gamma", 0.0, 10.0, 0.01, 1.0, 3,
        "Natural/Synchronous eğri şekli parametresi.\nÇocuk anlatımı: Eğrinin şekli.", &window);
    let motivity = add_spin(&adv_grid, 2, "Motivity", 0.0, 10.0, 0.01, 1.5, 3,
        "Natural/Synchronous modlarında hızlanma gücü.\nÇocuk anlatımı: Ne kadar hızlansın.", &window);
    let smooth = add_spin(&adv_grid, 3, "Smooth", 0.0, 1.0, 0.01, 0.5, 3,
        "Jump/Synchronous geçiş yumuşatma değeri.\nÇocuk anlatımı: Geçiş yumuşak mı sert mi.", &window);
    let sync_speed = add_spin(&adv_grid, 4, "Sync Speed", 0.0, 100.0, 0.1, 5.0, 2,
        "Synchronous modunda hedef hız.\nÇocuk anlatımı: Senkron modun hız ayarı.", &window);
    adv_body.append(&adv_grid);
    let lut_row = GtkBox::new(Orientation::Horizontal, 8);
    let lut_lbl = Label::new(Some("LUT JSON dosyası"));
    lut_lbl.add_css_class("field-label");
    lut_row.append(&lut_lbl);
    let lut_path = gtk4::Entry::builder().placeholder_text("/path/to/lookup.json").hexpand(true).build();
    lut_row.append(&lut_path);
    let btn_lut_load = ui_button("LUT Yükle");
    let btn_lut_export = ui_button("LUT Dışa Aktar");
    lut_row.append(&btn_lut_load);
    lut_row.append(&btn_lut_export);
    adv_body.append(&lut_row);
    left.append(&adv_box);

    // Y axis
    let (y_box, y_body) = make_card("Y Ekseni Ayarları (X ile aynı kapalıyken)");
    let y_grid = Grid::builder().row_spacing(9).column_spacing(12).build();
    y_grid.set_hexpand(true);
    let y_accel = add_spin(&y_grid, 0, "Y Accel (classic)", 0.0, 20.0, 0.001, 0.005, 4,
        "Y ekseni için classic ivme değeri (X ile aynı kapalıyken kullanılır).", &window);
    let y_exponent = add_spin(&y_grid, 1, "Y Exponent (classic)", 0.01, 10.0, 0.01, 2.0, 3,
        "Y ekseni classic exponent.", &window);
    let y_scale = add_spin(&y_grid, 2, "Y Scale (power)", 0.01, 100.0, 0.01, 1.0, 3,
        "Y ekseni power scale.", &window);
    let y_power_exp = add_spin(&y_grid, 3, "Y Exponent (power)", 0.0001, 5.0, 0.001, 0.05, 4,
        "Y ekseni power exponent.", &window);
    let y_limit = add_spin(&y_grid, 4, "Y Limit", 0.0, 100.0, 0.05, 1.5, 3,
        "Y ekseni limit/tavan.", &window);
    let y_offset = add_spin(&y_grid, 5, "Y Input Offset", 0.0, 500.0, 0.1, 0.0, 2,
        "Y ekseni input offset.", &window);
    let y_output_offset = add_spin(&y_grid, 6, "Y Output Offset", 0.0, 100.0, 0.1, 0.0, 2,
        "Y ekseni output offset.", &window);
    let y_cap_x = add_spin(&y_grid, 7, "Y Cap X", 0.0, 500.0, 1.0, 15.0, 2,
        "Y ekseni cap.x (hız eşiği).", &window);
    let y_cap_y = add_spin(&y_grid, 8, "Y Cap Y", 0.0, 100.0, 0.05, 1.5, 3,
        "Y ekseni cap.y (Jump adım miktarı / tavan).", &window);
    y_body.append(&y_grid);
    left.append(&y_box);

    // Curve preview card
    let (preview_card, preview_body) = make_card("Eğri Önizleme");
    let preview_hint = Label::new(Some("Hız arttıkça kazancın değişimi — ayarlarla anında güncellenir"));
    preview_hint.set_xalign(0.0);
    preview_hint.set_wrap(true);
    preview_hint.add_css_class("hint");
    preview_body.append(&preview_hint);
    let drawing = DrawingArea::new();
    drawing.set_content_width(440);
    drawing.set_content_height(300);
    drawing.set_hexpand(true);
    drawing.set_vexpand(true);
    preview_body.append(&drawing);
    right.append(&preview_card);

    // Status card
    let (status_frame, status_box) = make_card("Durum");
    let status_daemon = Label::new(Some("Daemon: bilinmiyor"));
    status_daemon.set_xalign(0.0);
    status_daemon.set_wrap(true);
    status_daemon.set_max_width_chars(52);
    status_daemon.add_css_class("status-line");
    status_box.append(&status_daemon);

    let status_service = Label::new(Some("Servis: bilinmiyor"));
    status_service.set_xalign(0.0);
    status_service.set_wrap(true);
    status_service.set_max_width_chars(52);
    status_service.add_css_class("status-line");
    status_box.append(&status_service);

    let status_config = Label::new(Some("Config: bilinmiyor"));
    status_config.set_xalign(0.0);
    status_config.set_wrap(true);
    status_config.set_max_width_chars(52);
    status_config.add_css_class("status-line");
    status_box.append(&status_config);

    let status_devices = Label::new(Some("Cihazlar: bilinmiyor"));
    status_devices.set_xalign(0.0);
    status_devices.set_wrap(true);
    status_devices.set_max_width_chars(52);
    status_devices.set_selectable(true);
    status_devices.add_css_class("status-line");
    status_box.append(&status_devices);

    let btn_refresh_status = ui_button("Durum Yenile");
    let btn_latency = ui_button("Gecikme Ölç");
    let btn_install_service = ui_button("Servisi Kur/Etkinleştir (pkexec)");
    let row_status = GtkBox::new(Orientation::Horizontal, 8);
    row_status.append(&btn_refresh_status);
    row_status.append(&btn_latency);
    row_status.append(&btn_install_service);
    status_box.append(&row_status);
    left.append(&status_frame);

    // HID++ card
    let (hidpp_card, hidpp_box) = make_card("HID++ / Cihaz Araçları");
    let btn_hidpp = ui_button("HID++ Bilgisi Getir");
    let btn_receivers = ui_button("Receiver Tara");
    let btn_daemon_ping = ui_button("Daemon Ping");
    let hidpp_row = GtkBox::new(Orientation::Horizontal, 8);
    hidpp_row.append(&btn_daemon_ping);
    hidpp_row.append(&btn_hidpp);
    hidpp_row.append(&btn_receivers);
    hidpp_box.append(&hidpp_row);

    let hidraw_lbl = Label::new(Some("HIDRAW"));
    hidraw_lbl.add_css_class("field-label");
    let hidraw_combo = ComboBoxText::new();
    hidraw_combo.append(Some("/dev/hidraw0"), "/dev/hidraw0");
    hidraw_combo.set_active_id(Some("/dev/hidraw0"));
    hidraw_combo.set_hexpand(true);
    let btn_scan = ui_button("Cihazları Tara");
    let hidraw_row = GtkBox::new(Orientation::Horizontal, 8);
    hidraw_row.append(&hidraw_lbl);
    hidraw_row.append(&hidraw_combo);
    hidraw_row.append(&btn_scan);
    hidpp_box.append(&hidraw_row);

    let dpi_lbl = Label::new(Some("DPI"));
    dpi_lbl.add_css_class("field-label");
    let dpi_spin = SpinButton::with_range(100.0, 44000.0, 50.0);
    dpi_spin.set_value(800.0);
    dpi_spin.set_hexpand(true);
    disable_scroll_spin(&dpi_spin);
    let btn_set_dpi = ui_button("DPI Uygula");
    let btn_battery = ui_button("Battery Oku");
    let hidpp_dpi_row = GtkBox::new(Orientation::Horizontal, 8);
    hidpp_dpi_row.append(&dpi_lbl);
    hidpp_dpi_row.append(&dpi_spin);
    hidpp_dpi_row.append(&btn_set_dpi);
    hidpp_dpi_row.append(&btn_battery);
    hidpp_box.append(&hidpp_dpi_row);

    let rate_lbl = Label::new(Some("Rate"));
    rate_lbl.add_css_class("field-label");
    let rate_combo = ComboBoxText::new();
    populate_rate_combo(&rate_combo, &ALL_REPORT_RATES_HZ, Some(1000));
    rate_combo.set_hexpand(true);
    let btn_set_rate = ui_button("Rate Uygula");
    let hidpp_rate_row = GtkBox::new(Orientation::Horizontal, 8);
    hidpp_rate_row.append(&rate_lbl);
    hidpp_rate_row.append(&rate_combo);
    hidpp_rate_row.append(&btn_set_rate);
    hidpp_box.append(&hidpp_rate_row);

    let lod_lbl = Label::new(Some("LOD"));
    lod_lbl.add_css_class("field-label");
    let lod_combo = ComboBoxText::new();
    lod_combo.append(Some("low"), "low");
    lod_combo.append(Some("medium"), "medium");
    lod_combo.append(Some("high"), "high");
    lod_combo.set_active_id(Some("medium"));
    lod_combo.set_hexpand(true);
    let btn_set_lod = ui_button("LOD Uygula");
    let hidpp_lod_row = GtkBox::new(Orientation::Horizontal, 8);
    hidpp_lod_row.append(&lod_lbl);
    hidpp_lod_row.append(&lod_combo);
    hidpp_lod_row.append(&btn_set_lod);
    hidpp_box.append(&hidpp_lod_row);

    let hidpp_out_title = Label::new(Some("Çıktı"));
    hidpp_out_title.set_xalign(0.0);
    hidpp_out_title.add_css_class("section-title");
    hidpp_box.append(&hidpp_out_title);
    let output_panel = GtkBox::new(Orientation::Vertical, 4);
    output_panel.add_css_class("output-panel");
    let hidpp_out = Label::new(Some("HID++ bilgisi için \"HID++ Bilgisi Getir\" düğmesine bas."));
    hidpp_out.set_xalign(0.0);
    hidpp_out.set_hexpand(true);
    hidpp_out.set_selectable(true);
    hidpp_out.set_wrap(true);
    hidpp_out.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    hidpp_out.set_max_width_chars(52);
    hidpp_out.add_css_class("output-text");
    output_panel.append(&hidpp_out);
    hidpp_box.append(&output_panel);
    right.append(&hidpp_card);

    let scroll = ScrolledWindow::builder().child(&root).vexpand(true).build();
    window.set_child(Some(&scroll));

    // Device picker fills the device_match_entry when the user chooses a
    // detected device; guard suppresses programmatic repopulation side effects.
    let device_pick_guard = Rc::new(std::cell::Cell::new(false));
    {
        let entry = device_match_entry.clone();
        let guard = device_pick_guard.clone();
        device_pick_combo.connect_changed(move |c| {
            if guard.get() {
                return;
            }
            if let Some(id) = c.active_id() {
                if !id.is_empty() {
                    entry.set_text(&id);
                }
            }
        });
    }

    // ── Daemon status refresh (async; reads the JSON `status` RPC) ───────────
    let refresh_status: Rc<dyn Fn()> = {
        let status_daemon_c = status_daemon.clone();
        let status_service_c = status_service.clone();
        let status_config_c = status_config.clone();
        let status_devices_c = status_devices.clone();
        let device_pick = device_pick_combo.clone();
        let pick_guard = device_pick_guard.clone();
        let update_kde = update_kde_warn.clone();
        Rc::new(move || {
            let svc = std::process::Command::new("systemctl")
                .args(["is-active", "rawaccel-rust.service"])
                .output()
                .ok();
            let svc_s = svc
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default();
            if svc_s == "active" {
                status_service_c.set_markup("<span foreground='#34d399'><b>●</b></span> Servis: aktif");
            } else {
                let txt = if svc_s.is_empty() { "bilinmiyor".to_string() } else { svc_s };
                status_service_c.set_markup(&format!(
                    "<span foreground='#f87171'><b>●</b></span> Servis: {}",
                    gtk4::glib::markup_escape_text(&txt)
                ));
            }
            let p = find_config_path();
            let exists = p.exists();
            let color = if exists { "#34d399" } else { "#f87171" };
            status_config_c.set_markup(&format!(
                "<span foreground='{}'><b>●</b></span> Config: {}",
                color,
                gtk4::glib::markup_escape_text(&p.display().to_string())
            ));
            update_kde();

            let sd = status_daemon_c.clone();
            let sv = status_devices_c.clone();
            let dpc = device_pick.clone();
            let guard = pick_guard.clone();
            spawn_daemon_cmd("status".into(), Duration::from_secs(2), move |res| {
                match res {
                    Ok(r) => match serde_json::from_str::<serde_json::Value>(&r) {
                        Ok(v) => {
                            let active = v.get("active_profile").and_then(|x| x.as_str()).unwrap_or("");
                            let app = v.get("current_app").and_then(|x| x.as_str()).unwrap_or("");
                            let raw_on = v.get("use_raw_input").and_then(|x| x.as_bool()).unwrap_or(true);
                            let uptime = v.get("uptime_ms").and_then(|x| x.as_u64()).unwrap_or(0);
                            sd.set_markup(&format!(
                                "<span foreground='#34d399'><b>●</b></span> Daemon: aktif (profil: {}, odak: {}, raw_input: {}, çalışma: {}s)",
                                gtk4::glib::markup_escape_text(active),
                                gtk4::glib::markup_escape_text(if app.is_empty() { "-" } else { app }),
                                if raw_on { "açık" } else { "kapalı" },
                                uptime / 1000
                            ));
                            let devs = v.get("devices").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            if devs.is_empty() {
                                sv.set_markup("<span foreground='#f59e0b'><b>●</b></span> Yakalanan cihaz: yok");
                            } else {
                                let mut text = String::new();
                                for (i, d) in devs.iter().enumerate() {
                                    if i > 0 { text.push('\n'); }
                                    let name = d.get("name").and_then(|x| x.as_str()).unwrap_or("?");
                                    let prof = d.get("profile").and_then(|x| x.as_str()).unwrap_or("");
                                    let path = d.get("path").and_then(|x| x.as_str()).unwrap_or("");
                                    let dpi = d.get("dpi").and_then(|x| x.as_i64()).unwrap_or(0);
                                    let poll = d.get("real_polling_rate").and_then(|x| x.as_u64()).unwrap_or(0);
                                    let batt = d.get("detected_battery").and_then(|x| x.as_i64()).unwrap_or(-1);
                                    text.push_str(&format!("• {name} [{prof}] {path} — {dpi} dpi"));
                                    if poll > 0 { text.push_str(&format!(", {poll} Hz")); }
                                    if (0..=100).contains(&batt) { text.push_str(&format!(", pil %{batt}")); }
                                    if let Some(g) = d.get("telem_gain").and_then(|x| x.as_f64()) {
                                        let ini = d.get("telem_in_ips").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                        let outi = d.get("telem_out_ips").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                        text.push_str(&format!("\n   hız: {ini:.1} → {outi:.1} IPS (x{g:.2})"));
                                    }
                                    if let Some(p50) = d.get("lat_p50_us").and_then(|x| x.as_f64()) {
                                        let p95 = d.get("lat_p95_us").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                        text.push_str(&format!("\n   gecikme: p50 {p50:.1} µs, p95 {p95:.1} µs"));
                                    }
                                }
                                sv.set_markup(&format!(
                                    "<span foreground='#34d399'><b>●</b></span> Yakalanan cihazlar ({}):\n{}",
                                    devs.len(),
                                    gtk4::glib::markup_escape_text(&text)
                                ));
                                let prev = dpc.active_id().map(|s| s.to_string()).unwrap_or_default();
                                guard.set(true);
                                dpc.remove_all();
                                dpc.append(Some(""), "Cihaz seç…");
                                let mut found = prev.is_empty();
                                for d in &devs {
                                    let id = d.get("device_id").and_then(|x| x.as_str()).unwrap_or("");
                                    if id.is_empty() { continue; }
                                    let name = d.get("name").and_then(|x| x.as_str()).unwrap_or("?");
                                    dpc.append(Some(id), &format!("{name} — {id}"));
                                    if id == prev { found = true; }
                                }
                                if found {
                                    dpc.set_active_id(Some(&prev));
                                } else {
                                    dpc.set_active_id(Some(""));
                                }
                                guard.set(false);
                            }
                        }
                        Err(e) => sd.set_markup(&format!(
                            "<span foreground='#f87171'><b>●</b></span> Daemon: geçersiz durum yanıtı ({})",
                            gtk4::glib::markup_escape_text(&e.to_string())
                        )),
                    },
                    Err(e) => {
                        sd.set_markup(&format!(
                            "<span foreground='#f87171'><b>●</b></span> Daemon: ulaşılamıyor ({})",
                            gtk4::glib::markup_escape_text(&e)
                        ));
                        sv.set_markup("<span foreground='#f87171'><b>●</b></span> Yakalanan cihaz: yok (daemon kapalı)");
                    }
                }
            });
        })
    };
    {
        let rs = refresh_status.clone();
        btn_refresh_status.connect_clicked(move |_| rs());
    }
    refresh_status();

    {
        let out = hidpp_out.clone();
        let st = status.clone();
        btn_latency.connect_clicked(move |_| {
            let out2 = out.clone();
            let st2 = st.clone();
            spawn_daemon_cmd("latency".into(), Duration::from_secs(3), move |res| {
                match res {
                    Ok(r) => {
                        out2.set_text(&format!("Gecikme istatistikleri (histogramlar sıfırlandı):\n{r}"));
                        st2.set_text("Gecikme istatistikleri alındı ve histogramlar sıfırlandı.");
                    }
                    Err(e) => st2.set_text(&format!("Gecikme hatası: {e}")),
                }
            });
        });
    }

    {
        let status_c2 = status.clone();
        let refresh_c2 = refresh_status.clone();
        btn_install_service.connect_clicked(move |_| {
            let status_c3 = status_c2.clone();
            let refresh_c3 = refresh_c2.clone();
            status_c2.set_text("Servis kurulumu istendi (pkexec). Şifreyi onaylayın…");
            spawn_worker_to_gtk(move || {
                // Never copy a user-writable binary from $HOME into /usr/bin
                // as root.  The service must point at the root-owned binaries
                // installed by scripts/install.sh; if they are missing or
                // tampered with, refuse and tell the user how to install.
                for bin in ["/usr/bin/rawaccel-daemon-rust", "/usr/bin/rawaccel-cli-rust"] {
                    if let Err(e) = safe_root_binary(bin) {
                        return format!(
                            "Servis kurulamadı: {e}. Önce rust-port/scripts/install.sh ile root kurulumunu çalıştırın."
                        );
                    }
                }
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let dir = std::env::temp_dir().join(format!(
                    "rawaccel-service-{}-{stamp}",
                    std::process::id()
                ));
                {
                    use std::os::unix::fs::DirBuilderExt;
                    let mut b = std::fs::DirBuilder::new();
                    b.mode(0o700);
                    if let Err(e) = b.create(&dir) {
                        return format!("Servis kurulumu: geçici klasör oluşturulamadı: {e}");
                    }
                }
                let unit_tmp = dir.join("rawaccel-rust.service");
                let cfg_tmp = dir.join("settings.json");
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    use std::io::Write as _;
                    match std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&unit_tmp)
                    {
                        Ok(mut f) => {
                            if let Err(e) = f.write_all(HARDENED_SERVICE_UNIT.as_bytes()) {
                                let _ = std::fs::remove_dir_all(&dir);
                                return format!("Servis kurulumu: geçici unit yazılamadı: {e}");
                            }
                        }
                        Err(e) => {
                            let _ = std::fs::remove_dir_all(&dir);
                            return format!("Servis kurulumu: geçici unit yazılamadı: {e}");
                        }
                    }
                }
                // If /etc/rawaccel/settings.json is missing, seed it from the
                // user's existing config (data only, installed root:root 0644)
                // or from the built-in default.
                let user_cfg = [
                    std::env::var("XDG_CONFIG_HOME")
                        .ok()
                        .filter(|s| !s.is_empty())
                        .map(|d| std::path::PathBuf::from(d).join("rawaccel/settings.json")),
                    std::env::var("HOME")
                        .ok()
                        .filter(|s| !s.is_empty())
                        .map(|h| std::path::PathBuf::from(h).join(".config/rawaccel/settings.json")),
                ]
                .into_iter()
                .flatten()
                .find(|p| p.is_file());
                let cfg_ok = match user_cfg {
                    Some(src) => std::fs::copy(&src, &cfg_tmp).is_ok(),
                    None => save_config(&AppConfig::default(), &cfg_tmp).is_ok(),
                };
                if !cfg_ok {
                    let _ = std::fs::remove_dir_all(&dir);
                    return "Servis kurulumu: başlangıç config dosyası hazırlanamadı.".to_string();
                }
                let script = r#"set -e
install -Dm644 -- "$1" /usr/lib/systemd/system/rawaccel-rust.service
mkdir -p /etc/rawaccel
if [ ! -f /etc/rawaccel/settings.json ]; then
    install -Dm644 -o root -g root -- "$2" /etc/rawaccel/settings.json
fi
chown root:root /etc/rawaccel /etc/rawaccel/settings.json 2>/dev/null || true
chmod 0755 /etc/rawaccel 2>/dev/null || true
chmod 0644 /etc/rawaccel/settings.json 2>/dev/null || true
systemctl daemon-reload
systemctl enable --now rawaccel-rust.service
TARGET_USER=""
if [ -n "${PKEXEC_UID:-}" ]; then
    TARGET_USER="$(getent passwd "$PKEXEC_UID" | cut -d: -f1)"
fi
if [ -n "$TARGET_USER" ] && [ "$TARGET_USER" != root ] && id "$TARGET_USER" >/dev/null 2>&1; then
    if ! id -nG "$TARGET_USER" | tr ' ' '\n' | grep -qx input; then
        usermod -aG input "$TARGET_USER" >/dev/null 2>&1 || true
        echo "NOTE: '$TARGET_USER' input grubuna eklendi."
    fi
    echo "NOTE: GUI/CLI'nin input grubuyla erişebilmesi için oturumu kapatıp yeniden açın."
fi
"#;
                let out = std::process::Command::new("pkexec")
                    .arg("/bin/sh").arg("-c").arg(script).arg("rawaccel-service-install")
                    .arg(&unit_tmp).arg(&cfg_tmp)
                    .output();
                let _ = std::fs::remove_dir_all(&dir);
                match out {
                    Ok(o) if o.status.success() => {
                        let mut t = "Servis kuruldu ve başlatıldı (rawaccel-rust.service).".to_string();
                        let extra = String::from_utf8_lossy(&o.stdout);
                        if !extra.trim().is_empty() {
                            t.push(' ');
                            t.push_str(extra.trim());
                        }
                        t
                    }
                    Ok(o) => {
                        let mut t = String::new();
                        t.push_str(&String::from_utf8_lossy(&o.stdout));
                        t.push_str(&String::from_utf8_lossy(&o.stderr));
                        format!("Servis kurulumu başarısız: {}", t.trim())
                    }
                    Err(e) => format!("pkexec çalıştırılamadı: {e}"),
                }
            }, move |msg| {
                status_c3.set_text(&msg);
                refresh_c3();
            });
        });
    }

    fn refresh_combo(combo: &ComboBoxText, cfg: &AppConfig) {
        combo.remove_all();
        for p in &cfg.profiles { combo.append_text(&p.name); }
        if let Some((i, _)) = cfg.profiles.iter().enumerate().find(|(_, p)| p.name == cfg.active_profile) {
            combo.set_active(Some(i as u32));
        } else { combo.set_active(Some(0)); }
    }

    fn load_selected_into_ui(cfg: &AppConfig, combo: &ComboBoxText, raw_passthrough: &CheckButton, mode_combo: &ComboBoxText, output_dpi: &SpinButton, rotation: &SpinButton, snap: &SpinButton, accel: &SpinButton, exponent: &SpinButton, scale: &SpinButton, power_exp: &SpinButton, limit: &SpinButton, cap_x: &SpinButton, cap_y: &SpinButton, offset: &SpinButton, output_offset: &SpinButton, gain: &CheckButton, speed_min: &SpinButton, speed_max: &SpinButton, device_match_entry: &gtk4::Entry, match_app_entry: &gtk4::Entry) {
        let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| cfg.active_profile.clone());
        if let Some(p) = cfg.profiles.iter().find(|p| p.name == name).or_else(|| cfg.active_profile()) {
            raw_passthrough.set_active(p.prof.raw_passthrough);
            let m = mode_to_str(p.prof.accel_x.mode);
            mode_combo.set_active_id(Some(m));
            output_dpi.set_value(p.prof.output_dpi);
            rotation.set_value(p.prof.degrees_rotation);
            snap.set_value(p.prof.degrees_snap);
            accel.set_value(p.prof.accel_x.acceleration);
            exponent.set_value(p.prof.accel_x.exponent_classic);
            scale.set_value(p.prof.accel_x.scale);
            power_exp.set_value(p.prof.accel_x.exponent_power);
            limit.set_value(p.prof.accel_x.limit);
            cap_x.set_value(p.prof.accel_x.cap.x);
            cap_y.set_value(p.prof.accel_x.cap.y);
            offset.set_value(p.prof.accel_x.input_offset);
            output_offset.set_value(p.prof.accel_x.output_offset);
            gain.set_active(p.prof.accel_x.gain);
            speed_min.set_value(p.prof.speed_min);
            speed_max.set_value(p.prof.speed_max);
            device_match_entry.set_text(&p.device_id);
            match_app_entry.set_text(&p.match_app);
        }
    }

    let update_mode_visibility = {
        let classic_box = classic_box.clone();
        let power_box = power_box.clone();
        let adv_box = adv_box.clone();
        let mode_combo = mode_combo.clone();
        move || {
            let m = mode_combo.active_id().map(|s| s.to_string()).unwrap_or_else(|| "noaccel".into());
            classic_box.set_visible(m == "classic");
            power_box.set_visible(m == "power");
            adv_box.set_visible(matches!(m.as_str(), "natural" | "jump" | "synchronous" | "lookup"));
        }
    };

    refresh_combo(&profile_combo, &cfg.borrow());
    load_selected_into_ui(&cfg.borrow(), &profile_combo, &raw_passthrough, &mode_combo, &output_dpi, &rotation, &snap, &accel, &exponent, &scale, &power_exp, &limit, &cap_x, &cap_y, &offset, &output_offset, &gain, &speed_min, &speed_max, &device_match_entry, &match_app_entry);
    {
        let c = cfg.borrow();
        let name = profile_combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
        if let Some(p) = c.profiles.iter().find(|p| p.name == name).or_else(|| c.active_profile()) {
            decay_rate.set_value(p.prof.accel_x.decay_rate);
            gamma.set_value(p.prof.accel_x.gamma);
            motivity.set_value(p.prof.accel_x.motivity);
            smooth.set_value(p.prof.accel_x.smooth);
            sync_speed.set_value(p.prof.accel_x.sync_speed);
            y_accel.set_value(p.prof.accel_y.acceleration);
            y_exponent.set_value(p.prof.accel_y.exponent_classic);
            y_scale.set_value(p.prof.accel_y.scale);
            y_power_exp.set_value(p.prof.accel_y.exponent_power);
            y_limit.set_value(p.prof.accel_y.limit);
            y_cap_x.set_value(p.prof.accel_y.cap.x);
            y_cap_y.set_value(p.prof.accel_y.cap.y);
            y_offset.set_value(p.prof.accel_y.input_offset);
            y_output_offset.set_value(p.prof.accel_y.output_offset);
            let same = accel_axes_equal(&p.prof.accel_x, &p.prof.accel_y);
            y_same.set_active(same);
            y_box.set_visible(!same);
        }
    }
    update_mode_visibility();
    {
        let y_box_c = y_box.clone();
        let y_same_c = y_same.clone();
        y_same.connect_toggled(move |c| { y_box_c.set_visible(!c.is_active()); });
        y_box.set_visible(!y_same_c.is_active());
    }

    {
        let cfg_c = cfg.clone();
        let combo = profile_combo.clone();
        let raw_passthrough = raw_passthrough.clone(); let mode_combo = mode_combo.clone(); let output_dpi = output_dpi.clone(); let rotation = rotation.clone(); let snap = snap.clone();
        let accel = accel.clone(); let exponent = exponent.clone(); let scale = scale.clone(); let power_exp = power_exp.clone(); let limit = limit.clone(); let cap_x_c = cap_x.clone(); let cap_y_c = cap_y.clone(); let offset = offset.clone(); let output_offset = output_offset.clone(); let gain = gain.clone(); let speed_min = speed_min.clone(); let speed_max = speed_max.clone();
        let decay_rate_c = decay_rate.clone(); let gamma_c = gamma.clone(); let motivity_c = motivity.clone(); let smooth_c = smooth.clone(); let sync_speed_c = sync_speed.clone();
        let y_accel_c = y_accel.clone(); let y_exponent_c = y_exponent.clone(); let y_scale_c = y_scale.clone(); let y_power_exp_c = y_power_exp.clone(); let y_limit_c = y_limit.clone(); let y_cap_x_c = y_cap_x.clone(); let y_cap_y_c = y_cap_y.clone(); let y_offset_c = y_offset.clone(); let y_output_offset_c = y_output_offset.clone(); let y_same_c2 = y_same.clone(); let y_box_c2 = y_box.clone();
        let classic_box2 = classic_box.clone(); let power_box2 = power_box.clone(); let adv_box2 = adv_box.clone(); let mode_combo2 = mode_combo.clone();
        let device_match_entry_combo = device_match_entry.clone();
        let match_app_entry_combo = match_app_entry.clone();
        profile_combo.connect_changed(move |_| {
            let c = cfg_c.borrow();
            load_selected_into_ui(&c, &combo, &raw_passthrough, &mode_combo, &output_dpi, &rotation, &snap, &accel, &exponent, &scale, &power_exp, &limit, &cap_x_c, &cap_y_c, &offset, &output_offset, &gain, &speed_min, &speed_max, &device_match_entry_combo, &match_app_entry_combo);
            let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
            if let Some(p) = c.profiles.iter().find(|p| p.name == name).or_else(|| c.active_profile()) {
                decay_rate_c.set_value(p.prof.accel_x.decay_rate);
                gamma_c.set_value(p.prof.accel_x.gamma);
                motivity_c.set_value(p.prof.accel_x.motivity);
                smooth_c.set_value(p.prof.accel_x.smooth);
                sync_speed_c.set_value(p.prof.accel_x.sync_speed);
                y_accel_c.set_value(p.prof.accel_y.acceleration);
                y_exponent_c.set_value(p.prof.accel_y.exponent_classic);
                y_scale_c.set_value(p.prof.accel_y.scale);
                y_power_exp_c.set_value(p.prof.accel_y.exponent_power);
                y_limit_c.set_value(p.prof.accel_y.limit);
                y_cap_x_c.set_value(p.prof.accel_y.cap.x);
                y_cap_y_c.set_value(p.prof.accel_y.cap.y);
                y_offset_c.set_value(p.prof.accel_y.input_offset);
                y_output_offset_c.set_value(p.prof.accel_y.output_offset);
                let same = accel_axes_equal(&p.prof.accel_x, &p.prof.accel_y);
                y_same_c2.set_active(same);
                y_box_c2.set_visible(!same);
            }
            let m = mode_combo2.active_id().map(|s| s.to_string()).unwrap_or_else(|| "noaccel".into());
            classic_box2.set_visible(m == "classic");
            power_box2.set_visible(m == "power");
            adv_box2.set_visible(matches!(m.as_str(), "natural" | "jump" | "synchronous"));
        });
    }

    {
        let classic_box2 = classic_box.clone(); let power_box2 = power_box.clone(); let adv_box2 = adv_box.clone();
        mode_combo.connect_changed(move |mc| {
            let m = mc.active_id().map(|s| s.to_string()).unwrap_or_else(|| "noaccel".into());
            classic_box2.set_visible(m == "classic");
            power_box2.set_visible(m == "power");
            adv_box2.set_visible(matches!(m.as_str(), "natural" | "jump" | "synchronous"));
        });
    }

    {
        let cfg_c = cfg.clone();
        let combo = profile_combo.clone();
        let status_c = status.clone();
        let path_c = path.clone();
        let load_err_c = load_error.clone();
        let mtime_c = loaded_mtime.clone();
        btn_reload.connect_clicked(move |_| {
            match load_config(&path_c) {
                Ok(newcfg) => {
                    *cfg_c.borrow_mut() = newcfg;
                    *load_err_c.borrow_mut() = None;
                    *mtime_c.borrow_mut() = std::fs::metadata(&path_c).ok().and_then(|m| m.modified().ok());
                    combo.set_active(None);
                    let c = cfg_c.borrow();
                    refresh_combo(&combo, &c);
                    drop(c);
                    status_c.set_text("Config yüklendi.");
                }
                Err(e) => {
                    let msg = format!("Config okunamadı ({}): {e}", path_c.display());
                    *load_err_c.borrow_mut() = Some(msg.clone());
                    status_c.set_text(&format!("Yükleme hatası: {e}"));
                }
            }
        });
    }

    let apply_ui_to_cfg = |c: &mut AppConfig, combo: &ComboBoxText, raw_passthrough: &CheckButton, mode_combo: &ComboBoxText, output_dpi: &SpinButton, rotation: &SpinButton, snap: &SpinButton, accel: &SpinButton, exponent: &SpinButton, scale: &SpinButton, power_exp: &SpinButton, limit: &SpinButton, cap_x: &SpinButton, cap_y: &SpinButton, offset: &SpinButton, output_offset: &SpinButton, gain: &CheckButton, speed_min: &SpinButton, speed_max: &SpinButton, device_match_entry: &gtk4::Entry, decay_rate: &SpinButton, gamma: &SpinButton, motivity: &SpinButton, smooth: &SpinButton, sync_speed: &SpinButton, y_same: &CheckButton, y_accel: &SpinButton, y_exponent: &SpinButton, y_scale: &SpinButton, y_power_exp: &SpinButton, y_limit: &SpinButton, y_cap_x: &SpinButton, y_cap_y: &SpinButton, y_offset: &SpinButton, y_output_offset: &SpinButton, match_app_entry: &gtk4::Entry| {
        let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
        c.active_profile = name.clone();
        if let Some(p) = c.profiles.iter_mut().find(|p| p.name == name) {
            p.prof.raw_passthrough = raw_passthrough.is_active();
            let m = mode_combo.active_id().map(|s| s.to_string()).unwrap_or_else(|| "noaccel".into());
            let mode = parse_mode_str(&m).unwrap_or(AccelMode::Noaccel);
            p.prof.accel_x.mode = mode;
            p.prof.output_dpi = output_dpi.value();
            p.prof.degrees_rotation = rotation.value();
            p.prof.degrees_snap = snap.value();
            // Apply X
            {
                let a = &mut p.prof.accel_x;
                a.acceleration = accel.value();
                a.exponent_classic = exponent.value();
                a.scale = scale.value();
                a.exponent_power = power_exp.value();
                a.limit = limit.value();
                a.cap.x = cap_x.value();
                a.cap.y = cap_y.value();
                a.input_offset = offset.value();
                a.output_offset = output_offset.value();
                a.gain = gain.is_active();
                a.decay_rate = decay_rate.value();
                a.gamma = gamma.value();
                a.motivity = motivity.value();
                a.smooth = smooth.value();
                a.sync_speed = sync_speed.value();
                a.mode = mode;
            }
            if y_same.is_active() {
                p.prof.accel_y = p.prof.accel_x.clone();
            } else {
                let a = &mut p.prof.accel_y;
                a.acceleration = y_accel.value();
                a.exponent_classic = y_exponent.value();
                a.scale = y_scale.value();
                a.exponent_power = y_power_exp.value();
                a.limit = y_limit.value();
                a.cap.x = y_cap_x.value();
                a.cap.y = y_cap_y.value();
                a.input_offset = y_offset.value();
                a.output_offset = y_output_offset.value();
                // Keep Y's existing gain/decay_rate/gamma/motivity/smooth/
                // sync_speed values.  These controls exist only for X; copying
                // them here silently destroyed asymmetric profiles imported
                // from JSON/CLI on the first save.
                a.mode = mode;
            }
            p.prof.speed_min = speed_min.value();
            p.prof.speed_max = speed_max.value();
            p.device_id = device_match_entry.text().trim().to_string();
            p.match_app = match_app_entry.text().trim().to_string();
            p.sanitize();
        }
    };

    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone(); let path_c = path.clone();
        let raw_passthrough = raw_passthrough.clone(); let mode_combo = mode_combo.clone(); let output_dpi = output_dpi.clone(); let rotation = rotation.clone(); let snap = snap.clone();
        let accel = accel.clone(); let exponent = exponent.clone(); let scale = scale.clone(); let power_exp = power_exp.clone(); let limit = limit.clone(); let cap_x_s = cap_x.clone(); let cap_y_s = cap_y.clone(); let offset = offset.clone(); let output_offset = output_offset.clone(); let gain = gain.clone(); let speed_min = speed_min.clone(); let speed_max = speed_max.clone();
        let device_match_entry_save = device_match_entry.clone();
        let match_app_entry_save = match_app_entry.clone();
        let load_err_save = load_error.clone();
        let mtime_save = loaded_mtime.clone();
        let decay_rate_s = decay_rate.clone(); let gamma_s = gamma.clone(); let motivity_s = motivity.clone(); let smooth_s = smooth.clone(); let sync_speed_s = sync_speed.clone(); let y_same_s = y_same.clone();
        let y_accel_s = y_accel.clone(); let y_exponent_s = y_exponent.clone(); let y_scale_s = y_scale.clone(); let y_power_exp_s = y_power_exp.clone(); let y_limit_s = y_limit.clone(); let y_cap_x_s = y_cap_x.clone(); let y_cap_y_s = y_cap_y.clone(); let y_offset_s = y_offset.clone(); let y_output_offset_s = y_output_offset.clone();
        btn_save.connect_clicked(move |_| {
            if let Some(err) = load_err_save.borrow().as_ref() {
                status_c.set_text(&format!("❌ Kaydedilmedi: config yükleme hatası çözülmedi ({err}). Önce Yükle'ye basın."));
                return;
            }
            let snapshot = {
                let mut c = cfg_c.borrow_mut();
                apply_ui_to_cfg(&mut c, &combo, &raw_passthrough, &mode_combo, &output_dpi, &rotation, &snap, &accel, &exponent, &scale, &power_exp, &limit, &cap_x_s, &cap_y_s, &offset, &output_offset, &gain, &speed_min, &speed_max, &device_match_entry_save, &decay_rate_s, &gamma_s, &motivity_s, &smooth_s, &sync_speed_s, &y_same_s, &y_accel_s, &y_exponent_s, &y_scale_s, &y_power_exp_s, &y_limit_s, &y_cap_x_s, &y_cap_y_s, &y_offset_s, &y_output_offset_s, &match_app_entry_save);
                match stale_config_check(&path_c, &mtime_save) {
                    Err(msg) => { drop(c); status_c.set_text(&format!("❌ {msg}")); return; }
                    Ok(()) => {}
                }
                c.clone()
            };
            status_c.set_text("Kaydediliyor…");
            let status_w = status_c.clone();
            let path_work = path_c.clone();
            let path_cb = path_c.clone();
            let mtime_cb = mtime_save.clone();
            spawn_worker_to_gtk(
                move || match save_config_secure(&snapshot, &path_work) {
                    Ok(msg) => format!("OK:{msg}"),
                    Err(e) => format!("ERR:{e}"),
                },
                move |res| {
                    if let Some(msg) = res.strip_prefix("OK:") {
                        *mtime_cb.borrow_mut() = std::fs::metadata(&path_cb).ok().and_then(|m| m.modified().ok());
                        status_w.set_text(&format!("✅ {msg}"));
                    } else if let Some(e) = res.strip_prefix("ERR:") {
                        status_w.set_text(&format!("❌ Kaydetme hatası: {e}"));
                    } else {
                        status_w.set_text(&format!("❌ Kaydetme hatası: {res}"));
                    }
                },
            );
        });
    }

    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone(); let path_c = path.clone();
        let raw_passthrough = raw_passthrough.clone(); let mode_combo = mode_combo.clone(); let output_dpi = output_dpi.clone(); let rotation = rotation.clone(); let snap = snap.clone();
        let accel = accel.clone(); let exponent = exponent.clone(); let scale = scale.clone(); let power_exp = power_exp.clone(); let limit = limit.clone(); let cap_x_a = cap_x.clone(); let cap_y_a = cap_y.clone(); let offset = offset.clone(); let output_offset = output_offset.clone(); let gain = gain.clone(); let speed_min = speed_min.clone(); let speed_max = speed_max.clone();
        let device_match_entry_apply = device_match_entry.clone();
        let match_app_entry_apply = match_app_entry.clone();
        let load_err_apply = load_error.clone();
        let mtime_apply = loaded_mtime.clone();
        let decay_rate_a = decay_rate.clone(); let gamma_a = gamma.clone(); let motivity_a = motivity.clone(); let smooth_a = smooth.clone(); let sync_speed_a = sync_speed.clone(); let y_same_a = y_same.clone();
        let y_accel_a = y_accel.clone(); let y_exponent_a = y_exponent.clone(); let y_scale_a = y_scale.clone(); let y_power_exp_a = y_power_exp.clone(); let y_limit_a = y_limit.clone(); let y_cap_x_a = y_cap_x.clone(); let y_cap_y_a = y_cap_y.clone(); let y_offset_a = y_offset.clone(); let y_output_offset_a = y_output_offset.clone();
        btn_apply.connect_clicked(move |_| {
            if let Some(err) = load_err_apply.borrow().as_ref() {
                status_c.set_text(&format!("❌ Uygulanmadı: config yükleme hatası çözülmedi ({err}). Önce Yükle'ye basın."));
                return;
            }
            let snapshot = {
                let mut c = cfg_c.borrow_mut();
                apply_ui_to_cfg(&mut c, &combo, &raw_passthrough, &mode_combo, &output_dpi, &rotation, &snap, &accel, &exponent, &scale, &power_exp, &limit, &cap_x_a, &cap_y_a, &offset, &output_offset, &gain, &speed_min, &speed_max, &device_match_entry_apply, &decay_rate_a, &gamma_a, &motivity_a, &smooth_a, &sync_speed_a, &y_same_a, &y_accel_a, &y_exponent_a, &y_scale_a, &y_power_exp_a, &y_limit_a, &y_cap_x_a, &y_cap_y_a, &y_offset_a, &y_output_offset_a, &match_app_entry_apply);
                match stale_config_check(&path_c, &mtime_apply) {
                    Err(msg) => { drop(c); status_c.set_text(&format!("❌ {msg}")); return; }
                    Ok(()) => {}
                }
                c.clone()
            };
            status_c.set_text("Uygulanıyor…");
            let status_w = status_c.clone();
            let path_work = path_c.clone();
            let path_cb = path_c.clone();
            let mtime_cb = mtime_apply.clone();
            spawn_worker_to_gtk(
                move || match save_config_secure(&snapshot, &path_work) {
                    Ok(msg) => format!("OK:{msg}"),
                    Err(e) => format!("ERR:{e}"),
                },
                move |res| {
                    if let Some(msg) = res.strip_prefix("OK:") {
                        *mtime_cb.borrow_mut() = std::fs::metadata(&path_cb).ok().and_then(|m| m.modified().ok());
                        status_w.set_text(&format!("✅ {msg}"));
                    } else if let Some(e) = res.strip_prefix("ERR:") {
                        status_w.set_text(&format!("❌ Kaydetme hatası: {e}"));
                    } else {
                        status_w.set_text(&format!("❌ Kaydetme hatası: {res}"));
                    }
                },
            );
        });
    }

    {
        let status_c = status.clone(); let path_c = path.clone();
        btn_start_daemon.connect_clicked(move |_| {
            let path = path_c.clone();
            let status_w = status_c.clone();
            status_c.set_text("Daemon başlatma istendi (pkexec)…");
            spawn_worker_to_gtk(move || {
                let daemon_bin = "/usr/bin/rawaccel-daemon-rust";
                if let Err(e) = safe_root_binary(daemon_bin) {
                    return format!(
                        "Daemon başlatılamadı: {e}. Önce rust-port/scripts/install.sh ile root kurulumunu yapın."
                    );
                }
                match std::process::Command::new("pkexec")
                    .arg(daemon_bin)
                    .arg(&path)
                    .spawn()
                {
                    Ok(_) => "Daemon başlatma istendi (pkexec). Şifre penceresi çıkabilir.".to_string(),
                    Err(e) => format!("pkexec çalıştırılamadı: {e}"),
                }
            }, move |msg| status_w.set_text(&msg));
        });
    }

    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone();
        let preset_combo_c = preset_combo.clone();
        btn_new_preset.connect_clicked(move |_| {
            let base = preset_combo_c
                .active_id()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "natural".to_string());
            {
                let mut c = cfg_c.borrow_mut();
                let mut name = base.clone();
                let mut i = 1;
                while c.profiles.iter().any(|p| p.name == name) { i += 1; name = format!("{base}-{i}"); }
                if let Some(mut dp) = presets::make_preset(&base) {
                    dp.name = name.clone(); dp.prof.name = name.clone(); c.profiles.push(dp); c.active_profile = name.clone();
                    refresh_combo(&combo, &c);
                    status_c.set_text(&format!("'{base}' preset'i '{name}' olarak eklendi (kaydetmeyi unutma)."));
                    return;
                }
            }
            status_c.set_text(&format!("Bilinmeyen preset: {base}"));
        });
    }
    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone();
        btn_copy_profile.connect_clicked(move |_| {
            let mut c = cfg_c.borrow_mut();
            let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
            if let Some(p) = c.profiles.iter().find(|p| p.name == name).cloned() {
                let mut n = format!("{}-copy", p.name);
                let mut i = 1;
                while c.profiles.iter().any(|x| x.name == n) { i += 1; n = format!("{}-copy{}", p.name, i); }
                let mut np = p;
                np.name = n.clone();
                np.prof.name = n.clone();
                c.profiles.push(np);
                c.active_profile = n;
                refresh_combo(&combo, &c);
                status_c.set_text("Profil kopyalandı.");
            }
        });
    }
    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone();
        btn_delete_profile.connect_clicked(move |_| {
            let mut c = cfg_c.borrow_mut();
            if c.profiles.len() <= 1 { status_c.set_text("❌ Son profil silinemez."); return; }
            let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
            if let Some(pos) = c.profiles.iter().position(|p| p.name == name) {
                c.profiles.remove(pos);
                c.active_profile = c.profiles.first().map(|p| p.name.clone()).unwrap_or_else(|| "default".into());
                refresh_combo(&combo, &c);
                status_c.set_text("Profil silindi.");
            }
        });
    }
    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone();
        let name_entry = profile_name_entry.clone();
        btn_rename_profile.connect_clicked(move |_| {
            let new_name = name_entry.text().to_string().trim().to_string();
            if new_name.is_empty() { status_c.set_text("❌ Yeni profil adı boş."); return; }
            let mut c = cfg_c.borrow_mut();
            let old = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
            if c.profiles.iter().any(|p| p.name == new_name && p.name != old) { status_c.set_text("❌ Bu isim zaten var."); return; }
            if let Some(p) = c.profiles.iter_mut().find(|p| p.name == old) {
                p.name = new_name.clone();
                p.prof.name = new_name.clone();
                if c.active_profile == old { c.active_profile = new_name.clone(); }
                refresh_combo(&combo, &c);
                status_c.set_text("Profil adı değiştirildi.");
            }
        });
    }

    {
        let status_c = status.clone();
        btn_daemon_ping.connect_clicked(move |_| {
            let status_cb = status_c.clone();
            spawn_daemon_cmd("ping".into(), Duration::from_secs(2), move |res| {
                match res {
                    Ok(r) => status_cb.set_text(&format!("Daemon: {r}")),
                    Err(e) => status_cb.set_text(&format!("Daemon hata: {e}")),
                }
            });
        });
    }
    {
        let cfg_c = cfg.clone();
        let combo = profile_combo.clone();
        let status_c = status.clone();
        let lut_path_c = lut_path.clone();
        btn_lut_export.connect_clicked(move |_| {
            let path = lut_path_c.text().to_string();
            if path.trim().is_empty() { status_c.set_text("❌ LUT dosya yolu boş."); return; }
            let c = cfg_c.borrow();
            let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
            if let Some(p) = c.profiles.iter().find(|p| p.name == name) {
                let len = p.prof.accel_x.length.max(0) as usize;
                let data = &p.prof.accel_x.data[..len.min(p.prof.accel_x.data.len())];
                let obj = serde_json::json!({"length": len.min(rawaccel_core::config::LUT_RAW_DATA_CAPACITY), "data": data});
                match serde_json::to_string_pretty(&obj) {
                    Ok(txt) => match std::fs::write(path.trim(), txt) {
                        Ok(_) => status_c.set_text("✅ LUT dışa aktarıldı."),
                        Err(e) => status_c.set_text(&format!("❌ LUT yazma hatası: {e}")),
                    },
                    Err(e) => status_c.set_text(&format!("❌ LUT JSON hatası: {e}")),
                }
            } else {
                status_c.set_text("❌ Profil bulunamadı.");
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let combo = profile_combo.clone();
        let status_c = status.clone();
        let lut_path_c = lut_path.clone();
        btn_lut_load.connect_clicked(move |_| {
            let path = lut_path_c.text().to_string();
            if path.trim().is_empty() { status_c.set_text("❌ LUT dosya yolu boş."); return; }
            match std::fs::read_to_string(path.trim()) {
                Ok(txt) => {
                    // Accept either {"data":[...], "length":N} or raw array [x1,y1,...]
                    let parsed: Result<serde_json::Value, _> = serde_json::from_str(&txt);
                    match parsed {
                        Ok(v) => match parse_lut_json(&v) {
                            Ok((data, len)) => {
                                let mut c = cfg_c.borrow_mut();
                                let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
                                if let Some(p) = c.profiles.iter_mut().find(|p| p.name == name) {
                                    p.prof.accel_x.data = data.clone();
                                    p.prof.accel_x.length = len;
                                    p.prof.accel_y.data = data;
                                    p.prof.accel_y.length = len;
                                    status_c.set_text("✅ LUT yüklendi (profile kaydetmeyi unutma).");
                                } else {
                                    status_c.set_text("❌ Profil bulunamadı.");
                                }
                            }
                            Err(e) => status_c.set_text(&format!("❌ LUT verisi geçersiz: {e}")),
                        },
                        Err(e) => status_c.set_text(&format!("❌ LUT JSON parse hatası: {e}")),
                    }
                }
                Err(e) => status_c.set_text(&format!("❌ LUT dosyası okunamadı: {e}")),
            }
        });
    }
    {
        let out = hidpp_out.clone();
        let rc = rate_combo.clone();
        let he = hidraw_combo.clone();
        btn_hidpp.connect_clicked(move |_| {
            let out_cb = out.clone();
            let rc_cb = rc.clone();
            let he_cb = he.clone();
            spawn_daemon_cmd("hidpp-status".into(), Duration::from_secs(20), move |res| {
                match res {
                    Ok(r) => {
                        let path = he_cb.active_id().map(|s| s.to_string()).unwrap_or_default();
                        update_rate_combo_from_status(&rc_cb, &path, &r);
                        out_cb.set_text(&r);
                    }
                    Err(e) => out_cb.set_text(&format!("Hata: {e}")),
                }
            });
        });
    }
    {
        let status_c = status.clone();
        let he = hidraw_combo.clone();
        let ds = dpi_spin.clone();
        btn_set_dpi.connect_clicked(move |_| {
            let path = he.active_id().map(|s| s.to_string()).unwrap_or_else(|| "/dev/hidraw0".into());
            let dpi = ds.value() as u16;
            let status_cb = status_c.clone();
            spawn_daemon_cmd(format!("set-dpi {path} {dpi}"), Duration::from_secs(20), move |res| {
                match res {
                    Ok(r) => status_cb.set_text(&format!("DPI: {r}")),
                    Err(e) => status_cb.set_text(&format!("DPI hata: {e}")),
                }
            });
        });
    }
    {
        let status_c = status.clone();
        let he = hidraw_combo.clone();
        let rc = rate_combo.clone();
        btn_set_rate.connect_clicked(move |_| {
            let path = he.active_id().map(|s| s.to_string()).unwrap_or_else(|| "/dev/hidraw0".into());
            let hz = rc.active_id().and_then(|s| s.parse::<u32>().ok()).unwrap_or(1000);
            let status_cb = status_c.clone();
            spawn_daemon_cmd(format!("set-rate-hz {path} {hz}"), Duration::from_secs(20), move |res| {
                match res {
                    Ok(r) => status_cb.set_text(&format!("Rate {hz} Hz: {r}")),
                    Err(e) => status_cb.set_text(&format!("Rate hata: {e}")),
                }
            });
        });
    }
    {
        let out = hidpp_out.clone();
        let he = hidraw_combo.clone();
        btn_battery.connect_clicked(move |_| {
            let path = he.active_id().map(|s| s.to_string()).unwrap_or_else(|| "/dev/hidraw0".into());
            let out_cb = out.clone();
            spawn_daemon_cmd(format!("battery {path}"), Duration::from_secs(20), move |res| {
                match res {
                    Ok(r) => out_cb.set_text(&format!("Battery: {r}")),
                    Err(e) => out_cb.set_text(&format!("Battery hata: {e}")),
                }
            });
        });
    }
    {
        let hc = hidraw_combo.clone();
        let status_c = status.clone();
        btn_scan.connect_clicked(move |_| {
            scan_hidraw_devices(hc.clone(), status_c.clone());
        });
    }

    {
        let raw_passthrough_c = raw_passthrough.clone();
        let mode_combo_c = mode_combo.clone();
        let output_dpi_c = output_dpi.clone();
        let accel_c = accel.clone();
        let exponent_c = exponent.clone();
        let scale_c = scale.clone();
        let power_exp_c = power_exp.clone();
        let limit_c = limit.clone();
        let offset_c = offset.clone();
        let output_offset_c = output_offset.clone();
        let gain_c = gain.clone();
        drawing.set_draw_func(move |area, cr, _w, _h| {
            let width = area.content_width() as f64;
            let height = area.content_height() as f64;
            if width < 80.0 || height < 80.0 { return; }

            // Surface matching the card, then a rounded dark chart panel.
            let _ = cr.set_source_rgb(0.102, 0.118, 0.153);
            let _ = cr.paint();
            let radius = 10.0_f64;
            let (w, h) = (width, height);
            cr.new_sub_path();
            cr.arc(w - radius, radius, radius, -std::f64::consts::FRAC_PI_2, 0.0);
            cr.arc(w - radius, h - radius, radius, 0.0, std::f64::consts::FRAC_PI_2);
            cr.arc(radius, h - radius, radius, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
            cr.arc(radius, radius, radius, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
            cr.close_path();
            let _ = cr.set_source_rgb(0.055, 0.067, 0.086);
            let _ = cr.fill_preserve();
            let _ = cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
            cr.set_line_width(1.0);
            let _ = cr.stroke();

            let mut prof = rawaccel_core::config::Profile::default();
            prof.raw_passthrough = raw_passthrough_c.is_active();
            let m = mode_combo_c.active_id().map(|s| s.to_string()).unwrap_or_else(|| "noaccel".into());
            let mode = parse_mode_str(&m).unwrap_or(rawaccel_core::config::AccelMode::Noaccel);
            prof.accel_x.mode = mode; prof.accel_y.mode = mode;
            prof.output_dpi = output_dpi_c.value();
            for a in [&mut prof.accel_x, &mut prof.accel_y] {
                a.mode = mode;
                a.acceleration = accel_c.value();
                a.exponent_classic = exponent_c.value();
                a.scale = scale_c.value();
                a.exponent_power = power_exp_c.value();
                a.limit = limit_c.value();
                a.cap.y = limit_c.value();
                a.input_offset = offset_c.value();
                a.output_offset = output_offset_c.value();
                a.gain = gain_c.is_active();
            }
            prof.sanitize();
            let mut modif = rawaccel_core::accel::Modifier::new(&prof);

            let max_in = 100.0_f64;
            let mut max_gain = 1.0_f64;
            let mut pts: Vec<(f64, f64)> = Vec::new();
            for i in 1..=200 {
                let x = (i as f64) * max_in / 200.0;
                let o = if prof.raw_passthrough {
                    rawaccel_core::math::Vec2d::new(x, 0.0)
                } else {
                    modif.modify(rawaccel_core::math::Vec2d::new(x, 0.0), 8.0)
                };
                let gainv = if x.abs() > 0.0001 { (o.x / x).abs() } else { 1.0 };
                if gainv.is_finite() && gainv > max_gain { max_gain = gainv; }
                pts.push((x, if gainv.is_finite() { gainv } else { 1.0 }));
            }
            let mut data_max_gain = max_gain;
            if data_max_gain < 1.0 { data_max_gain = 1.0; }
            let y_max = ((data_max_gain * 1.15 * 2.0).ceil() / 2.0).max(1.5);

            let left = 54.0_f64;
            let right = (w - 16.0).max(left + 10.0);
            let top = 38.0_f64;
            let bottom = (h - 38.0).max(top + 10.0);
            let plot_w = right - left;
            let plot_h = bottom - top;
            let gain_to_y = |g: f64| bottom - (g / y_max).clamp(0.0, 1.0) * plot_h;

            cr.select_font_face("Sans", gtk4::cairo::FontSlant::Normal, gtk4::cairo::FontWeight::Normal);
            cr.set_font_size(10.5);

            // Horizontal grid + gain labels
            let y_steps = 4;
            for k in 0..=y_steps {
                let frac = k as f64 / y_steps as f64;
                let gy = bottom - frac * plot_h;
                let _ = cr.set_source_rgba(1.0, 1.0, 1.0, if k == 0 { 0.18 } else { 0.065 });
                cr.set_line_width(1.0);
                cr.move_to(left, gy);
                cr.line_to(right, gy);
                let _ = cr.stroke();
                let label = format!("{:.1}x", frac * y_max);
                if let Ok(ext) = cr.text_extents(&label) {
                    let _ = cr.set_source_rgba(0.58, 0.64, 0.73, 0.9);
                    cr.move_to(left - 8.0 - ext.width(), gy + ext.height() / 2.0);
                    let _ = cr.show_text(&label);
                }
            }

            // Vertical grid + speed labels
            for k in 0..=4 {
                let frac = k as f64 / 4.0;
                let gx = left + frac * plot_w;
                let _ = cr.set_source_rgba(1.0, 1.0, 1.0, 0.045);
                cr.set_line_width(1.0);
                cr.move_to(gx, top);
                cr.line_to(gx, bottom);
                let _ = cr.stroke();
                let label = format!("{:.0}", frac * max_in);
                if let Ok(ext) = cr.text_extents(&label) {
                    let _ = cr.set_source_rgba(0.58, 0.64, 0.73, 0.85);
                    cr.move_to(gx - ext.width() / 2.0, bottom + 18.0);
                    let _ = cr.show_text(&label);
                }
            }

            // 1.0x reference line
            let _ = cr.save();
            let _ = cr.set_dash(&[4.0, 4.0], 0.0);
            let _ = cr.set_source_rgba(0.65, 0.72, 0.85, 0.35);
            cr.set_line_width(1.0);
            cr.move_to(left, gain_to_y(1.0));
            cr.line_to(right, gain_to_y(1.0));
            let _ = cr.stroke();
            let _ = cr.set_dash(&[], 0.0);
            let _ = cr.restore();

            // Soft fill under the curve
            if !pts.is_empty() {
                cr.move_to(left, bottom);
                for (x, g) in &pts {
                    let px = left + (x / max_in) * plot_w;
                    cr.line_to(px, gain_to_y(*g));
                }
                cr.line_to(right, bottom);
                cr.close_path();
                let _ = cr.set_source_rgba(0.30, 0.62, 1.0, 0.13);
                let _ = cr.fill();
            }

            // Curve
            let _ = cr.set_source_rgb(0.36, 0.68, 1.0);
            cr.set_line_width(2.5);
            cr.set_line_join(gtk4::cairo::LineJoin::Round);
            cr.set_line_cap(gtk4::cairo::LineCap::Round);
            for (idx, (x, g)) in pts.iter().enumerate() {
                let px = left + (x / max_in) * plot_w;
                let py = gain_to_y(*g);
                if idx == 0 { cr.move_to(px, py); } else { cr.line_to(px, py); }
            }
            let _ = cr.stroke();

            // Header + axis captions
            cr.select_font_face("Sans", gtk4::cairo::FontSlant::Normal, gtk4::cairo::FontWeight::Bold);
            cr.set_font_size(12.0);
            let _ = cr.set_source_rgba(0.88, 0.92, 0.98, 0.95);
            cr.move_to(left, 23.0);
            let _ = cr.show_text(&format!("Maks. kazanç: {:.2}x  ·  mod: {}", data_max_gain, m));

            cr.select_font_face("Sans", gtk4::cairo::FontSlant::Normal, gtk4::cairo::FontWeight::Normal);
            cr.set_font_size(10.0);
            let _ = cr.set_source_rgba(0.58, 0.64, 0.73, 0.8);
            let xlabel = "Hız (IPS)";
            if let Ok(ext) = cr.text_extents(xlabel) {
                cr.move_to(right - ext.width(), h - 10.0);
                let _ = cr.show_text(xlabel);
            }
        });
    }

    // ── Config export/import ────────────────────────────────────────────────
    {
        let cfg_c = cfg.clone();
        let path_c = io_path.clone();
        let status_c = status.clone();
        btn_export_cfg.connect_clicked(move |_| {
            let out_path = path_c.text().trim().to_string();
            if out_path.is_empty() {
                status_c.set_text("❌ Dışa aktarma dosya yolu boş.");
                return;
            }
            let c = cfg_c.borrow();
            match rawaccel_core::config::app_config_to_json(&c) {
                Ok(json) => match std::fs::write(&out_path, json) {
                    Ok(()) => status_c.set_text(&format!("✅ Config dışa aktarıldı: {out_path}")),
                    Err(e) => status_c.set_text(&format!("❌ Dışa aktarma hatası: {e}")),
                },
                Err(e) => status_c.set_text(&format!("❌ JSON hatası: {e}")),
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let path_c = io_path.clone();
        let combo = profile_combo.clone();
        let status_c = status.clone();
        btn_import_cfg.connect_clicked(move |_| {
            let in_path = path_c.text().trim().to_string();
            if in_path.is_empty() {
                status_c.set_text("❌ İçe aktarma dosya yolu boş.");
                return;
            }
            match std::fs::read_to_string(&in_path) {
                Ok(text) => {
                    let mut c = cfg_c.borrow_mut();
                    match import_profiles_from_text(&mut c, &text) {
                        Ok(n) => {
                            // Never clear load_error here: importing into the
                            // in-memory fallback config must not unlock saving
                            // over a corrupt/unreadable file on disk.
                            combo.set_active(None);
                            refresh_combo(&combo, &c);
                            status_c.set_text(&format!(
                                "✅ {n} profil içe aktarıldı (kaydetmeyi unutma)."
                            ));
                        }
                        Err(e) => status_c.set_text(&format!("❌ İçe aktarma hatası: {e}")),
                    }
                }
                Err(e) => status_c.set_text(&format!("❌ Dosya okunamadı: {e}")),
            }
        });
    }
    // ── HID++ LOD ───────────────────────────────────────────────────────────
    {
        let he = hidraw_combo.clone();
        let lc = lod_combo.clone();
        let out = hidpp_out.clone();
        let status_c = status.clone();
        btn_set_lod.connect_clicked(move |_| {
            let path = he.active_id().map(|s| s.to_string()).unwrap_or_else(|| "/dev/hidraw0".into());
            let lod = lc.active_id().map(|s| s.to_string()).unwrap_or_else(|| "medium".into());
            let out_c = out.clone();
            let st_c = status_c.clone();
            spawn_daemon_cmd(format!("hidpp-set-lod {path} {lod}"), Duration::from_secs(5), move |res| {
                match res {
                    Ok(r) if r.trim() == "ok" => {
                        out_c.set_text(&format!("LOD '{lod}' uygulandı ({path})."));
                        st_c.set_text(&format!("LOD '{lod}': {path}"));
                    }
                    Ok(r) => {
                        out_c.set_text(&format!("LOD yanıtı: {r}"));
                        st_c.set_text(&format!("LOD: {r}"));
                    }
                    Err(e) => {
                        out_c.set_text(&format!("LOD hata: {e}"));
                        st_c.set_text(&format!("LOD hata: {e}"));
                    }
                }
            });
        });
    }

    // redraw on changes
    {
        let redraw = {
            let drawing = drawing.clone();
            Rc::new(move || drawing.queue_draw())
        };
        // connect common controls
        for sp in [&output_dpi,&rotation,&snap,&accel,&exponent,&scale,&power_exp,&limit,&offset,&output_offset,&speed_min,&speed_max] {
            let r = redraw.clone();
            sp.connect_value_changed(move |_| (r)());
        }
        let r = redraw.clone(); mode_combo.connect_changed(move |_| (r)());
        let r = redraw.clone(); raw_passthrough.connect_toggled(move |_| (r)());
        let r = redraw.clone(); profile_combo.connect_changed(move |_| (r)());
    }

    // Auto-select the usable HID++ endpoint on startup so the DPI/rate/LOD
    // controls do not default to /dev/hidraw0 (often an unrelated device).
    scan_hidraw_devices(hidraw_combo.clone(), status.clone());
    window.present();
}