use crate::latency::LatencySummary;
use anyhow::{Context, Result};
use rawaccel_core::config::{
    load_config, save_config, AppConfig, DeviceConfig, DeviceProfile, Profile,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Instant, SystemTime};

#[cfg(target_os = "linux")]
use std::os::fd::RawFd;

/// Cross-thread wakeup primitive for the motion loop.
///
/// IPC/config workers mutate `Shared` under its short mutex, then ring this
/// eventfd.  The motion loop registers the fd in epoll, so it no longer needs
/// to acquire `Shared`'s mutex on every device wakeup just to poll generation
/// counters.
pub struct Waker {
    #[cfg(target_os = "linux")]
    fd: RawFd,
}

impl Waker {
    pub fn new() -> Result<Arc<Self>> {
        #[cfg(target_os = "linux")]
        {
            let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
            if fd < 0 {
                return Err(std::io::Error::last_os_error()).context("eventfd for daemon wakeups");
            }
            Ok(Arc::new(Self { fd }))
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(Arc::new(Self {}))
        }
    }

    #[cfg(target_os = "linux")]
    pub fn fd(&self) -> RawFd {
        self.fd
    }

    /// Signal the motion loop.  Safe to call from any thread and
    /// async-signal-safe on Linux; never blocks (already-readable counter
    /// saturation simply coalesces).
    pub fn wake(&self) {
        #[cfg(target_os = "linux")]
        unsafe {
            let v: u64 = 1;
            let _ = libc::write(
                self.fd,
                &v as *const u64 as *const libc::c_void,
                std::mem::size_of::<u64>(),
            );
        }
    }

    /// Consume pending wakeups (nonblocking).
    pub fn drain(&self) {
        #[cfg(target_os = "linux")]
        loop {
            let mut buf: u64 = 0;
            let n = unsafe {
                libc::read(
                    self.fd,
                    &mut buf as *mut u64 as *mut libc::c_void,
                    std::mem::size_of::<u64>(),
                )
            };
            if n != std::mem::size_of::<u64>() as isize {
                break;
            }
        }
    }
}

impl Drop for Waker {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        unsafe {
            if self.fd >= 0 {
                libc::close(self.fd);
            }
        }
    }
}

/// Latest published telemetry sample for one physical device.
#[derive(Debug, Clone, Default)]
pub struct TelemetrySnapshot {
    pub speed_ips: f64,
    pub out_ips: f64,
    pub gain: f64,
    pub dx: f64,
    pub dy: f64,
    pub wall_ms: f64,
    pub samples: u64,
}

impl TelemetrySnapshot {
    pub fn has_sample(&self) -> bool {
        self.samples > 0
    }
}

#[derive(Debug, Clone)]
pub struct DeviceSnapshot {
    pub name: String,
    pub path: String,
    pub device_id: String,
    pub profile: String,
    pub raw_passthrough: bool,
    pub dpi: i32,
    pub poll_rate: i32,
    pub detected_dpi: i32,
    pub detected_polling_rate: i32,
    pub real_polling_rate: u32,
    pub detected_battery: i32,
    pub latency: LatencySummary,
    pub telemetry: TelemetrySnapshot,
    pub emit_transient_errors: u64,
    pub emit_dropped_reports: u64,
    pub emit_pending_bytes: u32,
}

impl DeviceSnapshot {
    pub fn to_json(&self) -> Value {
        let mut o = serde_json::Map::new();
        o.insert("name".into(), json!(self.name));
        o.insert("path".into(), json!(self.path));
        o.insert("device_id".into(), json!(self.device_id));
        o.insert("profile".into(), json!(self.profile));
        o.insert("raw_passthrough".into(), json!(self.raw_passthrough));
        o.insert("dpi".into(), json!(self.dpi));
        o.insert("poll_rate".into(), json!(self.poll_rate));
        o.insert("detected_dpi".into(), json!(self.detected_dpi));
        o.insert(
            "detected_polling_rate".into(),
            json!(self.detected_polling_rate),
        );
        o.insert("real_polling_rate".into(), json!(self.real_polling_rate));
        o.insert("detected_battery".into(), json!(self.detected_battery));
        o.insert(
            "emit_transient_errors".into(),
            json!(self.emit_transient_errors),
        );
        o.insert("emit_dropped_reports".into(), json!(self.emit_dropped_reports));
        o.insert("emit_pending_bytes".into(), json!(self.emit_pending_bytes));
        if self.latency.count > 0 {
            o.insert("lat_samples".into(), json!(self.latency.count));
            o.insert("lat_avg_us".into(), json!(round3(self.latency.avg_us())));
            o.insert("lat_p50_us".into(), json!(round3(self.latency.p50_us)));
            o.insert("lat_p95_us".into(), json!(round3(self.latency.p95_us)));
            o.insert("lat_p99_us".into(), json!(round3(self.latency.p99_us)));
            o.insert("lat_max_us".into(), json!(round3(self.latency.max_us)));
        }
        if self.telemetry.has_sample() {
            o.insert(
                "telem_in_ips".into(),
                json!(round3(self.telemetry.speed_ips)),
            );
            o.insert(
                "telem_out_ips".into(),
                json!(round3(self.telemetry.out_ips)),
            );
            o.insert("telem_gain".into(), json!(round3(self.telemetry.gain)));
            o.insert("telem_dx".into(), json!(round3(self.telemetry.dx)));
            o.insert("telem_dy".into(), json!(round3(self.telemetry.dy)));
            o.insert(
                "telem_wall_ms".into(),
                json!(round3(self.telemetry.wall_ms)),
            );
            o.insert("telem_samples".into(), json!(self.telemetry.samples));
        }
        Value::Object(o)
    }
}

fn round3(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    (v * 1000.0).round() / 1000.0
}

/// Shared daemon state between the motion loop and IPC workers.
pub struct Shared {
    pub config_path: PathBuf,
    pub cfg: AppConfig,
    /// Bumped whenever cfg is replaced (reload, push, active profile change).
    pub config_generation: u64,
    /// Bumped when the focused application changes.
    pub app_generation: u64,
    pub current_app: String,
    pub mtime: Option<SystemTime>,
    pub devices: Vec<DeviceSnapshot>,
    pub running: bool,
    pub started: Instant,
    /// Bumped by the IPC `latency` command; the loop resets histograms.
    pub latency_reset_generation: u64,
    /// Longest observed motion-loop housekeeping slice since the last latency
    /// reset, and the most recent slice (microseconds).  Published in status.
    pub loop_stall_max_us: u64,
    pub loop_stall_last_us: u64,
}

impl Shared {
    pub fn new(config_path: PathBuf, cfg: AppConfig, mtime: Option<SystemTime>) -> Self {
        Self {
            config_path,
            cfg,
            config_generation: 1,
            app_generation: 1,
            current_app: String::new(),
            mtime,
            devices: Vec::new(),
            running: false,
            started: Instant::now(),
            latency_reset_generation: 0,
            loop_stall_max_us: 0,
            loop_stall_last_us: 0,
        }
    }

    pub fn install_config(&mut self, cfg: AppConfig, mtime: Option<SystemTime>) {
        self.cfg = cfg;
        self.mtime = mtime;
        self.config_generation = self.config_generation.wrapping_add(1);
    }

    /// Returns `true` when the focused application actually changed.
    pub fn set_active_app(&mut self, app: String) -> bool {
        if self.current_app != app {
            self.current_app = app;
            self.app_generation = self.app_generation.wrapping_add(1);
            true
        } else {
            false
        }
    }

    pub fn status_json(&self) -> String {
        let mut o = serde_json::Map::new();
        o.insert("running".into(), json!(self.running));
        o.insert(
            "config".into(),
            json!(self.config_path.to_string_lossy().to_string()),
        );
        o.insert("active_profile".into(), json!(self.cfg.active_profile));
        o.insert("current_app".into(), json!(self.current_app));
        o.insert("use_raw_input".into(), json!(self.cfg.use_raw_input));
        o.insert("profile_count".into(), json!(self.cfg.profiles.len()));
        o.insert("version".into(), json!(self.cfg.version));
        o.insert(
            "uptime_ms".into(),
            json!(self.started.elapsed().as_millis() as u64),
        );
        o.insert("loop_stall_max_us".into(), json!(self.loop_stall_max_us));
        o.insert("loop_stall_last_us".into(), json!(self.loop_stall_last_us));
        o.insert(
            "devices".into(),
            Value::Array(self.devices.iter().map(|d| d.to_json()).collect()),
        );
        Value::Object(o).to_string()
    }

    pub fn latency_json(&self) -> String {
        let arr: Vec<Value> = self
            .devices
            .iter()
            .map(|d| {
                let mut o = serde_json::Map::new();
                o.insert("name".into(), json!(d.name));
                o.insert("path".into(), json!(d.path));
                o.insert("device_id".into(), json!(d.device_id));
                o.insert("profile".into(), json!(d.profile));
                o.insert("raw_passthrough".into(), json!(d.raw_passthrough));
                o.insert("lat_samples".into(), json!(d.latency.count));
                if d.latency.count > 0 {
                    o.insert("lat_min_us".into(), json!(round3(d.latency.min_us)));
                    o.insert("lat_avg_us".into(), json!(round3(d.latency.avg_us())));
                    o.insert("lat_p50_us".into(), json!(round3(d.latency.p50_us)));
                    o.insert("lat_p95_us".into(), json!(round3(d.latency.p95_us)));
                    o.insert("lat_p99_us".into(), json!(round3(d.latency.p99_us)));
                    o.insert("lat_max_us".into(), json!(round3(d.latency.max_us)));
                    o.insert("lat_over".into(), json!(d.latency.over));
                }
                Value::Object(o)
            })
            .collect();
        json!({ "devices": arr, "reset_requested": true }).to_string()
    }
}

/// Daemon state shared between the motion loop and IPC/config threads.
///
/// Lock ordering: config file I/O is serialised by `io` and performed with
/// `shared` **unlocked**; `shared` is then taken only for the in-memory swap.
/// The motion loop never takes `io`, so a slow `fsync` (GUI save/apply,
/// `set_config`, `set_active_profile`, reload) cannot stall input handling.
pub struct DaemonState {
    shared: Mutex<Shared>,
    io: Mutex<()>,
    waker: Arc<Waker>,
}

impl DaemonState {
    pub fn new(
        config_path: PathBuf,
        cfg: AppConfig,
        mtime: Option<SystemTime>,
    ) -> Result<Arc<Self>> {
        let waker = Waker::new()?;
        Ok(Arc::new(Self {
            shared: Mutex::new(Shared::new(config_path, cfg, mtime)),
            io: Mutex::new(()),
            waker,
        }))
    }

    pub fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn waker(&self) -> &Arc<Waker> {
        &self.waker
    }

    /// Swap in a new in-memory config and wake the motion loop.
    pub fn install_config(&self, cfg: AppConfig, mtime: Option<SystemTime>) {
        {
            let mut s = self.lock();
            s.install_config(cfg, mtime);
        }
        self.waker.wake();
    }

    pub fn status_json(&self) -> String {
        self.lock().status_json()
    }

    /// Snapshot latency JSON, request a histogram reset, and wake the loop.
    pub fn take_latency_json(&self) -> String {
        let snap = {
            let mut s = self.lock();
            let snap = s.latency_json();
            s.latency_reset_generation = s.latency_reset_generation.wrapping_add(1);
            snap
        };
        self.waker.wake();
        snap
    }

    pub fn set_active_app(&self, app: String) {
        let changed = self.lock().set_active_app(app);
        if changed {
            self.waker.wake();
        }
    }

    fn metadata_mtime(path: &std::path::Path) -> Option<SystemTime> {
        std::fs::metadata(path).and_then(|m| m.modified()).ok()
    }

    /// Load the shared config path from disk and install it.  Disk I/O runs
    /// under the `io` serialisation lock only; `shared` is held just for the
    /// final swap and the motion loop is woken via eventfd.
    pub fn reload_from_disk(&self) -> Result<()> {
        let _io = self.io.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.lock().config_path.clone();
        let mtime = Self::metadata_mtime(&path);
        let cfg = load_config(&path)?;
        self.install_config(cfg, mtime);
        Ok(())
    }

    /// Validate + sanitize + atomically persist a pushed JSON config, then
    /// install it into the live shared state.
    pub fn push_config_json(&self, text: &str) -> Result<()> {
        // Parsing/sanitising is pure CPU work; do it before taking the I/O
        // serialisation lock so a slow/rubbish payload cannot block disk ops.
        let mut cfg = rawaccel_core::config::app_config_from_json(text)?;
        let _io = self.io.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.lock().config_path.clone();
        // app_config_from_json already sanitized + migrated; persist the same
        // canonical form and reload it to guarantee what runs is what is on disk.
        save_config(&cfg, &path)?;
        cfg = load_config(&path)?;
        let mtime = Self::metadata_mtime(&path);
        self.install_config(cfg, mtime);
        Ok(())
    }

    pub fn set_active_profile(&self, name: &str) -> Result<()> {
        let _io = self.io.lock().unwrap_or_else(|e| e.into_inner());
        let (mut cfg, path) = {
            let s = self.lock();
            if !s.cfg.profiles.iter().any(|p| p.name == name) {
                anyhow::bail!("profile not found: {name}");
            }
            (s.cfg.clone(), s.config_path.clone())
        };
        cfg.active_profile = name.to_string();
        save_config(&cfg, &path)?;
        let cfg = load_config(&path)?;
        let mtime = Self::metadata_mtime(&path);
        self.install_config(cfg, mtime);
        Ok(())
    }
}

/// ASCII case-insensitive substring test matching the C++ port helper.
pub fn ascii_icontains(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h: Vec<u8> = haystack.bytes().map(|b| b.to_ascii_lowercase()).collect();
    let n: Vec<u8> = needle.bytes().map(|b| b.to_ascii_lowercase()).collect();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w == n.as_slice())
}

/// A profile with a non-empty `match_app` applies only while the focused app
/// matches.  An unreported focus (empty string) only satisfies unscoped
/// profiles; it must never leak an app-scoped profile into the generic passes.
pub fn profile_matches_app(p: &DeviceProfile, app: &str) -> bool {
    if p.match_app.is_empty() {
        return true;
    }
    if app.is_empty() {
        return false;
    }
    ascii_icontains(app, &p.match_app)
}

/// Exact C++ `find_profile` preference order, with the app gate applied in
/// every pass:
///   1. exact `device_id` match
///   2. empty `device_id` catch-all
///   3. `active_profile`
///   4. first app-eligible profile
pub fn find_profile<'a>(
    cfg: &'a AppConfig,
    dev_id: &str,
    app: &str,
) -> Option<&'a DeviceProfile> {
    if !dev_id.is_empty() {
        if let Some(p) = cfg
            .profiles
            .iter()
            .find(|p| !p.device_id.is_empty() && p.device_id == dev_id && profile_matches_app(p, app))
        {
            return Some(p);
        }
    }
    if let Some(p) = cfg
        .profiles
        .iter()
        .find(|p| p.device_id.is_empty() && profile_matches_app(p, app))
    {
        return Some(p);
    }
    if let Some(p) = cfg.profiles.iter().find(|p| {
        p.name == cfg.active_profile && profile_matches_app(p, app)
    }) {
        return Some(p);
    }
    cfg.profiles.iter().find(|p| profile_matches_app(p, app))
}

/// Identity fallback when no configured profile applies to a device (for
/// example, focus moved away from the only app-scoped profile).  Mirrors C++
/// `neutral_profile_for`: default noaccel profile with the device's current
/// DPI/rate preserved, so no acceleration is applied.
pub fn neutral_profile(dev_cfg: &DeviceConfig) -> DeviceProfile {
    let mut dc = dev_cfg.clone();
    dc.sanitize();
    DeviceProfile {
        device_id: String::new(),
        name: "<neutral>".to_string(),
        dev_cfg: dc,
        prof: Profile::default(),
        match_app: String::new(),
    }
}

/// Sanitize an app identifier reported over IPC: printable bytes only, trimmed,
/// bounded to 128 bytes on a UTF-8 boundary.
pub fn sanitize_app_class(raw: &str) -> String {
    let filtered: String = raw
        .chars()
        .filter(|c| {
            let cp = *c as u32;
            cp >= 0x20 && cp != 0x7f && !c.is_control()
        })
        .collect();
    let trimmed = filtered.trim();
    if trimmed.len() <= 128 {
        return trimmed.to_string();
    }
    let mut end = 128;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dp(name: &str, device_id: &str, match_app: &str) -> DeviceProfile {
        let mut p = DeviceProfile::default();
        p.name = name.into();
        p.prof.name = name.into();
        p.device_id = device_id.into();
        p.match_app = match_app.into();
        p
    }

    fn cfg(profiles: Vec<DeviceProfile>, active: &str) -> AppConfig {
        AppConfig {
            profiles,
            active_profile: active.into(),
            use_raw_input: true,
            version: "1.2.12-rust".into(),
        }
    }

    #[test]
    fn profile_preference_order_and_app_gate() {
        // Within each pass the first app-eligible profile wins (exact C++
        // `find_profile` order).  More specific profiles are listed first.
        let c = cfg(
            vec![
                dp("dev-cs2", "usb:1", "cs2"),
                dp("dev", "usb:1", ""),
                dp("all-cs2", "", "cs2"),
                dp("active", "", ""),
                dp("first", "", ""),
            ],
            "active",
        );
        assert_eq!(find_profile(&c, "usb:1", "").unwrap().name, "dev");
        assert_eq!(find_profile(&c, "usb:1", "cs2.exe").unwrap().name, "dev-cs2");
        assert_eq!(find_profile(&c, "usb:1", "CS2").unwrap().name, "dev-cs2");
        assert_eq!(find_profile(&c, "usb:2", "cs2").unwrap().name, "all-cs2");
        assert_eq!(find_profile(&c, "usb:2", "firefox").unwrap().name, "active");
        // App-scoped active profile is not forced on a non-matching app;
        // pass 3 (`active_profile`) applies only when the profile is eligible
        // for the current app and no earlier pass matched.
        let c2 = cfg(vec![dp("active", "usb:9", "cs2")], "active");
        assert_eq!(find_profile(&c2, "x", "cs2").unwrap().name, "active");
        assert!(find_profile(&c2, "x", "firefox").is_none());
        // Empty device id never matches pass 1 and falls through to pass 2.
        assert_eq!(find_profile(&c, "", "").unwrap().name, "active");
    }

    #[test]
    fn app_gate_never_leaks_scoped_profiles() {
        let c = cfg(
            vec![
                dp("dev-cs2", "d1", "cs2"),
                dp("all-cs2", "", "cs2"),
                dp("active-cs2", "", "cs2"),
            ],
            "active-cs2",
        );
        assert!(find_profile(&c, "d1", "").is_none());
        assert!(find_profile(&c, "d1", "firefox").is_none());
        assert_eq!(find_profile(&c, "d1", "cs2").unwrap().name, "dev-cs2");
    }

    #[test]
    fn sanitize_app_strips_controls_and_bounds() {
        assert_eq!(sanitize_app_class("  cs2.exe\n"), "cs2.exe");
        assert_eq!(sanitize_app_class("a\u{7}b"), "ab");
        let long = "x".repeat(200);
        assert_eq!(sanitize_app_class(&long).len(), 128);
    }

    #[test]
    fn status_json_contains_devices_and_fields() {
        let s = Shared::new(PathBuf::from("/tmp/x"), AppConfig::default(), None);
        let v: Value = serde_json::from_str(&s.status_json()).unwrap();
        assert_eq!(v["running"], false);
        assert_eq!(v["active_profile"], "default");
        assert_eq!(v["devices"].as_array().unwrap().len(), 0);
        assert_eq!(v["loop_stall_max_us"], 0);
        assert_eq!(v["loop_stall_last_us"], 0);
    }

    #[cfg(target_os = "linux")]
    fn waker_readable(waker: &Waker) -> bool {
        let mut pfd = libc::pollfd {
            fd: waker.fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        unsafe { libc::poll(&mut pfd, 1, 0) > 0 && (pfd.revents & libc::POLLIN) != 0 }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn daemon_state_mutations_wake_the_motion_loop() {
        let state = DaemonState::new(
            PathBuf::from("/tmp/rawaccel-state-wake.json"),
            AppConfig::default(),
            None,
        )
        .unwrap();
        let waker = state.waker();
        waker.drain();
        assert!(!waker_readable(waker));

        state.install_config(AppConfig::default(), None);
        assert_eq!(state.lock().config_generation, 2);
        assert!(waker_readable(waker));
        waker.drain();
        assert!(!waker_readable(waker));

        state.set_active_app("cs2".into());
        assert_eq!(state.lock().app_generation, 2);
        assert_eq!(state.lock().current_app, "cs2");
        assert!(waker_readable(waker));
        waker.drain();

        // Setting the same app again is a no-op: no generation bump, no wake.
        state.set_active_app("cs2".into());
        assert_eq!(state.lock().app_generation, 2);
        assert!(!waker_readable(waker));

        let snap = state.take_latency_json();
        let v: Value = serde_json::from_str(&snap).unwrap();
        assert_eq!(v["reset_requested"], true);
        assert_eq!(state.lock().latency_reset_generation, 1);
        assert!(waker_readable(waker));
        waker.drain();
        assert!(!waker_readable(waker));
    }

    #[test]
    fn pushed_config_round_trips_through_disk_and_wakes() {
        let path = std::env::temp_dir().join(format!(
            "rawaccel-state-push-{}-{}.json",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_file(&path);
        let state = DaemonState::new(path.clone(), AppConfig::default(), None).unwrap();
        let mut cfg = AppConfig::default();
        cfg.active_profile = "default".into();
        let text = rawaccel_core::config::app_config_to_json(&cfg).unwrap();
        state.push_config_json(&text).unwrap();
        assert!(path.exists());
        assert_eq!(state.lock().config_generation, 2);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("json.bak"));
    }
}
