use crate::math::Vec2d;
use serde::{Deserialize, Serialize};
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
    Lookup,
    Noaccel,
}
impl Default for AccelMode {
    fn default() -> Self { Self::Noaccel }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CapMode {
    #[serde(rename = "io")]
    Io,
    #[serde(rename = "in")]
    In,
    #[serde(rename = "out")]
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
        self.degrees_snap = finite_or(self.degrees_snap, 0.0).clamp(0.0, 90.0);
        self.speed_min = finite_or(self.speed_min, 0.0).clamp(0.0, SPEED_MAX);
        self.speed_max = finite_or(self.speed_max, 0.0).clamp(0.0, SPEED_MAX);
        if self.speed_max > 0.0 && self.speed_max < self.speed_min { self.speed_max = self.speed_min; }
        self.accel_x.sanitize();
        self.accel_y.sanitize();
        self.speed_processor_args.sanitize();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    pub disable: bool,
    #[serde(default = "default_800")]
    pub dpi: i32,
    #[serde(default = "default_1000")]
    pub polling_rate: i32,
}
impl Default for DeviceConfig {
    fn default() -> Self { Self { disable: false, dpi: 800, polling_rate: 1000 } }
}
impl DeviceConfig {
    pub fn sanitize(&mut self) {
        self.dpi = self.dpi.clamp(1, 100000);
        self.polling_rate = self.polling_rate.clamp(1, 8000);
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
