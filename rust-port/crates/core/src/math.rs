use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct Vec2d {
    pub x: f64,
    pub y: f64,
}

impl Vec2d {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

pub fn magnitude(v: Vec2d) -> f64 {
    let mut ax = v.x.abs();
    let mut ay = v.y.abs();
    if ax < ay {
        std::mem::swap(&mut ax, &mut ay);
    }
    if !ax.is_finite() || !ay.is_finite() {
        return v.x.hypot(v.y);
    }
    if ax == 0.0 {
        return 0.0;
    }
    let r = ay / ax;
    ax * (1.0 + r * r).sqrt()
}

pub fn lp_distance(v: Vec2d, p: f64) -> f64 {
    let ax = v.x.abs();
    let ay = v.y.abs();
    if ax == 0.0 && ay == 0.0 {
        return 0.0;
    }
    if !p.is_finite() {
        return ax.max(ay);
    }
    if !ax.is_finite() || !ay.is_finite() {
        return 0.0;
    }
    let m = if ax > ay { ax } else { ay };
    let n = if ax > ay { ay } else { ax };
    let result = m * (1.0 + (n / m).powf(p)).powf(1.0 / p);
    if result.is_finite() {
        return result;
    }
    let log_inner = p * (n / m).ln();
    let log_1pi = if log_inner < -600.0 {
        0.0
    } else if log_inner > 600.0 {
        log_inner
    } else {
        log_inner.exp().ln_1p()
    };
    let log_result = m.ln() + log_1pi / p;
    if !log_result.is_finite() {
        return m;
    }
    let expanded = log_result.exp();
    if expanded.is_finite() { expanded } else { m }
}

pub fn maxsd(a: f64, b: f64) -> f64 {
    if !a.is_finite() { return b; }
    if !b.is_finite() { return a; }
    if a > b { a } else { b }
}

pub fn minsd(a: f64, b: f64) -> f64 {
    if !a.is_finite() { return b; }
    if !b.is_finite() { return a; }
    if a < b { a } else { b }
}

pub fn clampsd(val: f64, lo: f64, hi: f64) -> f64 {
    if !val.is_finite() { return lo; }
    if val < lo { lo } else if val > hi { hi } else { val }
}

pub fn rotate(v: Vec2d, dir: Vec2d) -> Vec2d {
    Vec2d {
        x: v.x * dir.x - v.y * dir.y,
        y: v.x * dir.y + v.y * dir.x,
    }
}

pub fn direction(degrees: f64) -> Vec2d {
    let rad = degrees * std::f64::consts::PI / 180.0;
    Vec2d { x: rad.cos(), y: rad.sin() }
}

pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    let x = a + t * (b - a);
    if (t > 1.0) == (a < b) {
        maxsd(x, b)
    } else {
        minsd(x, b)
    }
}
