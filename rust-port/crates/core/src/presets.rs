use crate::config::{AccelArgs, AccelMode, CapMode, DeviceProfile};
use crate::math::Vec2d;

/// Built-in preset names, in display order.  The first group mirrors the C++
/// Linux port / GUI preset list (tuned per-game curves); the legacy Rust
/// mode-named presets stay available as aliases so existing scripts keep
/// working.
pub fn preset_names() -> Vec<&'static str> {
    vec![
        "gaming", "office", "precision", "disable", "cs2", "valorant", "apex", "fps",
        "default", "natural", "classic", "power", "synchronous", "jump", "noaccel",
    ]
}

fn axis(profile: &mut DeviceProfile, mut args: AccelArgs) {
    args.mode = if args.mode == AccelMode::Noaccel {
        AccelMode::Noaccel
    } else {
        args.mode
    };
    profile.prof.accel_x = args.clone();
    profile.prof.accel_y = args;
}

fn mode_args(mode: AccelMode) -> AccelArgs {
    let mut a = AccelArgs::default();
    a.mode = mode;
    a.gain = true;
    a
}

pub fn make_preset(name: &str) -> Option<DeviceProfile> {
    let mut p = DeviceProfile::default();
    p.name = name.to_string();
    p.prof.name = name.to_string();
    p.dev_cfg.dpi = 800;
    p.dev_cfg.polling_rate = 1000;
    p.prof.output_dpi = 1000.0;

    match name {
        // ── C++ Linux port presets (single source: include/presets.hpp) ────
        "gaming" => {
            let mut a = mode_args(AccelMode::Classic);
            a.acceleration = 0.005;
            a.exponent_classic = 2.0;
            a.limit = 1.8;
            a.cap = Vec2d::new(15.0, 1.8);
            a.input_offset = 0.0;
            axis(&mut p, a);
        }
        "office" | "valorant" => {
            let mut a = mode_args(AccelMode::Natural);
            a.limit = 1.3;
            a.decay_rate = 0.08;
            a.motivity = 1.2;
            if name == "valorant" {
                a.input_offset = 0.02;
                a.cap = Vec2d::new(30.0, 2.0);
                a.cap_mode_val = CapMode::Out;
            }
            axis(&mut p, a);
        }
        "precision" => {
            let mut a = mode_args(AccelMode::Classic);
            a.acceleration = 0.002;
            a.exponent_classic = 1.5;
            a.limit = 1.2;
            a.cap = Vec2d::new(24.0, 1.2);
            axis(&mut p, a);
        }
        "disable" | "none" | "off" => {
            p.prof.raw_passthrough = true;
            let mut a = mode_args(AccelMode::Noaccel);
            a.gain = true;
            axis(&mut p, a);
        }
        "cs2" => {
            let mut a = mode_args(AccelMode::Classic);
            a.acceleration = 0.004;
            a.exponent_classic = 2.0;
            a.input_offset = 0.0;
            a.limit = 1.6;
            a.cap = Vec2d::new(18.0, 1.6);
            a.cap_mode_val = CapMode::Out;
            axis(&mut p, a);
        }
        "apex" => {
            let mut a = mode_args(AccelMode::Power);
            a.scale = 2.2;
            a.exponent_power = 0.8;
            a.input_offset = 0.02;
            a.output_offset = 1.0;
            a.limit = 2.2;
            a.cap = Vec2d::new(28.0, 2.2);
            a.cap_mode_val = CapMode::Out;
            axis(&mut p, a);
        }
        "fps" => {
            let mut a = mode_args(AccelMode::Classic);
            a.acceleration = 0.005;
            a.exponent_classic = 2.0;
            a.input_offset = 0.01;
            a.limit = 1.8;
            a.cap = Vec2d::new(20.0, 1.8);
            a.cap_mode_val = CapMode::Out;
            axis(&mut p, a);
        }

        // ── Legacy Rust mode-named presets ─────────────────────────────────
        "default" | "noaccel" => {
            let a = mode_args(AccelMode::Noaccel);
            axis(&mut p, a);
        }
        "natural" => {
            let mut a = mode_args(AccelMode::Natural);
            a.decay_rate = 0.1;
            a.limit = 1.5;
            axis(&mut p, a);
        }
        "classic" => {
            let mut a = mode_args(AccelMode::Classic);
            a.acceleration = 0.005;
            a.exponent_classic = 2.0;
            a.cap = Vec2d::new(15.0, 1.5);
            a.cap_mode_val = CapMode::Out;
            axis(&mut p, a);
        }
        "power" => {
            let mut a = mode_args(AccelMode::Power);
            a.scale = 1.0;
            a.exponent_power = 0.05;
            axis(&mut p, a);
        }
        "synchronous" => {
            let mut a = mode_args(AccelMode::Synchronous);
            a.sync_speed = 5.0;
            a.motivity = 1.5;
            a.gamma = 1.0;
            a.smooth = 0.5;
            axis(&mut p, a);
        }
        "jump" => {
            let mut a = mode_args(AccelMode::Jump);
            a.cap = Vec2d::new(15.0, 1.5);
            a.smooth = 0.5;
            axis(&mut p, a);
        }
        _ => return None,
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_preset_names_remain_available() {
        for name in ["default", "natural", "classic", "power", "synchronous", "jump", "noaccel"] {
            assert!(make_preset(name).is_some(), "missing legacy preset {name}");
            assert!(preset_names().contains(&name));
        }
    }

    #[test]
    fn cpp_preset_values_match_reference() {
        let g = make_preset("gaming").unwrap();
        assert_eq!(g.prof.accel_x.mode, AccelMode::Classic);
        assert_eq!(g.prof.accel_x.acceleration, 0.005);
        assert_eq!(g.prof.accel_x.cap.y, 1.8);
        let v = make_preset("valorant").unwrap();
        assert_eq!(v.prof.accel_x.mode, AccelMode::Natural);
        assert_eq!(v.prof.accel_x.input_offset, 0.02);
        assert_eq!(v.prof.accel_x.cap, Vec2d::new(30.0, 2.0));
        let a = make_preset("apex").unwrap();
        assert_eq!(a.prof.accel_x.mode, AccelMode::Power);
        assert_eq!(a.prof.accel_x.exponent_power, 0.8);
        assert_eq!(a.prof.accel_x.output_offset, 1.0);
        assert_eq!(a.prof.accel_x.cap.y, 2.2);
        let d = make_preset("disable").unwrap();
        assert!(d.prof.raw_passthrough);
        assert!(make_preset("bogus").is_none());
    }
}
