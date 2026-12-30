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
        if self.name.len() > MAX_NAME_LEN { self.name.truncate(MAX_NAME_LEN); }
        fn finite_or(v: f64, def: f64) -> f64 { if v.is_finite() { v } else { def } }
        self.domain_weights.x = finite_or(self.domain_weights.x, 1.0).clamp(0.0, 100.0);
        self.domain_weights.y = finite_or(self.domain_weights.y, 1.0).clamp(0.0, 100.0);
        self.range_weights.x = finite_or(self.range_weights.x, 1.0).clamp(0.0, 100.0);
        self.range_weights.y = finite_or(self.range_weights.y, 1.0).clamp(0.0, 100.0);
        self.output_dpi = finite_or(self.output_dpi, NORMALIZED_DPI).clamp(1.0, 100000.0);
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

    /// Mirrors the original `DeviceSetup` driver logic:
    /// `keep_time = !(poll_time_lock && rate_given)`;
    /// if `keep_time` and a rate is given, `clamp.min` is overwritten with
    /// `1000 / polling_rate`; otherwise `poll_time_lock` fixes the interval.
    pub fn time_policy(&self) -> DeviceTimePolicy {
        let rate_given = self.polling_rate > 0;
        let keep_time = !(self.poll_time_lock && rate_given);
        if keep_time {
            let min_time = if rate_given {
                1000.0 / self.polling_rate as f64
            } else {
                self.minimum_time
            };
            DeviceTimePolicy {
                keep_time: true,
                min_time,
                max_time: self.maximum_time.max(min_time),
            }
        } else {
            let interval = 1000.0 / self.polling_rate as f64;
            DeviceTimePolicy {
                keep_time: false,
                min_time: interval,
                max_time: interval,
            }
        }
    }

    /// Convert a raw timing delta into the modifier time argument (ms).
    /// Non-finite input falls back to the policy minimum; when the policy is a
    /// fixed polling interval the result is always that interval.
    pub fn effective_time_ms(&self, raw_dt_ms: f64) -> f64 {
        let policy = self.time_policy();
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
    } else if p.output_dpi == 0.0 {
        err("output DPI is 0");
    } else if p.output_dpi < 0.0 {
        err("output DPI must be positive");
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
pub fn validate_config_json(text: &str) -> Result<Vec<String>, serde_json::Error> {
    let cfg: AppConfig = serde_json::from_str(text)?;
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

pub fn load_config(path: &Path) -> anyhow::Result<AppConfig> {
    let text = fs::read_to_string(path)?;
    let mut cfg: AppConfig = serde_json::from_str(&text)?;
    cfg.sanitize();
    Ok(cfg)
}

/// Load a config without sanitizing it, for explicit validation/reporting.
pub fn load_config_raw(path: &Path) -> anyhow::Result<AppConfig> {
    let text = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

/// Validate the file as stored on disk (before load-time sanitization masks
/// out-of-range or non-finite values). A missing file validates as empty.
pub fn validate_config_file(path: &Path) -> anyhow::Result<Vec<String>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let cfg: AppConfig = serde_json::from_str(&text)?;
    Ok(validate_config(&cfg))
}

pub fn save_config(cfg: &AppConfig, path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(cfg)?;
    fs::write(&tmp, text)?;
    fs::rename(tmp, path)?;
    Ok(())
}

pub fn profile_to_json(p: &DeviceProfile) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(p)
}

pub fn profile_from_json(s: &str) -> Result<DeviceProfile, serde_json::Error> {
    let mut p: DeviceProfile = serde_json::from_str(s)?;
    p.sanitize();
    Ok(p)
}

pub fn app_config_to_json(cfg: &AppConfig) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(cfg)
}

pub fn app_config_from_json(s: &str) -> Result<AppConfig, serde_json::Error> {
    let mut cfg: AppConfig = serde_json::from_str(s)?;
    cfg.sanitize();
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
