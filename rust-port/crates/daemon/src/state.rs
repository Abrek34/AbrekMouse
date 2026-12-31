use crate::latency::LatencySnapshot;
use anyhow::Result;
use rawaccel_core::config::{
    load_config, save_config, AppConfig, DeviceConfig, DeviceProfile, Profile,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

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
    pub latency: LatencySnapshot,
    pub telemetry: TelemetrySnapshot,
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
        if self.latency.count > 0 {
            o.insert("lat_samples".into(), json!(self.latency.count));
            o.insert("lat_avg_us".into(), json!(round3(self.latency.avg_us())));
            o.insert(
                "lat_p50_us".into(),
                json!(round3(self.latency.percentile(50.0))),
            );
            o.insert(
                "lat_p95_us".into(),
                json!(round3(self.latency.percentile(95.0))),
            );
            o.insert(
                "lat_p99_us".into(),
                json!(round3(self.latency.percentile(99.0))),
            );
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
        }
    }

    pub fn install_config(&mut self, cfg: AppConfig, mtime: Option<SystemTime>) {
        self.cfg = cfg;
        self.mtime = mtime;
        self.config_generation = self.config_generation.wrapping_add(1);
    }

    pub fn set_active_app(&mut self, app: String) {
        if self.current_app != app {
            self.current_app = app;
            self.app_generation = self.app_generation.wrapping_add(1);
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
                    o.insert(
                        "lat_p50_us".into(),
                        json!(round3(d.latency.percentile(50.0))),
                    );
                    o.insert(
                        "lat_p95_us".into(),
                        json!(round3(d.latency.percentile(95.0))),
                    );
                    o.insert(
                        "lat_p99_us".into(),
                        json!(round3(d.latency.percentile(99.0))),
                    );
                    o.insert("lat_max_us".into(), json!(round3(d.latency.max_us)));
                    o.insert("lat_over".into(), json!(d.latency.over));
                }
                Value::Object(o)
            })
            .collect();
        json!({ "devices": arr, "reset_requested": true }).to_string()
    }

    /// Install a config loaded from the shared config path.
    pub fn reload_from_disk(&mut self) -> Result<()> {
        let mtime = std::fs::metadata(&self.config_path)
            .and_then(|m| m.modified())
            .ok();
        let cfg = load_config(&self.config_path)?;
        self.install_config(cfg, mtime);
        Ok(())
    }

    /// Validate + sanitize + atomically persist a pushed JSON config, then
    /// install it into the live shared state.
    pub fn push_config_json(&mut self, text: &str) -> Result<()> {
        let mut cfg = rawaccel_core::config::app_config_from_json(text)?;
        // app_config_from_json already sanitized + migrated; persist the same
        // canonical form and reload it to guarantee what runs is what is on disk.
        save_config(&cfg, &self.config_path)?;
        cfg = load_config(&self.config_path)?;
        let mtime = std::fs::metadata(&self.config_path)
            .and_then(|m| m.modified())
            .ok();
        self.install_config(cfg, mtime);
        Ok(())
    }

    pub fn set_active_profile(&mut self, name: &str) -> Result<()> {
        if !self.cfg.profiles.iter().any(|p| p.name == name) {
            anyhow::bail!("profile not found: {name}");
        }
        let mut cfg = self.cfg.clone();
        cfg.active_profile = name.to_string();
        save_config(&cfg, &self.config_path)?;
        let cfg = load_config(&self.config_path)?;
        let mtime = std::fs::metadata(&self.config_path)
            .and_then(|m| m.modified())
            .ok();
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
    }
}
