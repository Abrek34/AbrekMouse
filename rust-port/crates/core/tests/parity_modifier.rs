//! Golden parity tests against original RawAccel's `modifier::modify` pipeline
//! (expected values generated with the reference C++ implementation).

use rawaccel_core::accel::Modifier;
use rawaccel_core::config::{AccelArgs, AccelMode, CapMode, Profile};
use rawaccel_core::math::Vec2d;

fn assert_vec(actual: Vec2d, ex: f64, ey: f64, tol: f64, ctx: &str) {
    assert!(
        (actual.x - ex).abs() <= tol && (actual.y - ey).abs() <= tol,
        "{ctx}: got ({:.12}, {:.12}), expected ({ex:.12}, {ey:.12})",
        actual.x,
        actual.y
    );
}

fn set_noaccel(p: &mut Profile) {
    p.accel_x.mode = AccelMode::Noaccel;
    p.accel_y.mode = AccelMode::Noaccel;
    p.accel_x.gain = true;
    p.accel_y.gain = true;
}

fn set_natural(p: &mut Profile, gain: bool, decay_rate: f64, limit: f64, offset: f64) {
    for a in [&mut p.accel_x, &mut p.accel_y] {
        a.mode = AccelMode::Natural;
        a.gain = gain;
        a.decay_rate = decay_rate;
        a.limit = limit;
        a.input_offset = offset;
    }
}

fn set_classic(p: &mut Profile, gain: bool, acceleration: f64, exponent: f64) {
    for a in [&mut p.accel_x, &mut p.accel_y] {
        a.mode = AccelMode::Classic;
        a.gain = gain;
        a.acceleration = acceleration;
        a.exponent_classic = exponent;
        a.cap_mode_val = CapMode::Out;
        a.cap = Vec2d::new(0.0, 0.0);
    }
}

fn modifier(p: &Profile) -> Modifier {
    let mut p = p.clone();
    p.sanitize();
    Modifier::new(&p)
}

#[test]
fn rotation_is_applied_to_input_before_acceleration() {
    let mut p = Profile::default();
    set_classic(&mut p, false, 0.01, 2.0);
    p.degrees_rotation = 90.0;
    let out = modifier(&p).modify(Vec2d::new(10.0, 0.0), 1.0);
    assert_vec(out, 0.0, 11.0, 1e-9, "rotation90 classic");

    let mut p2 = Profile::default();
    set_noaccel(&mut p2);
    p2.degrees_rotation = 90.0;
    let out2 = modifier(&p2).modify(Vec2d::new(10.0, 0.0), 1.0);
    assert_vec(out2, 0.0, 10.0, 1e-9, "rotation90 noaccel");
}

#[test]
fn snap_operates_in_every_quadrant_before_acceleration() {
    let mut p = Profile::default();
    set_natural(&mut p, true, 0.01, 2.0, 0.0);
    p.degrees_snap = 20.0;

    let mut m = modifier(&p);
    let horizontal = m.modify(Vec2d::new(100.0, 10.0), 1.0);
    assert_vec(horizontal, 137.602431187865, 0.0, 1e-9, "horizontal snap");

    let vertical = m.modify(Vec2d::new(10.0, 100.0), 1.0);
    assert_vec(vertical, 0.0, 137.602431187865, 1e-9, "vertical snap");

    let vertical_neg_x = m.modify(Vec2d::new(-10.0, 100.0), 1.0);
    assert_vec(vertical_neg_x, 0.0, 137.602431187865, 1e-9, "vertical snap neg x");
}

#[test]
fn speed_clamp_scales_input_velocity_not_output() {
    let mut p = Profile::default();
    set_noaccel(&mut p);
    p.speed_min = 2.0;
    p.speed_max = 5.0;
    let mut m = modifier(&p);
    assert_vec(m.modify(Vec2d::new(10.0, 0.0), 1.0), 5.0, 0.0, 1e-9, "max clamp");
    assert_vec(m.modify(Vec2d::new(0.5, 0.0), 1.0), 2.0, 0.0, 1e-9, "min clamp");
    assert_vec(m.modify(Vec2d::new(6.0, 8.0), 1.0), 3.0, 4.0, 1e-9, "max clamp xy");
}

#[test]
fn domain_weights_only_affect_speed_domain() {
    let mut whole = Profile::default();
    set_natural(&mut whole, true, 0.05, 2.0, 0.0);
    whole.domain_weights = Vec2d::new(10.0, 1.0);
    let out = modifier(&whole).modify(Vec2d::new(10.0, 10.0), 1.0);
    assert_vec(out, 18.023004378838, 18.023004378838, 1e-9, "whole domain weights");

    let mut separate = whole.clone();
    separate.speed_processor_args.whole = false;
    let out = modifier(&separate).modify(Vec2d::new(10.0, 10.0), 1.0);
    assert_vec(out, 18.013475893998, 12.130613194253, 1e-9, "separate domain weights");
}

#[test]
fn whole_mode_uses_only_accel_x_with_directional_range_weight() {
    let mut p = Profile::default();
    set_natural(&mut p, true, 0.05, 2.0, 0.0);
    p.range_weights = Vec2d::new(1.0, 2.0);
    p.accel_y = AccelArgs {
        mode: AccelMode::Classic,
        gain: true,
        acceleration: 0.2,
        exponent_classic: 2.0,
        cap: Vec2d::new(0.0, 0.0),
        ..AccelArgs::default()
    };

    let mut m = modifier(&p);
    assert_vec(
        m.modify(Vec2d::new(10.0, 10.0), 1.0),
        14.246363022694,
        14.246363022694,
        1e-9,
        "diagonal blend x=1 y=2",
    );
    let mut m = modifier(&p);
    assert_vec(m.modify(Vec2d::new(10.0, 0.0), 1.0), 12.130613194253, 0.0, 1e-9, "horizontal weight x");
    let mut m = modifier(&p);
    assert_vec(m.modify(Vec2d::new(0.0, 10.0), 1.0), 0.0, 14.261226388505, 1e-9, "vertical weight y");
}

#[test]
fn separate_mode_range_weights_scale_only_the_accel_delta() {
    let mut p = Profile::default();
    set_natural(&mut p, true, 0.05, 2.0, 0.0);
    p.range_weights = Vec2d::new(0.5, 0.25);
    p.speed_processor_args.whole = false;
    let out = modifier(&p).modify(Vec2d::new(10.0, 10.0), 1.0);
    assert_vec(out, 11.065306597126, 10.532653298563, 1e-9, "separate range weights");
}

#[test]
fn output_dpi_and_directional_ratios_match_reference() {
    let mut p = Profile::default();
    set_classic(&mut p, true, 0.02, 2.0);
    p.output_dpi = 1600.0;
    p.yx_output_dpi_ratio = 2.0;
    p.lr_output_dpi_ratio = 0.5;
    p.ud_output_dpi_ratio = 2.0;
    let mut m = Modifier::new_with_dpi(&p, 1.25); // 1000 / 800 DPI
    assert_vec(
        m.modify(Vec2d::new(10.0, 20.0), 8.0),
        21.397542485937,
        85.590169943749,
        1e-9,
        "dpi positive",
    );
    assert_vec(
        m.modify(Vec2d::new(-10.0, -20.0), 8.0),
        -10.698771242969,
        -171.180339887499,
        1e-9,
        "dpi negative",
    );
    // `modify_with_dpi` must be equivalent to constructing with the factor.
    let mut m2 = modifier(&p);
    assert_vec(
        m2.modify_with_dpi(Vec2d::new(10.0, 20.0), 8.0, 1.25),
        21.397542485937,
        85.590169943749,
        1e-9,
        "explicit dpi factor",
    );

    let mut no = Profile::default();
    set_noaccel(&mut no);
    no.output_dpi = 1600.0;
    no.yx_output_dpi_ratio = 2.0;
    no.lr_output_dpi_ratio = 0.5;
    no.ud_output_dpi_ratio = 2.0;
    let mut m = Modifier::new_with_dpi(&no, 1.25);
    assert_vec(m.modify(Vec2d::new(10.0, 20.0), 8.0), 20.0, 80.0, 1e-9, "dpi noaccel positive");
    assert_vec(m.modify(Vec2d::new(-10.0, -20.0), 8.0), -10.0, -160.0, 1e-9, "dpi noaccel negative");
    // Directional ratios apply only to negative output axes.
    assert_vec(m.modify(Vec2d::new(-10.0, 20.0), 8.0), -10.0, 80.0, 1e-9, "lr only negative x");
    assert_vec(m.modify(Vec2d::new(10.0, -20.0), 8.0), 20.0, -160.0, 1e-9, "ud only negative y");
}

#[test]
fn output_smoothing_is_applied_in_whole_and_separate_modes() {
    let vals = [
        Vec2d::new(10.0, 0.0),
        Vec2d::new(30.0, 0.0),
        Vec2d::new(50.0, 10.0),
        Vec2d::new(20.0, -20.0),
    ];
    let expected_whole = [
        (4.511793245123, 0.0),
        (19.388438409849, 0.0),
        (43.937583664040, 8.787516732808),
        (28.592453801836, -28.592453801836),
    ];
    let expected_sep = [
        (4.511793245123, 0.0),
        (19.388438409849, 0.0),
        (44.188974693694, 4.511793245123),
        (31.432782043923, -13.991577725045),
    ];

    let mut whole = Profile::default();
    set_natural(&mut whole, true, 0.05, 2.0, 0.0);
    whole.speed_processor_args.output_speed_smooth_halflife = 5.0;
    let mut mw = modifier(&whole);
    for (i, v) in vals.iter().enumerate() {
        let (ex, ey) = expected_whole[i];
        assert_vec(mw.modify(*v, 4.0), ex, ey, 1e-9, "whole output smoothing");
    }

    let mut sep = whole.clone();
    sep.speed_processor_args.whole = false;
    let mut ms = modifier(&sep);
    for (i, v) in vals.iter().enumerate() {
        let (ex, ey) = expected_sep[i];
        assert_vec(ms.modify(*v, 4.0), ex, ey, 1e-9, "separate output smoothing");
    }
}

#[test]
fn input_and_scale_smoothing_match_reference_sequence() {
    let mut p = Profile::default();
    set_natural(&mut p, true, 0.05, 2.0, 0.0);
    p.speed_processor_args.input_speed_smooth_halflife = 3.0;
    p.speed_processor_args.scale_smooth_halflife = 4.0;
    let vals = [
        Vec2d::new(10.0, 0.0),
        Vec2d::new(30.0, 0.0),
        Vec2d::new(50.0, 10.0),
        Vec2d::new(20.0, -20.0),
    ];
    let expected = [
        (5.183835401537, 0.0),
        (24.668381004510, 0.0),
        (51.317580878242, 10.263516175648),
        (21.988259622159, -21.988259622159),
    ];
    let mut m = modifier(&p);
    for (i, v) in vals.iter().enumerate() {
        let (ex, ey) = expected[i];
        assert_vec(m.modify(*v, 4.0), ex, ey, 1e-9, "input+scale smoothing");
    }
}

#[test]
fn invalid_time_returns_zero_without_poisoning_smoothers() {
    let mut p = Profile::default();
    set_classic(&mut p, false, 0.02, 2.0);
    let mut m = modifier(&p);
    assert_vec(m.modify(Vec2d::new(10.0, 5.0), 0.0), 0.0, 0.0, 1e-12, "zero time");
    assert_vec(m.modify(Vec2d::new(10.0, 5.0), -1.0), 0.0, 0.0, 1e-12, "negative time");
    assert_vec(m.modify(Vec2d::new(10.0, 5.0), f64::NAN), 0.0, 0.0, 1e-12, "nan time");
    assert_vec(m.modify(Vec2d::new(10.0, 5.0), 1.0), 12.236067977500, 6.118033988750, 1e-9, "recovers after invalid time");
}

#[test]
fn live_reconfigure_keeps_active_smoother_state() {
    let mut p = Profile::default();
    set_natural(&mut p, true, 0.05, 2.0, 0.0);
    p.speed_processor_args.output_speed_smooth_halflife = 5.0;
    let mut m = modifier(&p);
    let _ = m.modify(Vec2d::new(30.0, 0.0), 4.0);

    // Same smoothers stay active: reconfigure must not reset their totals.
    let mut changed = p.clone();
    changed.accel_x.decay_rate = 0.06;
    m.reconfigure(&changed);
    let after = m.modify(Vec2d::new(30.0, 0.0), 4.0);
    assert!(after.x > 15.0, "smoother state should persist across reconfigure, got {}", after.x);
}

#[test]
fn output_dpi_zero_sentinel_skips_output_normalization() {
    let mut p = Profile::default();
    set_noaccel(&mut p);
    p.output_dpi = 0.0;
    p.yx_output_dpi_ratio = 2.0;
    p.lr_output_dpi_ratio = 0.5;
    p.ud_output_dpi_ratio = 2.0;
    let mut m = Modifier::new_with_dpi(&p, 1.25);
    // No output DPI normalization: counts pass 1:1.
    assert_vec(m.modify(Vec2d::new(10.0, 20.0), 8.0), 10.0, 20.0, 1e-9, "dpi zero positive");
    // Directional negative-only ratios still apply.
    assert_vec(m.modify(Vec2d::new(-10.0, -20.0), 8.0), -5.0, -40.0, 1e-9, "dpi zero negative");
}
