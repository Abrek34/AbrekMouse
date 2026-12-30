pub mod accel;
pub mod config;
pub mod math;
pub mod logitech;
pub mod presets;

pub use accel::{AccelImpl, Modifier, SpeedProcessor};
pub use config::*;
pub use math::{direction, lp_distance, magnitude, rotate, Vec2d};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AccelArgs, AccelMode, AppConfig, Profile};

    #[test]
    fn default_profile_sanitizes() {
        let mut p = Profile::default();
        p.sanitize();
        assert_eq!(p.output_dpi, 1000.0);
    }

    #[test]
    fn noaccel_identity() {
        let mut prof = Profile::default();
        prof.accel_x.mode = AccelMode::Noaccel;
        prof.accel_y.mode = AccelMode::Noaccel;
        let mut m = Modifier::new(&prof);
        let out = m.modify(Vec2d::new(10.0, 5.0), 1.0);
        assert!(out.x.is_finite() && out.y.is_finite());
        // noaccel should keep direction roughly
        assert!(out.x > 0.0);
    }

    #[test]
    fn classic_gain_runs() {
        let mut args = AccelArgs::default();
        args.mode = AccelMode::Classic;
        args.acceleration = 0.01;
        args.exponent_classic = 2.0;
        let a = crate::accel::Classic::new(&args);
        let g = a.apply(10.0, &args);
        assert!(g >= 1.0);
    }

    #[test]
    fn config_roundtrip() {
        let cfg = AppConfig::default();
        let json = serde_json::to_string(&cfg).unwrap();
        let cfg2: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg2.active_profile, "default");
    }
}
