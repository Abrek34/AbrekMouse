use crate::config::{AccelArgs, AccelMode, CapMode, SpeedArgs, LUT_RAW_DATA_CAPACITY};
use crate::math::{lerp, lp_distance, magnitude, maxsd, minsd, Vec2d};

pub const MAX_NORM: f64 = 16.0;

fn flush_subnormal(v: f64) -> f64 {
    if !v.is_finite() { return 0.0; }
    if v.abs() < f64::MIN_POSITIVE { 0.0 } else { v }
}

#[derive(Debug, Clone, Default)]
pub struct SimpleEmaSmoother {
    window_coefficient: f64,
    cutoff_coefficient: f64,
    window_log2: f64,
    cutoff_log2: f64,
    window_total: f64,
    cutoff_total: f64,
}
impl SimpleEmaSmoother {
    pub fn init_coeff(&mut self, half_life: f64) {
        self.window_coefficient = if half_life > 0.0 { 0.5f64.powf(1.0 / half_life) } else { 0.0 };
        self.cutoff_coefficient = 1.0 - (1.0 - self.window_coefficient).sqrt();
        self.window_log2 = self.window_coefficient.log2();
        self.cutoff_log2 = self.cutoff_coefficient.log2();
    }
    pub fn reset(&mut self) { self.window_total = 0.0; self.cutoff_total = 0.0; }
    pub fn init(&mut self, half_life: f64) { self.init_coeff(half_life); self.reset(); }
    pub fn smooth(&mut self, speed: f64, time: f64) -> f64 {
        if !time.is_finite() || time <= 0.0 || !speed.is_finite() { return self.window_total.min(self.cutoff_total); }
        let twc = 1.0 - (self.window_log2 * time).exp2();
        let tcc = 1.0 - (self.cutoff_log2 * time).exp2();
        self.window_total = flush_subnormal(self.window_total + twc * (speed - self.window_total));
        self.cutoff_total = flush_subnormal(self.cutoff_total + tcc * (speed - self.cutoff_total));
        self.window_total.min(self.cutoff_total)
    }
}

#[derive(Debug, Clone, Default)]
pub struct LinearEmaSmoother {
    window_coefficient: f64,
    cutoff_coefficient: f64,
    window_trend_coefficient: f64,
    cutoff_trend_coefficient: f64,
    window_log2: f64,
    cutoff_log2: f64,
    window_trend_log2: f64,
    cutoff_trend_log2: f64,
    window_total: f64,
    cutoff_total: f64,
    window_trend_total: f64,
    cutoff_trend_total: f64,
}
impl LinearEmaSmoother {
    const TREND_DAMPENING: f64 = 0.75;
    const MAX_TREND_SLOPE: f64 = 1e6;
    pub fn init_coeff(&mut self, half_life: f64, trend_half_life: f64) {
        self.window_coefficient = if half_life > 0.0 { 0.5f64.powf(1.0 / half_life) } else { 0.0 };
        self.window_trend_coefficient = if trend_half_life > 0.0 { 0.5f64.powf(1.0 / trend_half_life) } else { 0.0 };
        self.cutoff_coefficient = 1.0 - (1.0 - self.window_coefficient).sqrt();
        self.cutoff_trend_coefficient = 1.0 - (1.0 - self.window_trend_coefficient).sqrt();
        self.window_log2 = self.window_coefficient.log2();
        self.cutoff_log2 = self.cutoff_coefficient.log2();
        self.window_trend_log2 = self.window_trend_coefficient.log2();
        self.cutoff_trend_log2 = self.cutoff_trend_coefficient.log2();
    }
    pub fn reset(&mut self) { *self = Self { window_coefficient:self.window_coefficient, cutoff_coefficient:self.cutoff_coefficient, window_trend_coefficient:self.window_trend_coefficient, cutoff_trend_coefficient:self.cutoff_trend_coefficient, window_log2:self.window_log2, cutoff_log2:self.cutoff_log2, window_trend_log2:self.window_trend_log2, cutoff_trend_log2:self.cutoff_trend_log2, ..Default::default() }; }
    pub fn init(&mut self, half_life: f64, trend_half_life: f64) { self.init_coeff(half_life, trend_half_life); self.window_total=0.0; self.cutoff_total=0.0; self.window_trend_total=0.0; self.cutoff_trend_total=0.0; }
    pub fn smooth(&mut self, speed: f64, time: f64) -> f64 {
        if !time.is_finite() || time <= 0.0 || !speed.is_finite() { return self.window_total.min(self.cutoff_total); }
        let twc = 1.0 - (self.window_log2 * time).exp2();
        let tcc = 1.0 - (self.cutoff_log2 * time).exp2();
        let twtc = 1.0 - (self.window_trend_log2 * time).exp2();
        let tctc = 1.0 - (self.cutoff_trend_log2 * time).exp2();
        let old_w = self.window_total; let old_c = self.cutoff_total;
        self.window_trend_total *= Self::TREND_DAMPENING;
        self.cutoff_trend_total *= Self::TREND_DAMPENING;
        if speed <= self.window_total && speed <= self.cutoff_total {
            self.window_trend_total *= Self::TREND_DAMPENING;
            self.cutoff_trend_total *= Self::TREND_DAMPENING;
        }
        self.window_total += self.window_trend_total * time;
        self.cutoff_total += self.cutoff_trend_total * time;
        self.window_total += twc * (speed - self.window_total);
        self.cutoff_total += tcc * (speed - self.cutoff_total);
        self.window_total = flush_subnormal(self.window_total.max(0.0));
        self.cutoff_total = flush_subnormal(self.cutoff_total.max(0.0));
        let mut nwt = (self.window_total - old_w) / time;
        let mut nct = (self.cutoff_total - old_c) / time;
        if !nwt.is_finite() || nwt.abs() > Self::MAX_TREND_SLOPE { nwt = 0.0; }
        if !nct.is_finite() || nct.abs() > Self::MAX_TREND_SLOPE { nct = 0.0; }
        self.window_trend_total = flush_subnormal(self.window_trend_total + twtc * (nwt - self.window_trend_total));
        self.cutoff_trend_total = flush_subnormal(self.cutoff_trend_total + tctc * (nct - self.cutoff_trend_total));
        self.window_total.min(self.cutoff_total)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistanceMode { Euclidean, Separate, Max, Lp }

#[derive(Debug, Clone)]
pub struct SpeedProcessor {
    pub args: SpeedArgs,
    pub dist_mode: DistanceMode,
    pub should_smooth_input: bool,
    pub should_smooth_scale: bool,
    pub should_smooth_output: bool,
    pub input_smoother: LinearEmaSmoother,
    pub input_smoother_y: LinearEmaSmoother,
    pub scale_smoother: SimpleEmaSmoother,
    pub scale_smoother_y: SimpleEmaSmoother,
    pub output_smoother: LinearEmaSmoother,
}
impl Default for SpeedProcessor {
    fn default() -> Self {
        let mut sp = Self {
            args: SpeedArgs::default(),
            dist_mode: DistanceMode::Euclidean,
            should_smooth_input: false,
            should_smooth_scale: false,
            should_smooth_output: false,
            input_smoother: LinearEmaSmoother::default(),
            input_smoother_y: LinearEmaSmoother::default(),
            scale_smoother: SimpleEmaSmoother::default(),
            scale_smoother_y: SimpleEmaSmoother::default(),
            output_smoother: LinearEmaSmoother::default(),
        };
        sp.init(&SpeedArgs::default());
        sp
    }
}
impl SpeedProcessor {
    pub const INPUT_TREND_HALFLIFE: f64 = 1.25;
    pub const OUTPUT_TREND_HALFLIFE: f64 = 0.70;
    pub const IPS_FACTOR_MAX: f64 = 1e6;

    pub fn init_coeff(&mut self, args: &SpeedArgs) {
        self.args = args.clone();
        if !args.whole {
            self.dist_mode = DistanceMode::Separate;
        } else if args.lp_norm >= MAX_NORM || args.lp_norm <= 0.0 {
            self.dist_mode = DistanceMode::Max;
        } else if (args.lp_norm - 2.0).abs() > 1e-9 {
            self.dist_mode = DistanceMode::Lp;
        } else {
            self.dist_mode = DistanceMode::Euclidean;
        }
        self.should_smooth_input = args.input_speed_smooth_halflife > 0.0;
        self.should_smooth_scale = args.scale_smooth_halflife > 0.0;
        self.should_smooth_output = args.output_speed_smooth_halflife > 0.0;
        if self.should_smooth_input {
            self.input_smoother.init_coeff(args.input_speed_smooth_halflife, Self::INPUT_TREND_HALFLIFE);
            self.input_smoother_y.init_coeff(args.input_speed_smooth_halflife, Self::INPUT_TREND_HALFLIFE);
        }
        if self.should_smooth_scale {
            self.scale_smoother.init_coeff(args.scale_smooth_halflife);
            self.scale_smoother_y.init_coeff(args.scale_smooth_halflife);
        }
        if self.should_smooth_output { self.output_smoother.init_coeff(args.output_speed_smooth_halflife, Self::OUTPUT_TREND_HALFLIFE); }
    }
    pub fn reset_smoothers(&mut self) {
        self.input_smoother.reset(); self.input_smoother_y.reset();
        self.scale_smoother.reset(); self.scale_smoother_y.reset();
        self.output_smoother.reset();
    }
    pub fn init(&mut self, args: &SpeedArgs) { self.init_coeff(args); self.reset_smoothers(); }
    pub fn calc_speed_whole(&mut self, input: Vec2d, time: f64) -> f64 {
        let mut speed = match self.dist_mode {
            DistanceMode::Max => maxsd(input.x.abs(), input.y.abs()),
            DistanceMode::Lp => lp_distance(input, self.args.lp_norm),
            _ => magnitude(input),
        };
        if time > 0.0 { speed /= time; }
        if self.should_smooth_input { speed = self.input_smoother.smooth(speed, time); }
        speed
    }
}

#[derive(Debug, Clone)]
pub enum AccelImpl {
    NoAccel,
    Classic(Classic),
    Power(Power),
    Natural(Natural),
    Jump(Jump),
    Synchronous(Synchronous),
    Lookup(Lookup),
}

impl AccelImpl {
    pub fn from_args(args: &AccelArgs) -> Self {
        match args.mode {
            AccelMode::Classic => Self::Classic(Classic::new(args)),
            AccelMode::Power => Self::Power(Power::new(args)),
            AccelMode::Natural => Self::Natural(Natural::new(args)),
            AccelMode::Jump => Self::Jump(Jump::new(args)),
            AccelMode::Synchronous => Self::Synchronous(Synchronous::new(args)),
            AccelMode::Lookup => Self::Lookup(Lookup::new(args)),
            AccelMode::Noaccel => Self::NoAccel,
        }
    }

    pub fn apply(&self, speed: f64, args: &AccelArgs) -> f64 {
        match self {
            Self::NoAccel => 1.0,
            Self::Classic(a) => a.apply(speed, args),
            Self::Power(a) => a.apply(speed, args),
            Self::Natural(a) => {
                if natural_gain_ill_conditioned(args, speed) { 1.0 } else { a.apply(speed, args) }
            }
            Self::Jump(a) => a.apply(speed, args),
            Self::Synchronous(a) => a.apply(speed, args),
            Self::Lookup(a) => a.apply(speed, args),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Classic {
    accel_raised: f64,
    gain_mode: bool,
    cap: f64,
    cap_x: f64,
    cap_y: f64,
    constant: f64,
    sign: f64,
}
impl Classic {
    pub fn new(args: &AccelArgs) -> Self {
        let mut s = Self { gain_mode: args.gain, cap: f64::MAX, cap_x: f64::MAX, cap_y: f64::MAX, sign: 1.0, ..Default::default() };
        if args.exponent_classic <= 1.0 {
            s.accel_raised = args.acceleration;
            s.cap = if args.cap.y > 0.0 { (args.cap.y - 1.0).max(0.0) } else { f64::MAX };
            return s;
        }
        if args.gain { s.init_gain(args); } else { s.init_legacy(args); }
        s
    }
    fn base_fn(x: f64, ar: f64, args: &AccelArgs) -> f64 {
        let base = x - args.input_offset;
        let p = if args.exponent_classic == 2.0 { base * base } else { base.powf(args.exponent_classic) };
        if !p.is_finite() { return 0.0; }
        let r = ar * p / x;
        if r.is_finite() { r } else { 0.0 }
    }
    fn base_accel(x: f64, y: f64, args: &AccelArgs) -> f64 {
        let power = args.exponent_classic;
        if power <= 1.0 || x <= args.input_offset { return 0.0; }
        (x * y * (x - args.input_offset).powf(-power)).powf(1.0 / (power - 1.0))
    }
    fn gain(x: f64, accel: f64, power: f64, offset: f64) -> f64 {
        power * (accel * (x - offset)).powf(power - 1.0)
    }
    fn gain_inverse(y: f64, accel: f64, power: f64, offset: f64) -> f64 {
        if accel == 0.0 { return f64::MAX; }
        if power <= 1.0 { return offset; }
        (accel * offset + (y / power).powf(1.0 / (power - 1.0))) / accel
    }
    fn gain_accel(x: f64, y: f64, power: f64, _offset: f64) -> f64 {
        let denom = _offset - x;
        if denom == 0.0 { return 0.0; }
        let mut ex = 1.0 / (power - 1.0);
        if !(ex > 0.0) || ex > 64.0 { ex = 64.0; }
        - ( (y / power).abs().powf(ex) ) / denom
    }
    fn init_legacy(&mut self, args: &AccelArgs) {
        match args.cap_mode_val {
            CapMode::Io => {
                let mut cap = args.cap.y - 1.0;
                if cap < 0.0 { cap = -cap; self.sign = -self.sign; }
                let a = Self::base_accel(args.cap.x, cap, args);
                self.accel_raised = if a.is_finite() && a > 0.0 { a.powf(args.exponent_classic - 1.0) } else { 0.0 };
                self.cap = cap;
            }
            CapMode::In => {
                let ar = args.acceleration.powf(args.exponent_classic - 1.0);
                self.accel_raised = if ar.is_finite() { ar } else { 0.0 };
                if args.cap.x > 0.0 && args.cap.x >= args.input_offset {
                    let mut cap = Self::base_fn(args.cap.x, self.accel_raised, args);
                    if !cap.is_finite() { cap = f64::MAX; }
                    self.cap = cap;
                }
            }
            CapMode::Out => {
                let ar = args.acceleration.powf(args.exponent_classic - 1.0);
                self.accel_raised = if ar.is_finite() { ar } else { 0.0 };
                if args.cap.y > 0.0 {
                    let mut cap = args.cap.y - 1.0;
                    if cap < 0.0 { cap = -cap; self.sign = -self.sign; }
                    self.cap = cap;
                }
            }
        }
    }
    fn init_gain(&mut self, args: &AccelArgs) {
        match args.cap_mode_val {
            CapMode::Io => {
                self.cap_x = args.cap.x;
                if self.cap_x < args.input_offset { self.cap_x = args.input_offset; }
                self.cap_y = args.cap.y - 1.0;
                if self.cap_y < 0.0 { self.cap_y = -self.cap_y; self.sign = -self.sign; }
                let a = Self::gain_accel(self.cap_x, self.cap_y, args.exponent_classic, args.input_offset);
                self.accel_raised = if a.is_finite() && a > 0.0 { a.powf(args.exponent_classic - 1.0) } else { 0.0 };
                let bf = Self::base_fn(self.cap_x, self.accel_raised, args);
                self.constant = if bf == 0.0 && self.accel_raised > 0.0 { (0.0 - self.cap_y) * self.cap_x } else { (bf - self.cap_y) * self.cap_x };
            }
            CapMode::In => {
                let ar = args.acceleration.powf(args.exponent_classic - 1.0);
                self.accel_raised = if ar.is_finite() { ar } else { 0.0 };
                if args.cap.x > 0.0 {
                    self.cap_x = args.cap.x;
                    if self.cap_x < args.input_offset { self.cap_x = args.input_offset; }
                    self.cap_y = Self::gain(self.cap_x, args.acceleration, args.exponent_classic, args.input_offset);
                    self.constant = (Self::base_fn(self.cap_x, self.accel_raised, args) - self.cap_y) * self.cap_x;
                }
            }
            CapMode::Out => {
                let ar = args.acceleration.powf(args.exponent_classic - 1.0);
                self.accel_raised = if ar.is_finite() { ar } else { 0.0 };
                if args.cap.y > 0.0 {
                    self.cap_y = args.cap.y - 1.0;
                    if self.cap_y == 0.0 {
                        self.cap_x = 0.0;
                    } else {
                        if self.cap_y < 0.0 { self.cap_y = -self.cap_y; self.sign = -self.sign; }
                        self.cap_x = Self::gain_inverse(self.cap_y, args.acceleration, args.exponent_classic, args.input_offset);
                        let bf2 = Self::base_fn(self.cap_x, self.accel_raised, args);
                        self.constant = if bf2 == 0.0 && self.accel_raised > 0.0 { (0.0 - self.cap_y) * self.cap_x } else { (bf2 - self.cap_y) * self.cap_x };
                    }
                }
            }
        }
        if !self.cap_x.is_finite() { self.cap_x = f64::MAX; }
        if !self.cap_y.is_finite() { self.cap_y = f64::MAX; }
        if !self.constant.is_finite() { self.constant = 0.0; }
        if self.constant > 0.0 { self.constant = 0.0; }
    }
    pub fn apply(&self, x: f64, args: &AccelArgs) -> f64 {
        if !x.is_finite() || x <= args.input_offset { return 1.0; }
        if args.exponent_classic <= 1.0 { return 1.0 + minsd(self.accel_raised, self.cap); }
        if !self.gain_mode {
            return self.sign * minsd(Self::base_fn(x, self.accel_raised, args), self.cap) + 1.0;
        }
        let output = if x < self.cap_x {
            Self::base_fn(x, self.accel_raised, args)
        } else {
            self.constant / x + self.cap_y
        };
        self.sign * output + 1.0
    }
}

#[derive(Debug, Clone, Default)]
pub struct Power {
    gain_mode: bool,
    offset: Vec2d,
    scale: f64,
    exponent: f64,
    constant: f64,
    cap_x: f64,
    cap_y: f64,
    constant_b: f64,
    legacy_cap: f64,
}
impl Power {
    pub fn new(args: &AccelArgs) -> Self {
        let mut s = Self { gain_mode: args.gain, scale: 1.0, exponent: 1.0, cap_x: f64::MAX, cap_y: f64::MAX, legacy_cap: f64::MAX, ..Default::default() };
        let in_n = if args.exponent_power > 0.0 { args.exponent_power } else { 1e-4 };
        s.exponent = if in_n < 1e-3 { 1e-3 } else { in_n };
        let n = s.exponent;
        if args.cap_mode_val != CapMode::Io {
            s.scale = if args.scale > 0.0 && args.scale.is_finite() { args.scale } else { 1.0 };
        } else if args.cap.y <= 0.0 || (s.gain_mode && args.cap.x <= 0.0) {
            s.scale = 1.0; s.legacy_cap = f64::MAX; s.constant = 0.0; s.offset = Vec2d::default(); return s;
        } else if s.gain_mode {
            s.scale = Self::scale_from_gain_point(args.cap.x, args.cap.y, n);
        } else {
            s.offset = Vec2d::default(); s.constant = 0.0;
            s.scale = Self::scale_from_output_point(args.cap.x, args.cap.y, n, s.constant);
            s.legacy_cap = args.cap.y; return s;
        }
        s.offset.x = Self::gain_inverse(args.output_offset, n, s.scale);
        s.offset.y = args.output_offset;
        s.constant = s.offset.x * s.offset.y * n / (n + 1.0);
        if !s.constant.is_finite() { s.constant = 0.0; }
        if !s.gain_mode {
            match args.cap_mode_val {
                CapMode::Io => { s.legacy_cap = args.cap.y; }
                CapMode::In => { if args.cap.x > 0.0 { s.legacy_cap = s.base_fn_impl(args.cap.x); } }
                CapMode::Out => { if args.cap.y > 0.0 { s.legacy_cap = args.cap.y; } }
            }
            return s;
        }
        match args.cap_mode_val {
            CapMode::Io => {
                if args.cap.x <= 0.0 { s.cap_x = f64::MAX; s.cap_y = f64::MAX; } else { s.cap_x = args.cap.x; s.cap_y = args.cap.y; }
            }
            CapMode::In => {
                if args.cap.x > 0.0 {
                    if args.cap.x <= s.offset.x { s.cap_x = 0.0; s.cap_y = s.offset.y; }
                    else { s.cap_x = args.cap.x; s.cap_y = Self::gain_fn(args.cap.x, n, s.scale); }
                }
            }
            CapMode::Out => {
                if args.cap.y > 0.0 { s.cap_x = Self::gain_inverse(args.cap.y, n, s.scale); s.cap_y = args.cap.y; }
            }
        }
        s.constant_b = Self::integration_constant(s.cap_x, s.cap_y, s.base_fn_impl(s.cap_x));
        s
    }
    fn base_fn_impl(&self, x: f64) -> f64 {
        if x <= self.offset.x { return self.offset.y; }
        (self.scale * x).powf(self.exponent) + self.constant / x
    }
    fn gain_fn(input: f64, power: f64, sc: f64) -> f64 { (power + 1.0) * (input * sc).powf(power) }
    fn gain_inverse(g: f64, power: f64, sc: f64) -> f64 {
        if sc <= 0.0 { return 0.0; }
        let r = (g / (power + 1.0)).powf(1.0 / power) / sc;
        if r.is_finite() { r } else { f64::MAX }
    }
    fn scale_from_gain_point(input: f64, gain: f64, power: f64) -> f64 {
        if input <= 0.0 { return 1.0; }
        let sc = (gain / (power + 1.0)).powf(1.0 / power) / input;
        if sc.is_finite() { sc } else { 1.0 }
    }
    fn scale_from_output_point(input: f64, output: f64, power: f64, c: f64) -> f64 {
        if input <= 0.0 { return 1.0; }
        let diff = output - c / input;
        if diff < 0.0 { return 1.0; }
        let sc = diff.powf(1.0 / power) / input;
        if sc.is_finite() { sc } else { 1.0 }
    }
    fn integration_constant(input: f64, gain: f64, output: f64) -> f64 {
        if gain > 0.0 && (output - gain).abs() < 1e-12 * gain { return 0.0; }
        (output - gain) * input
    }
    pub fn apply(&self, speed: f64, _args: &AccelArgs) -> f64 {
        if !speed.is_finite() || speed <= 0.0 { return 1.0; }
        if !self.gain_mode {
            let mut out = self.base_fn_impl(speed);
            if !out.is_finite() { out = if self.legacy_cap < f64::MAX { self.legacy_cap } else { 1.0 }; }
            return minsd(out, self.legacy_cap);
        }
        let mut out = if speed < self.cap_x { self.base_fn_impl(speed) } else { self.cap_y + self.constant_b / speed };
        if !out.is_finite() { out = if self.cap_y < f64::MAX { self.cap_y } else { 1.0 }; }
        out
    }
}

pub const NATURAL_GAIN_MIN_ACCEL_X: f64 = 1e-9;
pub fn natural_gain_ill_conditioned(args: &AccelArgs, x: f64) -> bool {
    if args.mode != AccelMode::Natural || !args.gain { return false; }
    if !(x > args.input_offset) { return false; }
    let abs_limit = (args.limit - 1.0).abs();
    let accel = args.decay_rate / if abs_limit < 1e-9 { 1.0 } else { abs_limit };
    accel > 0.0 && accel * x < NATURAL_GAIN_MIN_ACCEL_X
}

#[derive(Debug, Clone, Default)]
pub struct Natural {
    offset: f64,
    accel: f64,
    limit: f64,
    gain_mode: bool,
}
impl Natural {
    pub fn new(args: &AccelArgs) -> Self {
        let limit = args.limit - 1.0;
        let abs_limit = limit.abs();
        let accel = args.decay_rate / if abs_limit < 1e-9 { 1.0 } else { abs_limit };
        Self { offset: args.input_offset, accel, limit, gain_mode: args.gain }
    }
    pub fn apply(&self, x: f64, _args: &AccelArgs) -> f64 {
        if !x.is_finite() || x <= self.offset { return 1.0; }
        let t = x - self.offset;
        let decay = (-self.accel * t).exp();
        if !self.gain_mode {
            let offset_x = self.offset - x;
            return self.limit * (1.0 - (self.offset - decay * offset_x) / x) + 1.0;
        } else {
            if x < 1e-9 { return 1.0; }
            if self.accel < 1e-12 { return 1.0; }
            let offset_x = self.offset - x;
            let output = self.limit * (decay / self.accel - offset_x) - self.limit / self.accel;
            return output / x + 1.0;
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Jump {
    gain_mode: bool,
    step_x: f64,
    step_y: f64,
    smooth_rate: f64,
    smooth_log0: f64,
}
impl Jump {
    pub fn new(args: &AccelArgs) -> Self {
        let step_x = args.cap.x;
        let step_y = args.cap.y - 1.0;
        let mut rate_inverse = args.smooth * step_x;
        if !rate_inverse.is_finite() { rate_inverse = 0.0; }
        let smooth_rate = if rate_inverse < 1.0 { 0.0 } else { (2.0 * std::f64::consts::PI) / rate_inverse };
        let smooth_log0 = if smooth_rate != 0.0 { (-smooth_rate * step_x).exp().ln_1p() } else { 0.0 };
        Self { gain_mode: args.gain, step_x, step_y, smooth_rate, smooth_log0 }
    }
    fn is_smooth(&self) -> bool { self.smooth_rate != 0.0 }
    fn decay(&self, x: f64) -> f64 { (self.smooth_rate * (self.step_x - x)).exp() }
    fn smooth_fn(&self, x: f64) -> f64 { self.step_y / (1.0 + self.decay(x)) }
    pub fn apply(&self, x: f64, _args: &AccelArgs) -> f64 {
        if !x.is_finite() { return 1.0; }
        if !self.gain_mode {
            if self.is_smooth() { return self.smooth_fn(x) + 1.0; }
            if x < self.step_x { return 1.0; }
            return 1.0 + self.step_y;
        }
        if x <= 0.0 { return 1.0; }
        if !self.is_smooth() {
            if x < self.step_x { return 1.0; }
            return 1.0 + self.step_y * (x - self.step_x) / x;
        }
        let y = self.smooth_rate * (self.step_x - x);
        let s = (-y.abs()).exp().ln_1p();
        let da = if y > 0.0 {
            self.step_y * (s - self.smooth_log0) / self.smooth_rate
        } else {
            self.step_y * ((x - self.step_x) + (s - self.smooth_log0)) / self.smooth_rate
        };
        let gain = 1.0 + da / x;
        if gain.is_finite() { gain } else { 1.0 }
    }
}

#[derive(Debug, Clone)]
pub struct Synchronous {
    gain_mode: bool,
    lut: Vec<f32>,
    log_motivity: f64,
    gamma_const: f64,
    log_syncspeed: f64,
    syncspeed: f64,
    sharpness: f64,
    sharpness_recip: f64,
    use_linear_clamp: bool,
    minimum_sens: f64,
    maximum_sens: f64,
    velocity: bool,
    range_start: i32,
    range_stop: i32,
    range_num: i32,
    x_start: f64,
}
impl Default for Synchronous {
    fn default() -> Self {
        Self { gain_mode:false, lut: vec![0.0; LUT_RAW_DATA_CAPACITY], log_motivity:0.0, gamma_const:0.0, log_syncspeed:0.0, syncspeed:1.0, sharpness:16.0, sharpness_recip:1.0/16.0, use_linear_clamp:true, minimum_sens:1.0, maximum_sens:1.0, velocity:false, range_start:-3, range_stop:9, range_num:8, x_start:0.125 }
    }
}
impl Synchronous {
    pub fn new(args: &AccelArgs) -> Self {
        let mut s = Self::default();
        s.init_legacy(args);
        s.gain_mode = args.gain;
        if s.gain_mode { s.fill_lut(args); }
        s
    }
    fn init_legacy(&mut self, args: &AccelArgs) {
        let m = args.motivity;
        self.log_motivity = if m > 0.0 { m.ln() } else { 0.0 };
        self.gamma_const = if self.log_motivity == 0.0 { 0.0 } else { args.gamma / self.log_motivity };
        let sp = args.sync_speed;
        self.syncspeed = if sp > 0.0 { sp } else { 1.0 };
        self.log_syncspeed = if sp > 0.0 { sp.ln() } else { 0.0 };
        self.sharpness = if args.smooth == 0.0 { 16.0 } else { 0.5 / args.smooth };
        self.sharpness_recip = 1.0 / self.sharpness;
        self.use_linear_clamp = self.sharpness >= 16.0;
        if m > 0.0 { self.minimum_sens = 1.0 / m; self.maximum_sens = m; } else { self.minimum_sens = 1.0; self.maximum_sens = 1.0; }
    }
    fn legacy_apply(&self, x: f64) -> f64 {
        if self.use_linear_clamp {
            let log_space = self.gamma_const * (x.ln() - self.log_syncspeed);
            if log_space < -1.0 { return self.minimum_sens; }
            if log_space > 1.0 { return self.maximum_sens; }
            return (log_space * self.log_motivity).exp();
        }
        if x == self.syncspeed { return 1.0; }
        let log_diff = x.ln() - self.log_syncspeed;
        let z = self.gamma_const * log_diff;
        let mut exponent = z.abs().powf(self.sharpness).tanh().powf(self.sharpness_recip);
        if z < 0.0 { exponent = -exponent; }
        (exponent * self.log_motivity).exp()
    }
    fn fill_lut(&mut self, args: &AccelArgs) {
        self.velocity = true;
        self.range_start = -3; self.range_stop = 9; self.range_num = 8;
        self.x_start = 2f64.powi(self.range_start);
        let mut sig = Synchronous::default();
        sig.init_legacy(args);
        let mut sum = 0.0;
        let mut a = 0.0;
        let mut lut_vals: Vec<f32> = Vec::with_capacity(LUT_RAW_DATA_CAPACITY);
        let total = ((self.range_stop - self.range_start) * self.range_num + 1) as usize;
        let mut push_val = |x: f64| {
            let partitions = 2;
            let interval = (x - a) / partitions as f64;
            for i in 1..=partitions {
                sum += sig.legacy_apply(a + i as f64 * interval) * interval;
            }
            a = x;
            let mut y = sum;
            if self.velocity { y /= x; }
            if lut_vals.len() < LUT_RAW_DATA_CAPACITY { lut_vals.push(y as f32); }
        };
        for e in 0..(self.range_stop - self.range_start) {
            let exp_scale = 2f64.powi(e + self.range_start) / (self.range_num as f64);
            for i in 0..self.range_num {
                push_val((i + self.range_num) as f64 * exp_scale);
            }
        }
        push_val(2f64.powi(self.range_stop));
        while lut_vals.len() < LUT_RAW_DATA_CAPACITY { lut_vals.push(0.0); }
        let _ = total;
        self.lut = lut_vals;
    }
    fn gain_apply(&self, x: f64) -> f64 {
        if !x.is_finite() || x <= 0.0 { return 1.0; }
        let e = (x.log2().floor() as i32).min(self.range_stop - 1);
        if e >= self.range_start {
            let idx_int_log_part = e - self.range_start;
            let idx_frac_lin_part = (x / 2f64.powi(e)) - 1.0;
            let idx_f = (self.range_num as f64) * ((idx_int_log_part as f64) + idx_frac_lin_part);
            let idx_safe = idx_f.clamp(0.0, ((self.range_stop - self.range_start) * self.range_num - 1) as f64);
            let idx = idx_safe as usize;
            if idx + 1 < self.lut.len() {
                let mut t = idx_f - (idx as f64);
                if !t.is_finite() { t = 0.0; }
                let mut y = lerp(self.lut[idx] as f64, self.lut[idx + 1] as f64, t);
                if self.velocity { y /= x; }
                if !y.is_finite() {
                    y = if self.gamma_const > 0.0 { self.maximum_sens } else if self.gamma_const < 0.0 { self.minimum_sens } else { 1.0 };
                }
                return y;
            }
        }
        let mut y = self.lut[0] as f64;
        if self.velocity { y /= self.x_start; }
        y
    }
    pub fn apply(&self, x: f64, _args: &AccelArgs) -> f64 {
        if x <= 0.0 || !x.is_finite() { return 1.0; }
        if self.gain_mode { self.gain_apply(x) } else { self.legacy_apply(x) }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Lookup {
    size: usize,
    velocity: bool,
}
impl Lookup {
    pub fn new(args: &AccelArgs) -> Self {
        let pairs = if args.length >= 2 { (args.length as usize) / 2 } else { 0 };
        let size = pairs.min(crate::config::LUT_POINTS_CAPACITY);
        Self { size, velocity: args.gain }
    }
    pub fn apply(&self, x: f64, args: &AccelArgs) -> f64 {
        if self.size <= 0 { return 1.0; }
        if !x.is_finite() { return 1.0; }
        if x <= 0.0 { return 0.0; }
        let pts = &args.data;
        let mut lo: i32 = 0;
        let mut hi: i32 = self.size as i32 - 2;
        while lo <= hi {
            let mid = (lo + hi) / 2;
            let px = *pts.get((2 * mid) as usize).unwrap_or(&0.0) as f64;
            if x < px { hi = mid - 1; }
            else if x > px { lo = mid + 1; }
            else {
                let mut y = *pts.get((2 * mid + 1) as usize).unwrap_or(&0.0) as f64;
                if self.velocity { y /= x; }
                return y;
            }
        }
        if lo > 0 {
            let i = lo as usize;
            let ax = *pts.get(2 * (i - 1)).unwrap_or(&0.0) as f64;
            let ay = *pts.get(2 * (i - 1) + 1).unwrap_or(&0.0) as f64;
            let bx = *pts.get(2 * i).unwrap_or(&0.0) as f64;
            let by = *pts.get(2 * i + 1).unwrap_or(&0.0) as f64;
            let denom = bx - ax;
            if denom == 0.0 {
                let mut y = by; if self.velocity { y /= x; } return y;
            }
            let t = (x - ax) / denom;
            let mut y = lerp(ay, by, t);
            if self.velocity { y /= x; }
            return y;
        }
        let mut y = *pts.get(1).unwrap_or(&0.0) as f64;
        if self.velocity {
            let x0 = *pts.get(0).unwrap_or(&0.0) as f64;
            if x0 <= 0.0 { return 1.0; }
            y /= x0;
        }
        y
    }
}

#[derive(Debug, Clone)]
pub struct Modifier {
    pub speed_processor: SpeedProcessor,
    pub accel_x: AccelImpl,
    pub accel_y: AccelImpl,
    pub args: crate::config::Profile,
    pub snap_dir: Vec2d,
    pub degrees_snap: f64,
    pub rot_dir: Vec2d,
}

impl Modifier {
    pub fn new(profile: &crate::config::Profile) -> Self {
        let mut speed_processor = SpeedProcessor::default();
        speed_processor.init(&profile.speed_processor_args);
        Self {
            accel_x: AccelImpl::from_args(&profile.accel_x),
            accel_y: AccelImpl::from_args(&profile.accel_y),
            speed_processor,
            snap_dir: crate::math::direction(profile.degrees_snap),
            degrees_snap: profile.degrees_snap,
            rot_dir: crate::math::direction(profile.degrees_rotation),
            args: profile.clone(),
        }
    }

    pub fn modify(&mut self, input: Vec2d, time_ms: f64) -> Vec2d {
        if !time_ms.is_finite() || time_ms <= 0.0 {
            return Vec2d::default();
        }
        let time = time_ms; // milliseconds
        let mut in_vec = input;
        // apply domain weights
        in_vec.x *= self.args.domain_weights.x;
        in_vec.y *= self.args.domain_weights.y;

        let whole = self.args.speed_processor_args.whole && self.speed_processor.dist_mode != DistanceMode::Separate;
        let (mut out_x, mut out_y);

        if whole {
            let speed = self.speed_processor.calc_speed_whole(in_vec, time);
            let mut scale_x = self.accel_x.apply(speed, &self.args.accel_x);
            let mut scale_y = self.accel_y.apply(speed, &self.args.accel_y);
            if self.speed_processor.should_smooth_scale {
                // simple: smooth scale using same smoother (approx)
                scale_x = self.speed_processor.scale_smoother.smooth(scale_x, time);
                scale_y = scale_x; // simplified for whole mode
            }
            out_x = in_vec.x * scale_x;
            out_y = in_vec.y * scale_y;
        } else {
            // per-axis
            let mut sx = in_vec.x.abs();
            let mut sy = in_vec.y.abs();
            if time > 0.0 { sx /= time; sy /= time; }
            if self.speed_processor.should_smooth_input {
                sx = self.speed_processor.input_smoother.smooth(sx, time);
                sy = self.speed_processor.input_smoother_y.smooth(sy, time);
            }
            let mut gx = self.accel_x.apply(sx, &self.args.accel_x);
            let mut gy = self.accel_y.apply(sy, &self.args.accel_y);
            if self.speed_processor.should_smooth_scale {
                gx = self.speed_processor.scale_smoother.smooth(gx, time);
                gy = self.speed_processor.scale_smoother_y.smooth(gy, time);
            }
            out_x = in_vec.x * gx;
            out_y = in_vec.y * gy;
        }

        // range weights
        out_x *= self.args.range_weights.x;
        out_y *= self.args.range_weights.y;

        // rotation
        if self.args.degrees_rotation != 0.0 {
            let v = crate::math::rotate(Vec2d::new(out_x, out_y), self.rot_dir);
            out_x = v.x; out_y = v.y;
        }

        // snap
        if self.args.degrees_snap > 0.0 {
            let mag = magnitude(Vec2d::new(out_x, out_y));
            if mag > 0.0 {
                let dir = crate::math::direction(self.args.degrees_snap);
                // snap to nearest axis-aligned direction in snap cone (simplified)
                let angle = out_y.atan2(out_x).abs();
                let snap = self.args.degrees_snap * std::f64::consts::PI / 180.0;
                if angle < snap { out_y = 0.0; out_x = mag * out_x.signum(); }
                else if (std::f64::consts::FRAC_PI_2 - angle).abs() < snap { out_x = 0.0; out_y = mag * out_y.signum(); }
                let _ = dir;
            }
        }

        // speed clamp
        let speed_out = magnitude(Vec2d::new(out_x, out_y));
        if self.args.speed_max > 0.0 && speed_out > self.args.speed_max {
            let k = self.args.speed_max / speed_out;
            out_x *= k; out_y *= k;
        }
        if self.args.speed_min > 0.0 && speed_out > 0.0 && speed_out < self.args.speed_min {
            let k = self.args.speed_min / speed_out;
            out_x *= k; out_y *= k;
        }

        // output dpi ratio
        out_x *= self.args.lr_output_dpi_ratio;
        out_y *= self.args.ud_output_dpi_ratio * self.args.yx_output_dpi_ratio;

        if !out_x.is_finite() || !out_y.is_finite() { return Vec2d::default(); }
        Vec2d::new(out_x, out_y)
    }
}
