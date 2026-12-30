use rawaccel_core::accel::Modifier;
use rawaccel_core::config::{AccelArgs, AccelMode, CapMode, Profile};
use rawaccel_core::math::Vec2d;

fn make_profile(mut args: AccelArgs) -> Profile {
    let mut p = Profile::default();
    args.sanitize();
    p.accel_x = args.clone();
    p.accel_y = args;
    p.sanitize();
    p
}

#[test]
fn noaccel_mode_identity() {
    let mut args = AccelArgs::default();
    args.mode = AccelMode::Noaccel;
    let prof = make_profile(args);
    let mut m = Modifier::new(&prof);
    let out = m.modify(Vec2d::new(10.0, -5.0), 1.0);
    assert!((out.x - 10.0).abs() < 1e-9);
    assert!((out.y + 5.0).abs() < 1e-9);
}

#[test]
fn classic_gain_monotonic() {
    let mut args = AccelArgs::default();
    args.mode = AccelMode::Classic;
    args.gain = true;
    args.acceleration = 0.01;
    args.exponent_classic = 2.0;
    args.cap = Vec2d::new(0.0, 0.0);
    args.cap_mode_val = CapMode::Out;
    let prof = make_profile(args);
    let mut m1 = Modifier::new(&prof);
    let slow = m1.modify(Vec2d::new(1.0, 0.0), 8.0);
    let mut m2 = Modifier::new(&prof);
    let fast = m2.modify(Vec2d::new(20.0, 0.0), 8.0);
    assert!(fast.x / 20.0 >= slow.x / 1.0 - 1e-9);
}

#[test]
fn output_is_finite_for_normal_input() {
    let args = AccelArgs::default();
    let prof = make_profile(args);
    let mut m = Modifier::new(&prof);
    let out = m.modify(Vec2d::new(3.0, 4.0), 8.0);
    assert!(out.x.is_finite() && out.y.is_finite());
}

#[test]
fn speed_uses_dt_ms() {
    // Regression: speed must be count/dt (counts per ms), not raw count.
    let mut args = AccelArgs::default();
    args.mode = AccelMode::Classic;
    args.gain = false;
    args.acceleration = 0.01;
    args.exponent_classic = 2.0;
    args.cap = Vec2d::new(0.0, 0.0);
    args.cap_mode_val = CapMode::Out;
    let prof = make_profile(args);
    let mut m_fast = Modifier::new(&prof);
    let mut m_slow = Modifier::new(&prof);
    // same count, different dt => different speed
    let fast = m_fast.modify(Vec2d::new(10.0, 0.0), 1.0);  // 10 counts/ms
    let slow = m_slow.modify(Vec2d::new(10.0, 0.0), 10.0); // 1 count/ms
    assert!(fast.x.abs() >= slow.x.abs());
    assert!((fast.x - slow.x).abs() > 1e-6);
}
