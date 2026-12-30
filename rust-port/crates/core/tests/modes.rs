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
fn natural_mode_finite() {
    let mut args = AccelArgs::default();
    args.mode = AccelMode::Natural;
    args.decay_rate = 0.1;
    args.limit = 2.0;
    let prof = make_profile(args);
    let mut m = Modifier::new(&prof);
    for i in [1.0, 5.0, 20.0, 100.0] {
        let out = m.modify(Vec2d::new(i, 0.0), 8.0);
        assert!(out.x.is_finite() && out.y.is_finite());
    }
}

#[test]
fn jump_mode_finite() {
    let mut args = AccelArgs::default();
    args.mode = AccelMode::Jump;
    args.acceleration = 0.01;
    args.input_offset = 5.0;
    args.output_offset = 0.0;
    let prof = make_profile(args);
    let mut m = Modifier::new(&prof);
    for i in [1.0, 5.0, 20.0, 100.0] {
        let out = m.modify(Vec2d::new(i, 0.0), 8.0);
        assert!(out.x.is_finite() && out.y.is_finite());
    }
}

#[test]
fn lookup_mode_basic() {
    let mut args = AccelArgs::default();
    args.mode = AccelMode::Lookup;
    args.length = 4;
    args.data = vec![0.0, 1.0, 10.0, 2.0];
    let prof = make_profile(args);
    let mut m = Modifier::new(&prof);
    let out = m.modify(Vec2d::new(5.0, 0.0), 8.0);
    assert!(out.x.is_finite());
}
