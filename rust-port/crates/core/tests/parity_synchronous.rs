use rawaccel_core::accel::Modifier;
use rawaccel_core::config::{AccelArgs, AccelMode, Profile};
use rawaccel_core::math::Vec2d;

fn make_profile(mut args: AccelArgs) -> Profile {
    let mut p = Profile::default();
    args.sanitize();
    p.accel_x = args.clone();
    p.accel_y = args;
    p.sanitize();
    p
}

struct SynchronousAccelSimulator {
    sync_speed: f64,
    motivity: f64,
    gamma: f64,
    sharpness: f64,
}
impl SynchronousAccelSimulator {
    fn new(sync_speed: f64, motivity: f64, gamma: f64, smooth: f64) -> Self {
        let sharpness = if smooth <= 0.0 { 16.0 } else { 0.5 / smooth };
        Self { sync_speed, motivity, gamma, sharpness }
    }
    fn accelerate(&self, input_speed: f64) -> f64 {
        let log_space = self.calculate_log_space(input_speed);
        let activation = self.activation_function(log_space);
        self.motivity.powf(activation)
    }
    fn calculate_log_space(&self, x: f64) -> f64 {
        let sync_ratio = x / self.sync_speed;
        let log_space_unadjusted = sync_ratio.log(self.motivity);
        self.gamma * log_space_unadjusted
    }
    fn activation_function(&self, x: f64) -> f64 {
        if self.sharpness >= 16.0 {
            return x.min(1.0).max(-1.0);
        }
        x.signum() * x.abs().powf(self.sharpness).tanh().powf(1.0 / self.sharpness)
    }
}

#[test]
fn synchronous_matches_rawaccel_reference() {
    let sync_speed = 20.0;
    let gamma = 0.5;
    let motivity = 1.3;
    let smooth = 0.5;

    let mut args = AccelArgs::default();
    args.mode = AccelMode::Synchronous;
    args.gain = false;
    args.sync_speed = sync_speed;
    args.gamma = gamma;
    args.motivity = motivity;
    args.smooth = smooth;
    let prof = make_profile(args);
    let sim = SynchronousAccelSimulator::new(sync_speed, motivity, gamma, smooth);

    let inputs = [1,2,3,5,8,13,21,34,55,89,144,233,377,610,987,1597,2584,4181];
    for input in inputs {
        let mut m = Modifier::new(&prof);
        let out = m.modify(Vec2d::new(input as f64, 0.0), 10.0);
        let expected = (input as f64) * sim.accelerate((input as f64) / 10.0);
        let tol = (expected.abs() * 0.0001).max(1e-6);
        assert!((out.x - expected).abs() <= tol, "input={input} out={} expected={expected}", out.x);
    }
}

#[test]
fn synchronous_nondefault_smooth_matches_rawaccel_reference() {
    let sync_speed = 20.0;
    let gamma = 0.5;
    let motivity = 1.3;
    let smooth = 1.0;

    let mut args = AccelArgs::default();
    args.mode = AccelMode::Synchronous;
    args.gain = false;
    args.sync_speed = sync_speed;
    args.gamma = gamma;
    args.motivity = motivity;
    args.smooth = smooth;
    let prof = make_profile(args);
    let sim = SynchronousAccelSimulator::new(sync_speed, motivity, gamma, smooth);

    let inputs = [1,2,3,5,8,13,21,34,55,89,144,233,377,610,987,1597,2584,4181];
    for input in inputs {
        let mut m = Modifier::new(&prof);
        let out = m.modify(Vec2d::new(input as f64, 0.0), 10.0);
        let expected = (input as f64) * sim.accelerate((input as f64) / 10.0);
        let tol = (expected.abs() * 0.0001).max(1e-6);
        assert!((out.x - expected).abs() <= tol, "input={input} out={} expected={expected}", out.x);
    }
}
