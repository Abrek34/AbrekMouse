use crate::math::Vec2d;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub const RAWACCEL_VERSION: &str = "1.2.12-rust";
pub const DEFAULT_CONFIG_PATH: &str = "/etc/rawaccel/settings.json";
pub const POLL_RATE_MIN: i32 = 125;
pub const POLL_RATE_MAX: i32 = 8000;
pub const DEFAULT_TIME_MIN: f64 = 1000.0 / (POLL_RATE_MAX as f64) / 2.0;
pub const DEFAULT_TIME_MAX: f64 = 100.0;
pub const WRITE_DELAY: f64 = 1000.0;
pub const SMOOTH_HALFLIFE_MAX: f64 = 10000.0;
pub const MAX_NAME_LEN: usize = 256;
pub const LUT_RAW_DATA_CAPACITY: usize = 514;
pub const LUT_POINTS_CAPACITY: usize = LUT_RAW_DATA_CAPACITY / 2;
pub const MAX_PROFILES: usize = 256;
pub const MAX_PROFILES_FILE: usize = 65536;
/// Hard upper bound for a config file/JSON payload (4 MiB). Applies to every
/// load/validate/parse path so an oversized file cannot be read into memory.
pub const MAX_CONFIG_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_NORM: f64 = 16.0;
pub const NORMALIZED_DPI: f64 = 1000.0;

// P120-FAZ2 / AJ4 bounds
pub const SCALE_MAX: f64 = 100.0;
pub const EXP_POWER_MAX: f64 = 5.0;
pub const CAP_X_MAX: f64 = 500.0;
pub const CAP_Y_MAX: f64 = 100.0;
pub const OUTPUT_OFFSET_MAX: f64 = 100.0;
pub const LIMIT_MAX: f64 = 100.0;
pub const ACCEL_MAX: f64 = 20.0;
pub const DECAY_RATE_MAX: f64 = 10.0;
pub const NATURAL_DECAY_RATE_MIN: f64 = 1e-4;
pub const MOTIVITY_MAX: f64 = 10.0;
pub const GAMMA_MAX: f64 = 10.0;
pub const SYNC_SPEED_MAX: f64 = 100.0;
pub const SMOOTH_MAX: f64 = 1.0;
pub const SPEED_MAX: f64 = 100000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccelMode {
    Classic,
    Jump,
    Natural,
    Synchronous,
    Power,
    #[serde(alias = "lut")]
    Lookup,
    Noaccel,
}
impl Default for AccelMode {
    fn default() -> Self { Self::Noaccel }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CapMode {
    #[serde(rename = "io", alias = "in_out")]
    Io,
    #[serde(rename = "in", alias = "input")]
    In,
    #[serde(rename = "out", alias = "output")]
    Out,
}
impl Default for CapMode {
    fn default() -> Self { Self::Out }
}

fn default_true() -> bool { true }
fn default_one() -> f64 { 1.0 }
fn default_accel() -> f64 { 0.005 }
fn default_decay() -> f64 { 0.1 }
fn default_gamma() -> f64 { 1.0 }
fn default_motivity() -> f64 { 1.5 }
fn default_exp_classic() -> f64 { 2.0 }
fn default_scale() -> f64 { 1.0 }
fn default_exp_power() -> f64 { 0.05 }
fn default_limit() -> f64 { 1.5 }
fn default_sync_speed() -> f64 { 5.0 }
fn default_smooth() -> f64 { 0.5 }
fn default_cap() -> Vec2d { Vec2d::new(15.0, 1.5) }
fn default_lp_norm() -> f64 { 2.0 }
fn default_dpi() -> f64 { NORMALIZED_DPI }
fn default_800() -> i32 { 800 }
fn default_1000() -> i32 { 1000 }
fn default_time_min() -> f64 { DEFAULT_TIME_MIN }
fn default_time_max() -> f64 { DEFAULT_TIME_MAX }
fn default_name() -> String { "default".to_string() }
fn default_version() -> String { "1.0.0".to_string() }

/// Return the longest prefix of `s` containing at most `max_chars` Unicode
/// scalar values. Unlike `String::truncate(MAX_NAME_LEN)`, this never splits a
/// multi-byte UTF-8 code point (and matches the C++ `MAX_NAME_LEN` character
/// limit rather than a raw byte count).
pub fn truncate_utf8(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn truncate_string_chars(s: &mut String, max_chars: usize) {
    let keep = truncate_utf8(s, max_chars).len();
    if keep < s.len() {
        s.truncate(keep);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AccelArgs {
    pub mode: AccelMode,
    #[serde(default = "default_true")]
    pub gain: bool,
    pub input_offset: f64,
    pub output_offset: f64,
    #[serde(default = "default_accel")]
    pub acceleration: f64,
    #[serde(default = "default_decay")]
    pub decay_rate: f64,
    #[serde(default = "default_gamma")]
    pub gamma: f64,
    #[serde(default = "default_motivity")]
    pub motivity: f64,
    #[serde(default = "default_exp_classic")]
    pub exponent_classic: f64,
    #[serde(default = "default_scale")]
    pub scale: f64,
    #[serde(default = "default_exp_power")]
    pub exponent_power: f64,
    #[serde(default = "default_limit")]
    pub limit: f64,
    #[serde(default = "default_sync_speed")]
    pub sync_speed: f64,
    #[serde(default = "default_smooth")]
    pub smooth: f64,
    #[serde(default = "default_cap")]
    pub cap: Vec2d,
    #[serde(rename = "cap_mode", default)]
    pub cap_mode_val: CapMode,
    pub length: i32,
    #[serde(default)]
    pub data: Vec<f32>,
}

impl Default for AccelArgs {
    fn default() -> Self {
        Self {
            mode: AccelMode::Noaccel,
            gain: true,
            input_offset: 0.0,
            output_offset: 0.0,
            acceleration: default_accel(),
            decay_rate: default_decay(),
            gamma: default_gamma(),
            motivity: default_motivity(),
            exponent_classic: default_exp_classic(),
            scale: default_scale(),
            exponent_power: default_exp_power(),
            limit: default_limit(),
            sync_speed: default_sync_speed(),
            smooth: default_smooth(),
            cap: default_cap(),
            cap_mode_val: CapMode::Out,
            length: 0,
            data: Vec::new(),
        }
    }
}

impl AccelArgs {
    pub fn sanitize(&mut self) {
        fn finite_or(v: f64, def: f64) -> f64 { if v.is_finite() { v } else { def } }
        self.input_offset = finite_or(self.input_offset, 0.0).max(0.0);
        self.output_offset = finite_or(self.output_offset, 0.0).clamp(0.0, OUTPUT_OFFSET_MAX);
        self.acceleration = finite_or(self.acceleration, default_accel()).clamp(0.0, ACCEL_MAX);
        self.decay_rate = finite_or(self.decay_rate, default_decay()).clamp(0.0, DECAY_RATE_MAX);
        if self.mode == AccelMode::Natural && self.decay_rate > 0.0 && self.decay_rate < NATURAL_DECAY_RATE_MIN {
            self.decay_rate = NATURAL_DECAY_RATE_MIN;
        }
        self.gamma = finite_or(self.gamma, default_gamma()).clamp(0.01, GAMMA_MAX);
        self.motivity = finite_or(self.motivity, default_motivity()).clamp(0.01, MOTIVITY_MAX);
        self.exponent_classic = finite_or(self.exponent_classic, default_exp_classic()).max(0.01);
        self.scale = finite_or(self.scale, default_scale()).clamp(0.01, SCALE_MAX);
        self.exponent_power = finite_or(self.exponent_power, default_exp_power()).clamp(0.0001, EXP_POWER_MAX);
        self.limit = finite_or(self.limit, default_limit()).clamp(0.0, LIMIT_MAX);
        self.sync_speed = finite_or(self.sync_speed, default_sync_speed()).clamp(0.0001, SYNC_SPEED_MAX);
        self.smooth = finite_or(self.smooth, default_smooth()).clamp(0.0, SMOOTH_MAX);
        self.cap.x = finite_or(self.cap.x, 15.0).clamp(0.0, CAP_X_MAX);
        self.cap.y = finite_or(self.cap.y, 1.5).clamp(0.0, CAP_Y_MAX);
        if self.length < 0 { self.length = 0; }
        if self.length as usize > LUT_RAW_DATA_CAPACITY { self.length = LUT_RAW_DATA_CAPACITY as i32; }
        if self.data.len() > LUT_RAW_DATA_CAPACITY { self.data.truncate(LUT_RAW_DATA_CAPACITY); }
        for v in &mut self.data {
            if !v.is_finite() { *v = 0.0; }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeedArgs {
    #[serde(default = "default_true")]
    pub whole: bool,
    #[serde(default = "default_lp_norm")]
    pub lp_norm: f64,
    pub input_speed_smooth_halflife: f64,
    pub scale_smooth_halflife: f64,
    pub output_speed_smooth_halflife: f64,
}
impl Default for SpeedArgs {
    fn default() -> Self {
        Self {
            whole: true,
            lp_norm: 2.0,
            input_speed_smooth_halflife: 0.0,
            scale_smooth_halflife: 0.0,
            output_speed_smooth_halflife: 0.0,
        }
    }
}
impl SpeedArgs {
    pub fn sanitize(&mut self) {
        fn finite_or(v: f64, def: f64) -> f64 { if v.is_finite() { v } else { def } }
        if !self.lp_norm.is_finite() || self.lp_norm <= 0.0 { self.lp_norm = 2.0; }
        self.lp_norm = finite_or(self.lp_norm, 2.0);
        self.input_speed_smooth_halflife = finite_or(self.input_speed_smooth_halflife, 0.0).clamp(0.0, SMOOTH_HALFLIFE_MAX);
        self.scale_smooth_halflife = finite_or(self.scale_smooth_halflife, 0.0).clamp(0.0, SMOOTH_HALFLIFE_MAX);
        self.output_speed_smooth_halflife = finite_or(self.output_speed_smooth_halflife, 0.0).clamp(0.0, SMOOTH_HALFLIFE_MAX);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    #[serde(default = "default_name")]
    pub name: String,
    pub raw_passthrough: bool,
    #[serde(default = "default_one_vec")]
    pub domain_weights: Vec2d,
    #[serde(default = "default_one_vec")]
    pub range_weights: Vec2d,
    pub accel_x: AccelArgs,
    pub accel_y: AccelArgs,
    pub speed_processor_args: SpeedArgs,
    #[serde(default = "default_dpi")]
    pub output_dpi: f64,
    #[serde(default = "default_one")]
    pub yx_output_dpi_ratio: f64,
    #[serde(default = "default_one")]
    pub lr_output_dpi_ratio: f64,
    #[serde(default = "default_one")]
    pub ud_output_dpi_ratio: f64,
    pub degrees_rotation: f64,
    pub degrees_snap: f64,
    pub speed_min: f64,
    pub speed_max: f64,
}

fn default_one_vec() -> Vec2d { Vec2d::new(1.0, 1.0) }

impl Default for Profile {
    fn default() -> Self {
        Self {
            name: default_name(),
            raw_passthrough: false,
            domain_weights: default_one_vec(),
            range_weights: default_one_vec(),
            accel_x: AccelArgs::default(),
            accel_y: AccelArgs::default(),
            speed_processor_args: SpeedArgs::default(),
            output_dpi: NORMALIZED_DPI,
            yx_output_dpi_ratio: 1.0,
            lr_output_dpi_ratio: 1.0,
            ud_output_dpi_ratio: 1.0,
            degrees_rotation: 0.0,
            degrees_snap: 0.0,
            speed_min: 0.0,
            speed_max: 0.0,
        }
    }
}

impl Profile {
    pub fn sanitize(&mut self) {
        if self.name.is_empty() { self.name = "default".into(); }
        truncate_string_chars(&mut self.name, MAX_NAME_LEN);
        fn finite_or(v: f64, def: f64) -> f64 { if v.is_finite() { v } else { def } }
        self.domain_weights.x = finite_or(self.domain_weights.x, 1.0).clamp(0.0, 100.0);
        self.domain_weights.y = finite_or(self.domain_weights.y, 1.0).clamp(0.0, 100.0);
        self.range_weights.x = finite_or(self.range_weights.x, 1.0).clamp(0.0, 100.0);
        self.range_weights.y = finite_or(self.range_weights.y, 1.0).clamp(0.0, 100.0);
        // `output_dpi == 0` is the "no output-DPI normalization" sentinel
        // (C++ Linux port CFG-1): preserve 0, clamp negatives to 0, values in
        // (0,1) to 1, and the upper bound to 32000. Non-finite -> 1000, which
        // then stays in range.
        self.output_dpi = finite_or(self.output_dpi, NORMALIZED_DPI);
        if self.output_dpi < 0.0 {
            self.output_dpi = 0.0;
        } else if self.output_dpi > 0.0 && self.output_dpi < 1.0 {
            self.output_dpi = 1.0;
        } else if self.output_dpi > 32000.0 {
            self.output_dpi = 32000.0;
        }
        self.yx_output_dpi_ratio = finite_or(self.yx_output_dpi_ratio, 1.0).clamp(0.01, 100.0);
        self.lr_output_dpi_ratio = finite_or(self.lr_output_dpi_ratio, 1.0).clamp(0.01, 100.0);
        self.ud_output_dpi_ratio = finite_or(self.ud_output_dpi_ratio, 1.0).clamp(0.01, 100.0);
        self.degrees_rotation = finite_or(self.degrees_rotation, 0.0).clamp(-360.0, 360.0);
        self.degrees_snap = finite_or(self.degrees_snap, 0.0).clamp(0.0, 45.0);
        self.speed_min = finite_or(self.speed_min, 0.0).clamp(0.0, SPEED_MAX);
        self.speed_max = finite_or(self.speed_max, 0.0).clamp(0.0, SPEED_MAX);
        if self.speed_max > 0.0 && self.speed_max < self.speed_min { self.speed_max = self.speed_min; }
        self.accel_x.sanitize();
        self.accel_y.sanitize();
        self.speed_processor_args.sanitize();
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceTimePolicy {
    /// `false` means every report uses the fixed polling interval
    /// (`min_time == max_time`), matching RawAccel's `keep_time = false` path.
    pub keep_time: bool,
    pub min_time: f64,
    pub max_time: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    pub disable: bool,
    #[serde(alias = "setExtraInfo")]
    pub set_extra_info: bool,
    #[serde(
        alias = "pollTimeLock",
        alias = "Use constant time interval based on polling rate"
    )]
    pub poll_time_lock: bool,
    #[serde(
        default = "default_800",
        alias = "DPI (normalizes input speed unit: counts/ms -> in/s)"
    )]
    pub dpi: i32,
    #[serde(
        default = "default_1000",
        alias = "pollingRate",
        alias = "Polling rate Hz (keep at 0 for automatic adjustment)"
    )]
    pub polling_rate: i32,
    #[serde(default = "default_time_min", alias = "minimumTime")]
    pub minimum_time: f64,
    #[serde(default = "default_time_max", alias = "maximumTime")]
    pub maximum_time: f64,
}
impl Default for DeviceConfig {
    fn default() -> Self {
        Self {
            disable: false,
            set_extra_info: false,
            poll_time_lock: false,
            dpi: 800,
            polling_rate: 1000,
            minimum_time: DEFAULT_TIME_MIN,
            maximum_time: DEFAULT_TIME_MAX,
        }
    }
}
impl DeviceConfig {
    pub fn sanitize(&mut self) {
        // DPI 0 and polling_rate 0 are meaningful RawAccel sentinels:
        // dpi=0 disables DPI normalization; polling_rate=0 means "unknown /
        // automatic". Negative values are invalid and clamp to the sentinel.
        self.dpi = self.dpi.clamp(0, 100000);
        self.polling_rate = self.polling_rate.clamp(0, POLL_RATE_MAX);
        if !self.minimum_time.is_finite() || self.minimum_time <= 0.0 {
            self.minimum_time = DEFAULT_TIME_MIN;
        }
        if !self.maximum_time.is_finite() || self.maximum_time <= 0.0 {
            self.maximum_time = DEFAULT_TIME_MAX;
        }
        if self.maximum_time < self.minimum_time {
            self.maximum_time = self.minimum_time;
        }
    }

    /// RawAccel's `input_dpi_normalization_factor`: 1000 / dpi, or 1 when
    /// dpi <= 0 (no normalization).
    pub fn dpi_factor(&self) -> f64 {
        if self.dpi > 0 {
            NORMALIZED_DPI / self.dpi as f64
        } else {
            1.0
        }
    }

    /// Resolve the polling rate used by `poll_time_lock`.  An explicit
    /// `polling_rate > 0` wins; `polling_rate == 0` means "automatic" and
    /// falls back to the measured/detected rate supplied by the daemon.
    fn locked_rate_hz(&self, measured_rate_hz: u32) -> i32 {
        if self.polling_rate > 0 {
            self.polling_rate
        } else {
            measured_rate_hz.min(POLL_RATE_MAX as u32) as i32
        }
    }

    /// Device time policy with no measured-rate hint (`polling_rate == 0`
    /// therefore behaves as "auto / unknown").
    pub fn time_policy(&self) -> DeviceTimePolicy {
        self.time_policy_with_rate(0)
    }

    /// RawAccel `DeviceSetup` time policy, corrected for high-polling-rate
    /// hardware:
    ///
    /// * `poll_time_lock == true` and a usable rate is known (explicit
    ///   `polling_rate > 0`, or automatic via `measured_rate_hz`): the report
    ///   interval is fixed to `1000 / rate` ms (`keep_time == false`).
    /// * Otherwise (`keep_time == true`): real kernel event timestamps are
    ///   used and clamped only to the configured `[minimum_time,
    ///   maximum_time]` window.  The configured polling rate is deliberately
    ///   **not** copied into `minimum_time`: on a 2/4/8 kHz mouse a stale or
    ///   default `polling_rate = 1000` used to clamp every 0.125–0.5 ms report
    ///   up to 1 ms, under-estimating speed and mis-driving acceleration and
    ///   smoothing.  `minimum_time` defaults to 0.0625 ms (16 kHz), so normal
    ///   8 kHz reports pass through untouched while absurdly small/degenerate
    ///   deltas remain bounded.
    pub fn time_policy_with_rate(&self, measured_rate_hz: u32) -> DeviceTimePolicy {
        let rate = self.locked_rate_hz(measured_rate_hz);
        if self.poll_time_lock && rate > 0 {
            let interval = 1000.0 / rate as f64;
            DeviceTimePolicy {
                keep_time: false,
                min_time: interval,
                max_time: interval,
            }
        } else {
            DeviceTimePolicy {
                keep_time: true,
                min_time: self.minimum_time,
                max_time: self.maximum_time.max(self.minimum_time),
            }
        }
    }

    /// Convert a raw timing delta into the modifier time argument (ms) without
    /// a measured-rate hint.
    pub fn effective_time_ms(&self, raw_dt_ms: f64) -> f64 {
        self.effective_time_ms_with_rate(raw_dt_ms, 0)
    }

    /// Convert a raw timing delta into the modifier time argument (ms).
    /// `measured_rate_hz` feeds automatic `poll_time_lock` when the profile
    /// requests polling-rate detection (`polling_rate == 0`).  Non-finite
    /// deltas fall back to the policy minimum; a locked policy always returns
    /// its fixed interval.
    pub fn effective_time_ms_with_rate(&self, raw_dt_ms: f64, measured_rate_hz: u32) -> f64 {
        let policy = self.time_policy_with_rate(measured_rate_hz);
        if !policy.keep_time {
            return policy.min_time;
        }
        let raw = if raw_dt_ms.is_finite() {
            raw_dt_ms
        } else {
            policy.min_time
        };
        raw.clamp(policy.min_time, policy.max_time)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceProfile {
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub dev_cfg: DeviceConfig,
    #[serde(default)]
    pub prof: Profile,
    #[serde(default)]
    pub match_app: String,
}
impl Default for DeviceProfile {
    fn default() -> Self {
        Self {
            device_id: String::new(),
            name: "default".into(),
            dev_cfg: DeviceConfig::default(),
            prof: Profile::default(),
            match_app: String::new(),
        }
    }
}
impl DeviceProfile {
    pub fn sanitize(&mut self) {
        self.dev_cfg.sanitize();
        self.prof.sanitize();
        if self.name.is_empty() { self.name = self.prof.name.clone(); }
        truncate_string_chars(&mut self.name, MAX_NAME_LEN);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    #[serde(default)]
    pub profiles: Vec<DeviceProfile>,
    #[serde(default = "default_name")]
    pub active_profile: String,
    #[serde(default = "default_true")]
    pub use_raw_input: bool,
    #[serde(default = "default_version")]
    pub version: String,
}
impl Default for AppConfig {
    fn default() -> Self {
        let mut p = DeviceProfile::default();
        p.name = "default".into();
        p.prof.name = "default".into();
        Self {
            profiles: vec![p],
            active_profile: "default".into(),
            use_raw_input: true,
            version: "1.0.0".into(),
        }
    }
}

impl AppConfig {
    pub fn sanitize(&mut self) {
        if self.profiles.is_empty() { *self = Self::default(); }
        if self.profiles.len() > MAX_PROFILES_FILE {
            self.profiles.truncate(MAX_PROFILES_FILE);
        }
        for p in &mut self.profiles { p.sanitize(); }
        if !self.profiles.iter().any(|p| p.name == self.active_profile) {
            self.active_profile = self.profiles[0].name.clone();
        }
    }

    pub fn active_profile(&self) -> Option<&DeviceProfile> {
        self.profiles.iter().find(|p| p.name == self.active_profile)
            .or_else(|| self.profiles.first())
    }
}

// ── Validation ─────────────────────────────────────────────────────────────
//
// Sanitization (used on load) keeps malformed configs safe, but it must not be
// the only layer: callers that want to report what is wrong use these explicit
// validators. Rules mirror RawAccel's `common/rawaccel-validate.hpp` plus LUT
// structural checks (finite, even-sized, strictly ascending x, positive y).

fn validate_accel_args_inner(a: &AccelArgs, path: &str, out: &mut Vec<String>) {
    let mut err = |msg: &str| out.push(format!("{path}: {msg}"));

    for (name, v) in [
        ("input_offset", a.input_offset),
        ("output_offset", a.output_offset),
        ("acceleration", a.acceleration),
        ("decay_rate", a.decay_rate),
        ("gamma", a.gamma),
        ("motivity", a.motivity),
        ("exponent_classic", a.exponent_classic),
        ("scale", a.scale),
        ("exponent_power", a.exponent_power),
        ("limit", a.limit),
        ("sync_speed", a.sync_speed),
        ("smooth", a.smooth),
        ("cap.x", a.cap.x),
        ("cap.y", a.cap.y),
    ] {
        if !v.is_finite() {
            err(&format!("{name} must be finite"));
        }
    }

    if a.input_offset < 0.0 {
        err("offset can not be negative");
    }
    if a.output_offset < 0.0 {
        err("offset can not be negative");
    }

    let jump_or_io_cap = a.mode == AccelMode::Jump
        || ((a.mode == AccelMode::Classic || a.mode == AccelMode::Power)
            && a.cap_mode_val == CapMode::Io);
    if a.cap.x < 0.0 {
        err("cap (input) can not be negative");
    } else if a.cap.x == 0.0 && jump_or_io_cap {
        err("cap (input) can not be 0");
    }
    if a.cap.y < 0.0 {
        err("cap (output) can not be negative");
    } else if a.cap.y == 0.0 && jump_or_io_cap {
        err("cap (output) can not be 0");
    }

    if (a.mode == AccelMode::Classic
        && a.cap.x > 0.0
        && a.cap.x < a.input_offset
        && a.cap_mode_val != CapMode::Out)
        || (a.mode == AccelMode::Power
            && a.cap.y > 0.0
            && a.cap.y < a.output_offset
            && a.cap_mode_val != CapMode::In)
    {
        err("cap < offset");
    }

    if a.acceleration <= 0.0 {
        err("acceleration must be positive");
    }
    if a.scale <= 0.0 {
        err("scale must be positive");
    }
    if a.gamma <= 0.0 {
        err("gamma must be positive");
    }
    if a.decay_rate <= 0.0 {
        err("decay rate must be positive");
    }
    if a.motivity <= 1.0 {
        err("motivity must be greater than 1");
    }
    if a.exponent_classic <= 1.0 {
        err("exponent must be greater than 1");
    }
    if a.exponent_power <= 0.0 {
        err("exponent must be positive");
    }
    if a.limit <= 0.0 {
        err("limit must be positive");
    }
    if a.sync_speed <= 0.0 {
        err("synchronous speed must be positive");
    }
    if a.smooth < 0.0 || a.smooth > 1.0 {
        err("smooth must be between 0 and 1");
    }

    // LUT checks. `length` is the number of raw floats (x0,y0,x1,y1,...).
    if a.length < 0 {
        err("data size can not be negative");
    }
    let len_u = a.length.max(0) as usize;
    if len_u > LUT_RAW_DATA_CAPACITY {
        if a.mode == AccelMode::Lookup {
            err("too many data points (max=257)");
        } else {
            err("data size > max");
        }
    }
    if a.mode == AccelMode::Lookup && a.length < 4 {
        err("lookup mode requires at least 2 points");
    }
    if a.length > 0 && a.length % 2 != 0 {
        err("LUT length must be even");
    }
    if a.length > 0 {
        let raw_len = len_u.min(LUT_RAW_DATA_CAPACITY);
        if a.data.len() < raw_len {
            err("LUT data has fewer values than length");
        }
        let available = raw_len.min(a.data.len());
        let mut prev_x: Option<f32> = None;
        for pair in 0..(available / 2) {
            let x = a.data[pair * 2];
            let y = a.data[pair * 2 + 1];
            if !x.is_finite() || !y.is_finite() {
                err(&format!("LUT point {pair} must be finite"));
                continue;
            }
            if x <= 0.0 {
                err(&format!(
                    "LUT point {pair} x must be positive ((0,0) is implied)"
                ));
            }
            if y <= 0.0 {
                err(&format!("LUT point {pair} y must be positive"));
            }
            if let Some(prev) = prev_x {
                if x <= prev {
                    err(&format!("LUT x values must be strictly ascending (point {pair})"));
                }
            }
            prev_x = Some(x);
        }
    }
}

fn validate_profile_inner(p: &Profile, path: &str, out: &mut Vec<String>) {
    validate_accel_args_inner(&p.accel_x, &format!("{path}.accel_x"), out);
    if !p.speed_processor_args.whole {
        validate_accel_args_inner(&p.accel_y, &format!("{path}.accel_y"), out);
    }
    let mut err = |msg: &str| out.push(format!("{path}: {msg}"));
    if p.name.is_empty() {
        err("profile name can not be empty");
    } else if p.name.chars().count() > MAX_NAME_LEN {
        err(&format!(
            "profile name is too long ({} characters, max {MAX_NAME_LEN})",
            p.name.chars().count()
        ));
    }
    if !p.speed_min.is_finite() {
        err("min speed must be finite");
    } else if p.speed_min < 0.0 {
        err("min speed is negative");
    }
    if !p.speed_max.is_finite() {
        err("max speed must be finite");
    } else if p.speed_max < 0.0 {
        err("speed cap is negative");
    } else if p.speed_max < p.speed_min {
        err("max speed is less than min speed");
    }
    if !p.degrees_snap.is_finite() || p.degrees_snap < 0.0 || p.degrees_snap > 45.0 {
        err("snap angle must be between 0 and 45 degrees");
    }
    if !p.degrees_rotation.is_finite() {
        err("rotation must be finite");
    }
    if !p.output_dpi.is_finite() {
        err("output DPI must be finite");
    } else if p.output_dpi < 0.0 {
        err("output DPI can not be negative");
    } else if p.output_dpi > 0.0 && p.output_dpi < 1.0 {
        err("output DPI must be 0 or at least 1");
    } else if p.output_dpi > 32000.0 {
        err("output DPI must be at most 32000");
    }
    for (name, v) in [
        ("Y/X output DPI ratio", p.yx_output_dpi_ratio),
        ("L/R output DPI ratio", p.lr_output_dpi_ratio),
        ("U/D output DPI ratio", p.ud_output_dpi_ratio),
    ] {
        if !v.is_finite() {
            err(&format!("{name} must be finite"));
        } else if v <= 0.0 {
            err(&format!("{name} must be positive"));
        }
    }
    for (axis, v) in [("x", p.domain_weights.x), ("y", p.domain_weights.y)] {
        if !v.is_finite() {
            err(&format!("domain weight {axis} must be finite"));
        } else if v <= 0.0 {
            err(&format!("domain weight {axis} must be positive"));
        }
    }
    for (axis, v) in [("x", p.range_weights.x), ("y", p.range_weights.y)] {
        if !v.is_finite() {
            err(&format!("range weight {axis} must be finite"));
        } else if v < 0.0 {
            err(&format!("range weight {axis} can not be negative"));
        }
    }
    if !p.speed_processor_args.lp_norm.is_finite() || p.speed_processor_args.lp_norm <= 0.0 {
        err("Lp norm must be positive (default=2)");
    }
}

fn validate_device_config_inner(dc: &DeviceConfig, path: &str, out: &mut Vec<String>) {
    let mut err = |msg: &str| out.push(format!("{path}: {msg}"));
    if dc.dpi < 0 {
        err("dpi can not be negative");
    }
    if dc.polling_rate < 0 {
        err("polling rate can not be negative");
    }
    if !dc.minimum_time.is_finite() || dc.minimum_time <= 0.0 {
        err("minimum time must be positive");
    }
    if !dc.maximum_time.is_finite() {
        err("maximum time must be finite");
    } else if dc.maximum_time < dc.minimum_time {
        err("max time is less than min time");
    }
}

pub fn validate_accel_args(a: &AccelArgs) -> Vec<String> {
    let mut out = Vec::new();
    validate_accel_args_inner(a, "accel", &mut out);
    out
}

pub fn validate_profile(p: &Profile) -> Vec<String> {
    let mut out = Vec::new();
    validate_profile_inner(p, "profile", &mut out);
    out
}

pub fn validate_device_config(dc: &DeviceConfig) -> Vec<String> {
    let mut out = Vec::new();
    validate_device_config_inner(dc, "device", &mut out);
    out
}

pub fn validate_device_profile(dp: &DeviceProfile) -> Vec<String> {
    let mut out = Vec::new();
    if !dp.name.is_empty() && dp.name.chars().count() > MAX_NAME_LEN {
        out.push(format!(
            "device: profile name is too long ({} characters, max {MAX_NAME_LEN})",
            dp.name.chars().count()
        ));
    }
    validate_device_config_inner(&dp.dev_cfg, "device", &mut out);
    validate_profile_inner(&dp.prof, "profile", &mut out);
    out
}

pub fn validate_config(cfg: &AppConfig) -> Vec<String> {
    let mut out = Vec::new();
    if cfg.profiles.is_empty() {
        out.push("config: profiles must not be empty".to_string());
    } else if cfg.profiles.len() > MAX_PROFILES_FILE {
        out.push(format!(
            "config: too many profiles ({} > {MAX_PROFILES_FILE})",
            cfg.profiles.len()
        ));
    }
    let mut seen_names = std::collections::HashSet::new();
    for (i, dp) in cfg.profiles.iter().enumerate() {
        let label = if dp.name.is_empty() {
            format!("profiles[{i}]")
        } else {
            format!("profiles[{i}] ({})", dp.name)
        };
        if !dp.name.is_empty() && dp.name.chars().count() > MAX_NAME_LEN {
            out.push(format!(
                "{label}: profile name is too long ({} characters, max {MAX_NAME_LEN})",
                dp.name.chars().count()
            ));
        }
        if !dp.name.is_empty() && !seen_names.insert(dp.name.as_str()) {
            out.push(format!("{label}: duplicate profile name"));
        }
        validate_device_config_inner(&dp.dev_cfg, &format!("{label}.dev_cfg"), &mut out);
        validate_profile_inner(&dp.prof, &format!("{label}.prof"), &mut out);
    }
    if !cfg.profiles.is_empty()
        && !cfg
            .profiles
            .iter()
            .any(|p| p.name == cfg.active_profile)
        && !cfg.profiles.iter().any(|p| p.prof.name == cfg.active_profile)
    {
        out.push(format!(
            "config: active_profile '{}' does not match any profile",
            cfg.active_profile
        ));
    }
    out
}

impl AppConfig {
    pub fn validate(&self) -> Vec<String> {
        validate_config(self)
    }
}
impl Profile {
    pub fn validate(&self) -> Vec<String> {
        validate_profile(self)
    }
}
impl DeviceConfig {
    pub fn validate(&self) -> Vec<String> {
        validate_device_config(self)
    }
}

/// Parse and validate a config JSON string without sanitizing it first, so
/// invalid values are reported instead of silently masked.
pub fn validate_config_json(text: &str) -> anyhow::Result<Vec<String>> {
    let cfg = parse_config_str(text, MAX_PROFILES_FILE)?;
    Ok(validate_config(&cfg))
}

pub fn find_config_path() -> PathBuf {
    let etc = PathBuf::from(DEFAULT_CONFIG_PATH);
    // Prefer system config when present (matches rawaccel-rust.service) to avoid GUI/daemon mismatch.
    if etc.exists() { return etc; }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let p = PathBuf::from(xdg).join("rawaccel/settings.json");
        if p.exists() { return p; }
    }
    if let Ok(home) = std::env::var("HOME") {
        let p = PathBuf::from(home).join(".config/rawaccel/settings.json");
        if p.exists() { return p; }
    }
    if std::env::var("USER").as_deref() == Ok("root") { return etc; }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("rawaccel/settings.json");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".config/rawaccel/settings.json");
    }
    etc
}

// ── Native (C++ port) schema detection, versioning and migration ────────────
//
// The Rust port stores device config under `dev_cfg` and the acceleration
// profile under `prof`.  The C++ Linux port writes `profile` plus top-level
// `dpi` / `polling_rate` / `disable`, uses array `domain_weights` /
// `range_weights` / `cap`, `speed_processor`, and `lut_data` / `lut_length`.
// A native config must never silently degrade to defaults: convert it
// explicitly at the JSON boundary while keeping the Rust schema untouched.

fn json_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Lenient boolean reader matching C++ `bool_from_json_lenient`: accepts real
/// booleans and numeric 0/1 (including 0.0/1.0).  Any other type is treated
/// as absent so the struct default applies instead of rejecting the file.
fn coerce_bool_field(obj: &mut Map<String, Value>, key: &str) {
    let Some(v) = obj.get(key) else { return };
    match v {
        Value::Bool(_) => {}
        Value::Number(n) => {
            let b = match n.as_f64() {
                Some(f) if f == 0.0 => Some(false),
                Some(f) if f == 1.0 => Some(true),
                _ => None,
            };
            match b {
                Some(b) => { obj.insert(key.to_string(), Value::Bool(b)); }
                None => { obj.remove(key); }
            }
        }
        _ => { obj.remove(key); }
    }
}

fn coerce_bool_aliases(obj: &mut Map<String, Value>, keys: &[&str]) {
    for k in keys {
        coerce_bool_field(obj, k);
    }
}

fn parse_version_components(v: &str) -> Option<Vec<u64>> {
    if v.is_empty() {
        return None;
    }
    // The Rust port stamps `1.2.12-rust`; ignore a semver-style `-suffix`
    // (and `+build`) for numeric comparison, but still reject malformed cores
    // such as negative/empty/non-numeric components or INT_MAX overflow.
    let core = v.split(['-', '+']).next().unwrap_or("");
    if core.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for tok in core.split('.') {
        if tok.is_empty() || !tok.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: u64 = tok.parse().ok()?;
        if n > i32::MAX as u64 {
            return None;
        }
        out.push(n);
    }
    if out.is_empty() { None } else { Some(out) }
}

/// Semantic-version "older than" comparison matching the C++ port:
/// missing components count as zero; malformed/negative/empty/overflowing
/// components make the left side "older than everything" (the C++ rule that
/// prevents corrupt stored versions from permanently blocking migration).
pub fn version_lt(lhs: &str, rhs: &str) -> bool {
    let Some(a) = parse_version_components(lhs) else {
        return true;
    };
    let Some(b) = parse_version_components(rhs) else {
        return false;
    };
    let depth = a.len().max(b.len());
    for i in 0..depth {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        if av != bv {
            return av < bv;
        }
    }
    false
}

fn migrate_lookup_gain(cfg: &mut AppConfig) {
    fn fix(a: &mut AccelArgs) {
        if a.mode != AccelMode::Lookup || !a.gain {
            return;
        }
        let pairs = ((a.length.max(0) as usize) / 2)
            .min(a.data.len() / 2)
            .min(LUT_POINTS_CAPACITY);
        for i in 0..pairs {
            let x = a.data[i * 2] as f64;
            let y = a.data[i * 2 + 1] as f64;
            if !(x > 0.0) {
                continue;
            }
            let product = y * x;
            // Drop the rewrite if the float cast would overflow to infinity;
            // a persisted Inf turns into JSON null and breaks the next load.
            if product.is_finite() && (product as f32).is_finite() {
                a.data[i * 2 + 1] = product as f32;
            }
        }
    }
    for dp in &mut cfg.profiles {
        fix(&mut dp.prof.accel_x);
        fix(&mut dp.prof.accel_y);
    }
}

/// Version-gated config migration.  Mirrors C++ `migrate_config`:
///  - current exact version -> no-op
///  - blank/legacy or `< 0.4.0` -> rescale lookup+gain LUT y values by x
///    (old semantic stored direct gain, new stores output speed)
///  - when anything migrated, sanitize once more and stamp current version.
pub fn migrate_config(cfg: &mut AppConfig) -> bool {
    if cfg.version == RAWACCEL_VERSION {
        return false;
    }
    let mut migrated = false;
    if cfg.version.is_empty() {
        migrated = true;
    }
    if version_lt(&cfg.version, "0.3.0") {
        migrated = true;
    }
    if cfg.version.is_empty() || version_lt(&cfg.version, "0.4.0") {
        migrate_lookup_gain(cfg);
        migrated = true;
    }
    if migrated {
        for dp in &mut cfg.profiles {
            dp.sanitize();
        }
        cfg.version = RAWACCEL_VERSION.to_string();
    }
    migrated
}

/// Version written on serialization/save: never downgrade a file from a
/// newer binary; stamp current when absent or older.
pub fn effective_version(cfg: &AppConfig) -> String {
    if cfg.version.is_empty() || version_lt(&cfg.version, RAWACCEL_VERSION) {
        RAWACCEL_VERSION.to_string()
    } else {
        cfg.version.clone()
    }
}

fn value_as_finite_f64(v: &Value) -> Option<f64> {
    v.as_f64().filter(|f| f.is_finite())
}

fn normalize_vec2_value(v: &Value, def: (f64, f64)) -> Value {
    match v {
        Value::Array(a) => {
            let x = a.first().and_then(value_as_finite_f64).unwrap_or(def.0);
            let y = a.get(1).and_then(value_as_finite_f64).unwrap_or(def.1);
            serde_json::json!({ "x": x, "y": y })
        }
        Value::Object(m) => {
            let x = m.get("x").and_then(value_as_finite_f64).unwrap_or(def.0);
            let y = m.get("y").and_then(value_as_finite_f64).unwrap_or(def.1);
            serde_json::json!({ "x": x, "y": y })
        }
        _ => serde_json::json!({ "x": def.0, "y": def.1 }),
    }
}

fn normalize_accel_args_obj(mut a: Map<String, Value>) -> Map<String, Value> {
    coerce_bool_aliases(&mut a, &["gain"]);
    if let Some(cap) = a.get("cap").cloned() {
        let (dx, dy) = (15.0, 1.5);
        let normalized = match cap {
            Value::Array(arr) => {
                let x = arr.first().and_then(value_as_finite_f64).unwrap_or(dx);
                let y = arr.get(1).and_then(value_as_finite_f64).unwrap_or(dy);
                serde_json::json!({ "x": x, "y": y })
            }
            Value::Object(cm) => {
                let x = cm.get("x").and_then(value_as_finite_f64).unwrap_or(dx);
                let y = cm.get("y").and_then(value_as_finite_f64).unwrap_or(dy);
                serde_json::json!({ "x": x, "y": y })
            }
            _ => serde_json::json!({ "x": dx, "y": dy }),
        };
        a.insert("cap".into(), normalized);
    }
    if let Some(lut) = a.remove("lut_data") {
        a.entry("data".to_string()).or_insert(lut);
    }
    if let Some(len) = a.remove("lut_length") {
        a.entry("length".to_string()).or_insert(len);
    }
    a
}

fn normalize_speed_args_obj(mut sp: Map<String, Value>) -> Map<String, Value> {
    coerce_bool_aliases(&mut sp, &["whole"]);
    sp
}

fn normalize_profile_obj(mut p: Map<String, Value>) -> Map<String, Value> {
    coerce_bool_aliases(&mut p, &["raw_passthrough"]);
    for (key, def) in [
        ("domain_weights", (1.0, 1.0)),
        ("range_weights", (1.0, 1.0)),
    ] {
        if let Some(v) = p.get(key).cloned() {
            p.insert(key.into(), normalize_vec2_value(&v, def));
        }
    }
    if let Some(sp) = p.remove("speed_processor") {
        p.entry("speed_processor_args".to_string()).or_insert(sp);
    }
    if let Some(Value::Object(sp)) = p.remove("speed_processor_args") {
        p.insert("speed_processor_args".into(), Value::Object(normalize_speed_args_obj(sp)));
    }
    for axis in ["accel_x", "accel_y"] {
        if let Some(Value::Object(ax)) = p.remove(axis) {
            p.insert(axis.into(), Value::Object(normalize_accel_args_obj(ax)));
        }
    }
    p
}

fn normalize_dev_cfg_obj(mut dc: Map<String, Value>) -> Map<String, Value> {
    let bool_keys = [
        "disable",
        "set_extra_info",
        "setExtraInfo",
        "poll_time_lock",
        "pollTimeLock",
        "Use constant time interval based on polling rate",
    ];
    coerce_bool_aliases(&mut dc, &bool_keys);
    dc
}

fn is_rust_device_profile(obj: &Map<String, Value>) -> bool {
    obj.contains_key("dev_cfg") || obj.contains_key("prof")
}

fn convert_native_device_profile(mut obj: Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for k in ["name", "device_id", "match_app"] {
        if let Some(v) = obj.remove(k) {
            out.insert(k.to_string(), v);
        }
    }
    // Historical hand-edited aliases for "all devices".
    if let Some(Value::String(id)) = out.get("device_id") {
        if id == "(all)" || id == "all" || id == "*" {
            out.insert("device_id".into(), Value::String(String::new()));
        }
    }

    let mut dc = Map::new();
    for k in [
        "dpi",
        "polling_rate",
        "disable",
        "set_extra_info",
        "poll_time_lock",
        "minimum_time",
        "maximum_time",
    ] {
        if let Some(v) = obj.remove(k) {
            dc.insert(k.to_string(), v);
        }
    }
    // C++ aliases if any appear at device level.
    for (from, to) in [
        ("setExtraInfo", "set_extra_info"),
        ("pollTimeLock", "poll_time_lock"),
        ("pollingRate", "polling_rate"),
        ("minimumTime", "minimum_time"),
        ("maximumTime", "maximum_time"),
    ] {
        if let Some(v) = obj.remove(from) {
            dc.entry(to.to_string()).or_insert(v);
        }
    }
    out.insert("dev_cfg".into(), Value::Object(normalize_dev_cfg_obj(dc)));

    let mut prof = match obj.remove("profile") {
        Some(Value::Object(p)) => normalize_profile_obj(p),
        _ => Map::new(),
    };
    // C++ device_profile_from_json mirrors the outer name into the inner one.
    if let Some(Value::String(name)) = out.get("name") {
        if !name.is_empty() {
            prof.insert("name".into(), Value::String(name.clone()));
        }
    }
    out.insert("prof".into(), Value::Object(prof));
    out
}

fn normalize_rust_device_profile(mut obj: Map<String, Value>) -> Map<String, Value> {
    if let Some(Value::Object(dc)) = obj.remove("dev_cfg") {
        obj.insert("dev_cfg".into(), Value::Object(normalize_dev_cfg_obj(dc)));
    }
    if let Some(Value::Object(prof)) = obj.remove("prof") {
        obj.insert("prof".into(), Value::Object(normalize_profile_obj(prof)));
    }
    obj
}

/// Parse a root JSON value into the Rust `AppConfig` schema, accepting both
/// the Rust `dev_cfg`/`prof` layout and the native C++ port layout.  Rejects
/// malformed container types instead of silently defaulting (which a later
/// save would persist as data loss).
fn parse_app_config_value(value: Value, max_profiles: usize) -> anyhow::Result<AppConfig> {
    let root = match value {
        Value::Null => return Ok(AppConfig::default()),
        Value::Object(m) => m,
        other => anyhow::bail!(
            "config root must be an object, got {}",
            json_type_name(&other)
        ),
    };
    let mut root = root;

    match root.get("version") {
        Some(Value::String(_)) => {}
        Some(_) => {
            // C++ ignores a non-string version and treats it as unset.
            root.insert("version".into(), Value::String(String::new()));
        }
        None => {
            // Distinguish an absent version from an explicit "1.0.0": legacy
            // files without a version field must run the pre-0.4 migration.
            root.insert("version".into(), Value::String(String::new()));
        }
    }
    match root.get("active_profile") {
        Some(Value::String(_)) | None => {}
        Some(_) => {
            root.remove("active_profile");
        }
    }
    coerce_bool_field(&mut root, "use_raw_input");

    match root.remove("profiles") {
        None | Some(Value::Null) => {}
        Some(Value::Array(arr)) => {
            let total = arr.len();
            if total > max_profiles {
                if max_profiles >= MAX_PROFILES_FILE {
                    anyhow::bail!(
                        "too many profiles: {total} (maximum {max_profiles}); refusing to load"
                    );
                }
                eprintln!(
                    "rawaccel: dropping {} profile(s) beyond the retained cap of {max_profiles} (SEC-9)",
                    total - max_profiles
                );
            }
            let mut profiles = Vec::with_capacity(total.min(max_profiles));
            for (i, pj) in arr.into_iter().take(max_profiles).enumerate() {
                let Value::Object(pobj) = pj else {
                    anyhow::bail!(
                        "config field 'profiles[{i}]' must be an object, got {}",
                        json_type_name(&pj)
                    );
                };
                let converted = if is_rust_device_profile(&pobj) {
                    normalize_rust_device_profile(pobj)
                } else {
                    convert_native_device_profile(pobj)
                };
                profiles.push(Value::Object(converted));
            }
            root.insert("profiles".into(), Value::Array(profiles));
        }
        Some(other) => anyhow::bail!(
            "config field 'profiles' must be an array, got {}",
            json_type_name(&other)
        ),
    }

    let cfg: AppConfig = serde_json::from_value(Value::Object(root))
        .map_err(|e| anyhow::anyhow!("invalid config: {e}"))?;
    Ok(cfg)
}

fn parse_config_str(text: &str, max_profiles: usize) -> anyhow::Result<AppConfig> {
    if text.len() > MAX_CONFIG_BYTES {
        anyhow::bail!(
            "Config is too large ({} bytes, max {MAX_CONFIG_BYTES}).",
            text.len()
        );
    }
    let value: Value = serde_json::from_str(text)?;
    parse_app_config_value(value, max_profiles)
}

/// Resolve the deepest existing ancestor of `path` (following symlinks) and
/// re-append the not-yet-created tail.  Mirrors the C++ CLI/daemon
/// `resolve_config_target()`, so a path containing `..` or a symlinked parent
/// is checked by its real target.
pub fn resolve_config_target(path: &Path) -> PathBuf {
    if let Ok(real) = fs::canonicalize(path) {
        return real;
    }
    let mut head = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match fs::canonicalize(&head) {
            Ok(mut base) => {
                for part in tail.iter().rev() {
                    base.push(part);
                }
                return base;
            }
            Err(_) => {
                let Some(name) = head.file_name() else {
                    // Relative path with no directory component left: resolve
                    // against the current working directory.
                    if let Ok(cwd) = std::env::current_dir() {
                        let mut base = cwd;
                        for part in tail.iter().rev() {
                            base.push(part);
                        }
                        return base;
                    }
                    return path.to_path_buf();
                };
                tail.push(name.to_os_string());
                if !head.pop() {
                    // Reached the root without resolving (rare); fall back.
                    let mut base = PathBuf::from("/");
                    for part in tail.iter().rev() {
                        base.push(part);
                    }
                    return base;
                }
            }
        }
    }
}

fn check_config_path_policy(canonical: &Path) -> Result<(), String> {
    let s = canonical.to_string_lossy();
    if !s.ends_with(".json") {
        return Err(format!(
            "Config path '{s}' does not have a .json extension."
        ));
    }
    for bad in ["/proc/", "/sys/", "/dev/"] {
        if s.starts_with(bad) {
            return Err(format!(
                "Config path '{s}' is in a disallowed directory."
            ));
        }
    }
    Ok(())
}

/// Validate a config path with the shared CLI/daemon policy:
///   1. non-empty; resolved target must end in `.json`
///   2. resolved target must not be under /proc/, /sys/ or /dev/
///   3. an existing target must be a regular file <= 4 MB
///   4. with `require_existing_parent`, a missing target's parent must exist
///
/// Returns the resolved path on success.
pub fn validate_config_path(path: &Path, require_existing_parent: bool) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("Config path is empty.".into());
    }
    let canonical = resolve_config_target(path);
    check_config_path_policy(&canonical)?;
    let exists = match fs::symlink_metadata(&canonical) {
        Ok(meta) => {
            if !meta.file_type().is_file() {
                // Follow symlink to check the real target type.
                match fs::metadata(&canonical) {
                    Ok(m) if m.is_file() => {}
                    _ => {
                        return Err(format!(
                            "Config path '{}' is not a regular file.",
                            canonical.display()
                        ))
                    }
                }
            }
            let meta = fs::metadata(&canonical).map_err(|e| e.to_string())?;
            if meta.len() > MAX_CONFIG_BYTES as u64 {
                return Err(format!(
                    "Config file is too large ({} bytes, max {MAX_CONFIG_BYTES}).",
                    meta.len()
                ));
            }
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(format!("Config path '{}': {e}", canonical.display())),
    };
    if require_existing_parent && !exists {
        let parent = canonical
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        match fs::metadata(&parent) {
            Ok(m) if m.is_dir() => {}
            _ => {
                return Err(format!(
                    "Config directory '{}' does not exist.",
                    parent.display()
                ))
            }
        }
    }
    Ok(canonical)
}

/// Read a config file with a hard byte limit. Checks metadata first (fast
/// reject of oversized files) and then reads at most `MAX_CONFIG_BYTES + 1`
/// bytes so a file that grows during the read is also rejected.
fn read_config_text(path: &Path) -> anyhow::Result<String> {
    use std::io::Read;
    let file = fs::File::open(path)?;
    if let Ok(meta) = file.metadata() {
        if meta.is_file() && meta.len() > MAX_CONFIG_BYTES as u64 {
            anyhow::bail!(
                "Config file is too large ({} bytes, max {MAX_CONFIG_BYTES}).",
                meta.len()
            );
        }
    }
    let mut limited = file.take(MAX_CONFIG_BYTES as u64 + 1);
    let mut buf = Vec::new();
    limited.read_to_end(&mut buf)?;
    if buf.len() > MAX_CONFIG_BYTES {
        anyhow::bail!(
            "Config file is too large (more than {MAX_CONFIG_BYTES} bytes, max {MAX_CONFIG_BYTES})."
        );
    }
    String::from_utf8(buf).map_err(|e| anyhow::anyhow!("config is not valid UTF-8: {e}"))
}

pub fn load_config(path: &Path) -> anyhow::Result<AppConfig> {
    let text = read_config_text(path)?;
    let mut cfg = parse_config_str(&text, MAX_PROFILES_FILE)?;
    cfg.sanitize();
    let migrated = migrate_config(&mut cfg);
    if migrated {
        cfg.sanitize();
    }
    Ok(cfg)
}

/// Load a config without sanitizing it, for explicit validation/reporting.
pub fn load_config_raw(path: &Path) -> anyhow::Result<AppConfig> {
    let text = read_config_text(path)?;
    parse_config_str(&text, MAX_PROFILES_FILE)
}

/// Validate the file as stored on disk (before load-time sanitization masks
/// out-of-range or non-finite values). A missing file validates as empty.
pub fn validate_config_file(path: &Path) -> anyhow::Result<Vec<String>> {
    let text = match read_config_text(path) {
        Ok(text) => text,
        Err(e) => {
            if e.downcast_ref::<std::io::Error>()
                .map(|io| io.kind() == std::io::ErrorKind::NotFound)
                .unwrap_or(false)
            {
                return Ok(Vec::new());
            }
            return Err(e);
        }
    };
    let cfg = parse_config_str(&text, MAX_PROFILES_FILE)?;
    Ok(validate_config(&cfg))
}

/// Atomically save a config:
///  - resolves symlinks so the live link is preserved
///  - sanitizes a copy and stamps the effective version
///  - writes a unique O_EXCL|O_NOFOLLOW temp file beside the target,
///    preserving the old file's mode/owner and fsyncing before rename
///  - snapshots the previous file as `.bak` via hard link (no ENOENT window)
///  - fsyncs the parent directory after the atomic rename.
pub fn save_config(cfg: &AppConfig, path: &Path) -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::os::unix::io::AsRawFd;

    if cfg.profiles.len() > MAX_PROFILES_FILE {
        anyhow::bail!(
            "too many profiles: {} (maximum {MAX_PROFILES_FILE}); refusing to save",
            cfg.profiles.len()
        );
    }

    let target: PathBuf = match fs::canonicalize(path) {
        Ok(p) => p,
        Err(_) => path.to_path_buf(),
    };
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_path_buf());
    if let Some(parent) = &parent {
        fs::create_dir_all(parent)?;
    }

    let mut cleaned = cfg.clone();
    for dp in &mut cleaned.profiles {
        dp.sanitize();
    }
    cleaned.version = effective_version(&cleaned);
    let mut text = serde_json::to_string_pretty(&cleaned)?;
    text.push('\n');
    if text.len() > MAX_CONFIG_BYTES {
        anyhow::bail!(
            "Config is too large to save ({} bytes, max {MAX_CONFIG_BYTES}).",
            text.len()
        );
    }

    // Preserve permission bits and ownership of an existing regular file.
    let mut mode: u32 = 0o600;
    let mut keep_owner: Option<(u32, u32)> = None;
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_file() {
            mode = meta.mode() & 0o777;
            keep_owner = Some((meta.uid(), meta.gid()));
        }
    }

    fn append_suffix(p: &Path, suffix: &str) -> PathBuf {
        let mut os = p.as_os_str().to_os_string();
        os.push(suffix);
        PathBuf::from(os)
    }

    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = append_suffix(&target, &format!(".{pid}.{seq}.tmp"));

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true).mode(mode).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = opts.open(&tmp_path).map_err(|e| {
        anyhow::anyhow!("cannot write temp config {}: {e}", tmp_path.display())
    })?;

    let write_result: anyhow::Result<()> = (|| {
        let fd = file.as_raw_fd();
        // fchmod applies the exact preserved mode past the process umask.
        unsafe {
            let _ = libc::fchmod(fd, mode as libc::mode_t);
            if let Some((uid, gid)) = keep_owner {
                let _ = libc::fchown(fd, uid, gid);
            }
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    // One generation of history: hard-link the old inode to a private name,
    // then rename over `.bak` (replaces a symlink entry without following it).
    if target.exists() {
        let bak_path = append_suffix(&target, ".bak");
        let bak_tmp = append_suffix(&target, &format!(".{pid}.{seq}.bak.tmp"));
        let _ = fs::remove_file(&bak_tmp);
        if fs::hard_link(&target, &bak_tmp).is_ok() {
            if fs::rename(&bak_tmp, &bak_path).is_err() {
                let _ = fs::remove_file(&bak_tmp);
            }
        }
    }

    if let Err(e) = fs::rename(&tmp_path, &target) {
        let _ = fs::remove_file(&tmp_path);
        anyhow::bail!("cannot replace config file {}: {e}", target.display());
    }

    // Best-effort directory fsync so the rename itself is durable.
    let dir_path = parent.unwrap_or_else(|| PathBuf::from("."));
    if let Ok(dir) = fs::File::open(&dir_path) {
        let _ = dir.sync_all();
    }
    Ok(())
}

pub fn profile_to_json(p: &DeviceProfile) -> Result<String, serde_json::Error> {
    // Single-line form: `export` emits one profile per line (line-stream), so
    // pretty-printing here would break `export | import` round-trips.
    serde_json::to_string(p)
}

pub fn profile_from_json(s: &str) -> Result<DeviceProfile, serde_json::Error> {
    let mut p: DeviceProfile = serde_json::from_str(s)?;
    p.sanitize();
    Ok(p)
}

pub fn app_config_to_json(cfg: &AppConfig) -> Result<String, serde_json::Error> {
    let mut out = cfg.clone();
    out.version = effective_version(cfg);
    serde_json::to_string_pretty(&out)
}

pub fn app_config_from_json(s: &str) -> anyhow::Result<AppConfig> {
    let mut cfg = parse_config_str(s, MAX_PROFILES)?;
    cfg.sanitize();
    let migrated = migrate_config(&mut cfg);
    if migrated {
        cfg.sanitize();
    }
    Ok(cfg)
}

// ── Original Windows RawAccel settings.json conversion ─────────────────────
//
// The original Windows wrapper uses Newtonsoft property names (spaces, long
// descriptive strings, camelCase device config) and its own enum spellings
// (`lut`, `in_out`/`input`/`output`). These helpers convert between that
// schema and the Rust AppConfig without disturbing the native Rust schema.

fn windows_keys<'a>(m: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    for k in keys {
        if let Some(v) = m.get(*k) {
            if !v.is_null() {
                return Some(v);
            }
        }
    }
    None
}

fn json_bool(v: Option<&Value>, def: bool, name: &str) -> anyhow::Result<bool> {
    match v {
        None => Ok(def),
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::Number(n)) => match n.as_f64() {
            Some(f) if f == 0.0 => Ok(false),
            Some(f) if f == 1.0 => Ok(true),
            _ => anyhow::bail!("'{name}' must be a boolean or 0/1"),
        },
        Some(_) => anyhow::bail!("'{name}' must be a boolean"),
    }
}

fn json_i32(v: Option<&Value>, name: &str) -> anyhow::Result<Option<i32>> {
    let Some(v) = v else { return Ok(None) };
    if let Some(i) = v.as_i64() {
        return Ok(Some(i.clamp(i32::MIN as i64, i32::MAX as i64) as i32));
    }
    if let Some(f) = v.as_f64() {
        if !f.is_finite() {
            anyhow::bail!("'{name}' must be finite");
        }
        return Ok(Some(f.clamp(i32::MIN as f64, i32::MAX as f64) as i32));
    }
    anyhow::bail!("'{name}' must be a number")
}

fn set_json_f64(
    field: &mut f64,
    m: &Map<String, Value>,
    keys: &[&str],
) -> anyhow::Result<()> {
    if let Some(v) = windows_keys(m, keys) {
        let n = v
            .as_f64()
            .filter(|f| f.is_finite())
            .ok_or_else(|| anyhow::anyhow!("'{}' must be a finite number", keys[0]))?;
        *field = n;
    }
    Ok(())
}

fn parse_windows_vec2(v: Option<&Value>, def: Vec2d, name: &str) -> anyhow::Result<Vec2d> {
    let mut out = def;
    match v {
        None => {}
        Some(Value::Object(m)) => {
            if let Some(x) = windows_keys(m, &["x", "X"]) {
                let n = x
                    .as_f64()
                    .filter(|f| f.is_finite())
                    .ok_or_else(|| anyhow::anyhow!("'{name}.x' must be a finite number"))?;
                out.x = n;
            }
            if let Some(y) = windows_keys(m, &["y", "Y"]) {
                let n = y
                    .as_f64()
                    .filter(|f| f.is_finite())
                    .ok_or_else(|| anyhow::anyhow!("'{name}.y' must be a finite number"))?;
                out.y = n;
            }
        }
        Some(Value::Array(a)) => {
            if let Some(x) = a.first() {
                let n = x
                    .as_f64()
                    .filter(|f| f.is_finite())
                    .ok_or_else(|| anyhow::anyhow!("'{name}[0]' must be a finite number"))?;
                out.x = n;
            }
            if let Some(y) = a.get(1) {
                let n = y
                    .as_f64()
                    .filter(|f| f.is_finite())
                    .ok_or_else(|| anyhow::anyhow!("'{name}[1]' must be a finite number"))?;
                out.y = n;
            }
        }
        Some(_) => anyhow::bail!("'{name}' must be an object or a two-element array"),
    }
    Ok(out)
}

// Original RawAccel uses Newtonsoft `[JsonProperty]` names for these three
// fields; the simpler camelCase names are kept as import aliases for configs
// written by earlier versions of this port or hand-edited files.
const WIN_KEY_POLL_TIME_LOCK: &str = "Use constant time interval based on polling rate";
const WIN_KEY_DPI: &str = "DPI (normalizes input speed unit: counts/ms -> in/s)";
const WIN_KEY_POLLING_RATE: &str = "Polling rate Hz (keep at 0 for automatic adjustment)";

fn parse_windows_device_config(
    v: Option<&Value>,
    base: &DeviceConfig,
) -> anyhow::Result<DeviceConfig> {
    let mut dc = base.clone();
    let Some(raw) = v else {
        return Ok(dc);
    };
    let m = raw
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("device config must be an object"))?;
    dc.disable = json_bool(windows_keys(m, &["disable"]), dc.disable, "disable")?;
    dc.set_extra_info = json_bool(
        windows_keys(m, &["setExtraInfo", "set_extra_info"]),
        dc.set_extra_info,
        "setExtraInfo",
    )?;
    dc.poll_time_lock = json_bool(
        windows_keys(
            m,
            &[WIN_KEY_POLL_TIME_LOCK, "pollTimeLock", "poll_time_lock"],
        ),
        dc.poll_time_lock,
        WIN_KEY_POLL_TIME_LOCK,
    )?;
    if let Some(i) = json_i32(windows_keys(m, &[WIN_KEY_DPI, "dpi"]), WIN_KEY_DPI)? {
        dc.dpi = i;
    }
    if let Some(i) = json_i32(
        windows_keys(m, &[WIN_KEY_POLLING_RATE, "pollingRate", "polling_rate"]),
        WIN_KEY_POLLING_RATE,
    )? {
        dc.polling_rate = i;
    }
    set_json_f64(&mut dc.minimum_time, m, &["minimumTime", "minimum_time"])?;
    set_json_f64(&mut dc.maximum_time, m, &["maximumTime", "maximum_time"])?;
    Ok(dc)
}

fn parse_windows_mode(s: &str) -> anyhow::Result<AccelMode> {
    Ok(match s.to_ascii_lowercase().as_str() {
        "classic" => AccelMode::Classic,
        "jump" => AccelMode::Jump,
        "natural" => AccelMode::Natural,
        "synchronous" => AccelMode::Synchronous,
        "power" => AccelMode::Power,
        "lut" | "lookup" => AccelMode::Lookup,
        "noaccel" => AccelMode::Noaccel,
        _ => anyhow::bail!("unknown accel mode: '{s}'"),
    })
}

fn parse_windows_cap_mode(s: &str) -> anyhow::Result<CapMode> {
    Ok(match s.to_ascii_lowercase().as_str() {
        "in_out" | "io" => CapMode::Io,
        "input" | "in" => CapMode::In,
        "output" | "out" => CapMode::Out,
        _ => anyhow::bail!("unknown cap mode: '{s}'"),
    })
}

fn parse_windows_accel_args(v: Option<&Value>) -> anyhow::Result<AccelArgs> {
    let mut a = AccelArgs::default();
    let Some(raw) = v else {
        return Ok(a);
    };
    let m = raw
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("accel arguments must be an object"))?;
    if let Some(mv) = windows_keys(m, &["mode"]) {
        let s = mv
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("accel mode must be a string"))?;
        a.mode = parse_windows_mode(s)?;
    }
    a.gain = json_bool(
        windows_keys(m, &["Gain / Velocity", "gain"]),
        a.gain,
        "Gain / Velocity",
    )?;
    set_json_f64(&mut a.input_offset, m, &["inputOffset", "input_offset"])?;
    set_json_f64(&mut a.output_offset, m, &["outputOffset", "output_offset"])?;
    set_json_f64(&mut a.acceleration, m, &["acceleration"])?;
    set_json_f64(&mut a.decay_rate, m, &["decayRate", "decay_rate"])?;
    set_json_f64(&mut a.gamma, m, &["gamma"])?;
    set_json_f64(&mut a.motivity, m, &["motivity"])?;
    set_json_f64(
        &mut a.exponent_classic,
        m,
        &["exponentClassic", "exponent_classic"],
    )?;
    set_json_f64(&mut a.scale, m, &["scale"])?;
    set_json_f64(
        &mut a.exponent_power,
        m,
        &["exponentPower", "exponent_power"],
    )?;
    set_json_f64(&mut a.limit, m, &["limit"])?;
    set_json_f64(&mut a.sync_speed, m, &["syncSpeed", "sync_speed"])?;
    set_json_f64(&mut a.smooth, m, &["smooth"])?;
    a.cap = parse_windows_vec2(
        windows_keys(m, &["Cap / Jump", "cap"]),
        a.cap,
        "Cap / Jump",
    )?;
    if let Some(cv) = windows_keys(m, &["Cap mode", "capMode", "cap_mode"]) {
        let s = cv
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("cap mode must be a string"))?;
        a.cap_mode_val = parse_windows_cap_mode(s)?;
    }
    if let Some(dv) = windows_keys(m, &["data", "lut_data"]) {
        let arr = dv
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("LUT data must be an array"))?;
        a.data = Vec::with_capacity(arr.len());
        for (i, item) in arr.iter().enumerate() {
            let num = item
                .as_f64()
                .filter(|f| f.is_finite())
                .ok_or_else(|| anyhow::anyhow!("LUT data entry {i} must be a finite number"))?;
            let f = num as f32;
            if !f.is_finite() {
                anyhow::bail!("LUT data entry {i} is outside the float range");
            }
            a.data.push(f);
        }
        // Original C# OnDeserialized sets length = data.Length (raw floats).
        a.length = a.data.len().min(i32::MAX as usize) as i32;
    } else if let Some(i) = json_i32(
        windows_keys(m, &["length", "lut_length"]),
        "lut_length",
    )? {
        a.length = i;
    }
    Ok(a)
}

fn parse_windows_speed_args(v: Option<&Value>) -> anyhow::Result<SpeedArgs> {
    let mut s = SpeedArgs::default();
    let Some(raw) = v else {
        return Ok(s);
    };
    let m = raw
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("input speed arguments must be an object"))?;
    s.whole = json_bool(
        windows_keys(
            m,
            &[
                "Whole/combined accel (set false for 'by component' mode)",
                "combineMagnitudes",
                "whole",
            ],
        ),
        s.whole,
        "combineMagnitudes",
    )?;
    set_json_f64(&mut s.lp_norm, m, &["lpNorm", "lp_norm"])?;
    set_json_f64(
        &mut s.input_speed_smooth_halflife,
        m,
        &[
            "Time in ms after which an input is weighted at half its original value.",
            "inputSmoothHalflife",
            "input_speed_smooth_halflife",
        ],
    )?;
    set_json_f64(
        &mut s.scale_smooth_halflife,
        m,
        &[
            "Time in ms after which scale is weighted at half its original value.",
            "scaleSmoothHalflife",
            "scale_smooth_halflife",
        ],
    )?;
    set_json_f64(
        &mut s.output_speed_smooth_halflife,
        m,
        &[
            "Time in ms after which an output is weighted at half its original value.",
            "outputSmoothHalflife",
            "output_speed_smooth_halflife",
        ],
    )?;
    Ok(s)
}

fn parse_windows_profile(v: &Value) -> anyhow::Result<Profile> {
    let m = v
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("profile must be an object"))?;
    let mut p = Profile::default();
    if let Some(nv) = windows_keys(m, &["name"]) {
        p.name = nv
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("profile name must be a string"))?
            .to_string();
    }
    p.domain_weights = parse_windows_vec2(
        windows_keys(
            m,
            &[
                "Stretches domain for horizontal vs vertical inputs",
                "domainXY",
                "domain_weights",
            ],
        ),
        p.domain_weights,
        "domainXY",
    )?;
    p.range_weights = parse_windows_vec2(
        windows_keys(
            m,
            &[
                "Stretches accel range for horizontal vs vertical inputs",
                "rangeXY",
                "range_weights",
            ],
        ),
        p.range_weights,
        "rangeXY",
    )?;
    p.accel_x = parse_windows_accel_args(windows_keys(
        m,
        &[
            "Whole or horizontal accel parameters",
            "argsX",
            "accel_x",
        ],
    ))?;
    p.accel_y = parse_windows_accel_args(windows_keys(
        m,
        &["Vertical accel parameters", "argsY", "accel_y"],
    ))?;
    p.speed_processor_args = parse_windows_speed_args(windows_keys(
        m,
        &[
            "Input speed calculation parameters",
            "inputSpeedArgs",
            "speed_processor_args",
            "speed_processor",
        ],
    ))?;
    set_json_f64(&mut p.output_dpi, m, &["Output DPI", "outputDPI", "output_dpi"])?;
    set_json_f64(
        &mut p.yx_output_dpi_ratio,
        m,
        &[
            "Y/X output DPI ratio (vertical sens multiplier)",
            "yxOutputDPIRatio",
            "yx_output_dpi_ratio",
        ],
    )?;
    set_json_f64(
        &mut p.lr_output_dpi_ratio,
        m,
        &[
            "L/R output DPI ratio (left sens multiplier)",
            "lrOutputDPIRatio",
            "lr_output_dpi_ratio",
        ],
    )?;
    set_json_f64(
        &mut p.ud_output_dpi_ratio,
        m,
        &[
            "U/D output DPI ratio (up sens multiplier)",
            "udOutputDPIRatio",
            "ud_output_dpi_ratio",
        ],
    )?;
    set_json_f64(
        &mut p.degrees_rotation,
        m,
        &["Degrees of rotation", "rotation", "degrees_rotation"],
    )?;
    set_json_f64(
        &mut p.degrees_snap,
        m,
        &[
            "Degrees of angle snapping",
            "snap",
            "degrees_snap",
        ],
    )?;
    set_json_f64(
        &mut p.speed_max,
        m,
        &["Input Speed Cap", "maximumSpeed", "speed_max"],
    )?;
    set_json_f64(&mut p.speed_min, m, &["minimumSpeed", "speed_min"])?;
    Ok(p)
}

/// Convert an original Windows RawAccel `settings.json` string into the Rust
/// config schema. Returns an error (including validation errors) instead of
/// silently accepting a broken config, mirroring RawAccel's `DriverConfig.Convert`.
pub fn from_windows_json(s: &str) -> anyhow::Result<AppConfig> {
    let value: Value = serde_json::from_str(s)?;
    let obj = value
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("settings root must be a JSON object"))?;

    let default_dc = parse_windows_device_config(
        windows_keys(obj, &["defaultDeviceConfig", "default_device_config"]),
        &DeviceConfig::default(),
    )?;

    let mut profiles: Vec<DeviceProfile> = Vec::new();
    if let Some(pv) = windows_keys(obj, &["profiles"]) {
        let arr = pv
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("profiles must be an array"))?;
        for pj in arr {
            let mut prof = parse_windows_profile(pj)?;
            if prof.name.is_empty() {
                prof.name = "default".to_string();
            }
            profiles.push(DeviceProfile {
                device_id: String::new(),
                name: prof.name.clone(),
                dev_cfg: default_dc.clone(),
                prof,
                match_app: String::new(),
            });
        }
    }
    if profiles.is_empty() {
        let prof = Profile::default();
        profiles.push(DeviceProfile {
            device_id: String::new(),
            name: "default".to_string(),
            dev_cfg: default_dc.clone(),
            prof,
            match_app: String::new(),
        });
    }

    if let Some(dv) = windows_keys(obj, &["devices"]) {
        if let Some(arr) = dv.as_array() {
            for dev in arr {
                let Some(dm) = dev.as_object() else { continue };
                let id = windows_keys(dm, &["id", "device_id"])
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if id.is_empty() {
                    // Placeholder entry for the default/all-devices bucket.
                    continue;
                }
                let profile_name = windows_keys(dm, &["profile"])
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let base_idx = profiles
                    .iter()
                    .position(|p| p.name == profile_name)
                    .or_else(|| profiles.iter().position(|p| p.prof.name == profile_name))
                    .unwrap_or(0);
                let mut clone = profiles[base_idx].clone();
                clone.device_id = id.clone();
                clone.dev_cfg = parse_windows_device_config(
                    windows_keys(dm, &["config", "dev_cfg"]),
                    &default_dc,
                )?;
                let base_name = windows_keys(dm, &["name"])
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| clone.name.clone());
                let mut candidate = base_name.clone();
                let mut n = 1usize;
                while profiles.iter().any(|p| p.name == candidate) {
                    candidate = format!("{base_name} [{n}]");
                    n += 1;
                }
                clone.name = candidate;
                profiles.push(clone);
            }
        }
    }

    let active_profile = profiles[0].name.clone();
    let mut cfg = AppConfig {
        profiles,
        active_profile,
        use_raw_input: true,
        version: windows_keys(obj, &["version"])
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| RAWACCEL_VERSION.to_string()),
    };
    let errors = validate_config(&cfg);
    if !errors.is_empty() {
        anyhow::bail!("invalid RawAccel settings: {}", errors.join("; "));
    }
    cfg.sanitize();
    Ok(cfg)
}

fn windows_vec2_json(v: Vec2d) -> Value {
    serde_json::json!({ "x": v.x, "y": v.y })
}

fn windows_device_config_json(dc: &DeviceConfig) -> Value {
    let mut m = Map::new();
    m.insert("disable".into(), Value::Bool(dc.disable));
    m.insert("setExtraInfo".into(), Value::Bool(dc.set_extra_info));
    m.insert(
        WIN_KEY_POLL_TIME_LOCK.into(),
        Value::Bool(dc.poll_time_lock),
    );
    m.insert(WIN_KEY_DPI.into(), Value::from(dc.dpi));
    m.insert(WIN_KEY_POLLING_RATE.into(), Value::from(dc.polling_rate));
    m.insert("minimumTime".into(), Value::from(dc.minimum_time));
    m.insert("maximumTime".into(), Value::from(dc.maximum_time));
    Value::Object(m)
}

fn accel_mode_to_windows(m: AccelMode) -> &'static str {
    match m {
        AccelMode::Classic => "classic",
        AccelMode::Jump => "jump",
        AccelMode::Natural => "natural",
        AccelMode::Synchronous => "synchronous",
        AccelMode::Power => "power",
        AccelMode::Lookup => "lut",
        AccelMode::Noaccel => "noaccel",
    }
}

fn cap_mode_to_windows(c: CapMode) -> &'static str {
    match c {
        CapMode::Io => "in_out",
        CapMode::In => "input",
        CapMode::Out => "output",
    }
}

fn windows_accel_args_json(a: &AccelArgs) -> Value {
    let n = (a.length.max(0) as usize)
        .min(a.data.len())
        .min(LUT_RAW_DATA_CAPACITY);
    let data: Vec<Value> = a.data[..n]
        .iter()
        .map(|v| serde_json::json!(*v as f64))
        .collect();
    serde_json::json!({
        "mode": accel_mode_to_windows(a.mode),
        "Gain / Velocity": a.gain,
        "inputOffset": a.input_offset,
        "outputOffset": a.output_offset,
        "acceleration": a.acceleration,
        "decayRate": a.decay_rate,
        "gamma": a.gamma,
        "motivity": a.motivity,
        "exponentClassic": a.exponent_classic,
        "scale": a.scale,
        "exponentPower": a.exponent_power,
        "limit": a.limit,
        "syncSpeed": a.sync_speed,
        "smooth": a.smooth,
        "Cap / Jump": windows_vec2_json(a.cap),
        "Cap mode": cap_mode_to_windows(a.cap_mode_val),
        "data": data,
    })
}

fn windows_speed_args_json(s: &SpeedArgs) -> Value {
    serde_json::json!({
        "Whole/combined accel (set false for 'by component' mode)": s.whole,
        "lpNorm": s.lp_norm,
        "Time in ms after which an input is weighted at half its original value.": s.input_speed_smooth_halflife,
        "Time in ms after which scale is weighted at half its original value.": s.scale_smooth_halflife,
        "Time in ms after which an output is weighted at half its original value.": s.output_speed_smooth_halflife,
    })
}

fn windows_profile_json(p: &Profile, name: &str) -> Value {
    serde_json::json!({
        "name": name,
        "Stretches domain for horizontal vs vertical inputs": windows_vec2_json(p.domain_weights),
        "Stretches accel range for horizontal vs vertical inputs": windows_vec2_json(p.range_weights),
        "Whole or horizontal accel parameters": windows_accel_args_json(&p.accel_x),
        "Vertical accel parameters": windows_accel_args_json(&p.accel_y),
        "Input speed calculation parameters": windows_speed_args_json(&p.speed_processor_args),
        "Output DPI": p.output_dpi,
        "Y/X output DPI ratio (vertical sens multiplier)": p.yx_output_dpi_ratio,
        "L/R output DPI ratio (left sens multiplier)": p.lr_output_dpi_ratio,
        "U/D output DPI ratio (up sens multiplier)": p.ud_output_dpi_ratio,
        "Degrees of rotation": p.degrees_rotation,
        "Degrees of angle snapping": p.degrees_snap,
        "Input Speed Cap": p.speed_max,
    })
}

/// Convert a Rust config into the original Windows RawAccel `settings.json`
/// JSON value. The active Rust profile is emitted first because original
/// RawAccel treats `profiles[0]` as the active profile; other profiles retain
/// their relative order.
pub fn to_windows_value(cfg: &AppConfig) -> Value {
    let fallback = DeviceProfile::default();
    let base_idx = cfg
        .profiles
        .iter()
        .position(|p| p.name == cfg.active_profile)
        .unwrap_or(0);
    let base_dc = cfg
        .profiles
        .get(base_idx)
        .map(|p| p.dev_cfg.clone())
        .unwrap_or_default();

    let mut ordered: Vec<&DeviceProfile> = Vec::with_capacity(cfg.profiles.len());
    if let Some(p) = cfg.profiles.get(base_idx) {
        ordered.push(p);
    }
    for (i, p) in cfg.profiles.iter().enumerate() {
        if i != base_idx {
            ordered.push(p);
        }
    }
    if ordered.is_empty() {
        ordered.push(&fallback);
    }

    let profiles: Vec<Value> = ordered
        .iter()
        .map(|p| {
            let name: &str = if !p.name.is_empty() {
                p.name.as_str()
            } else if !p.prof.name.is_empty() {
                p.prof.name.as_str()
            } else {
                "default"
            };
            windows_profile_json(&p.prof, name)
        })
        .collect();

    let devices: Vec<Value> = ordered
        .iter()
        .filter(|p| !p.device_id.is_empty())
        .map(|p| {
            let name: &str = if !p.name.is_empty() {
                p.name.as_str()
            } else if !p.prof.name.is_empty() {
                p.prof.name.as_str()
            } else {
                "default"
            };
            serde_json::json!({
                "name": p.name,
                "profile": name,
                "id": p.device_id,
                "config": windows_device_config_json(&p.dev_cfg),
            })
        })
        .collect();

    let version = if cfg.version.is_empty() {
        RAWACCEL_VERSION
    } else {
        cfg.version.as_str()
    };
    serde_json::json!({
        "version": version,
        "defaultDeviceConfig": windows_device_config_json(&base_dc),
        "profiles": profiles,
        "devices": devices,
    })
}

pub fn to_windows_json(cfg: &AppConfig) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(&to_windows_value(cfg))
}
