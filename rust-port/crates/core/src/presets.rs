use crate::config::{AccelArgs, AccelMode, CapMode, DeviceProfile};
use crate::math::Vec2d;

pub fn preset_names() -> Vec<&'static str> {
    vec!["default", "natural", "classic", "power", "synchronous", "jump", "noaccel"]
}

pub fn make_preset(name: &str) -> Option<DeviceProfile> {
    let mut p = DeviceProfile::default();
    p.name = name.to_string();
    p.prof.name = name.to_string();
    match name {
        "default" | "noaccel" => {
            p.prof.accel_x.mode = AccelMode::Noaccel;
            p.prof.accel_y.mode = AccelMode::Noaccel;
        }
        "natural" => {
            let mut a = AccelArgs::default();
            a.mode = AccelMode::Natural;
            a.decay_rate = 0.1;
            a.limit = 1.5;
            a.gain = true;
            p.prof.accel_x = a.clone();
            p.prof.accel_y = a;
        }
        "classic" => {
            let mut a = AccelArgs::default();
            a.mode = AccelMode::Classic;
            a.acceleration = 0.005;
            a.exponent_classic = 2.0;
            a.gain = true;
            a.cap = Vec2d::new(15.0, 1.5);
            a.cap_mode_val = CapMode::Out;
            p.prof.accel_x = a.clone();
            p.prof.accel_y = a;
        }
        "power" => {
            let mut a = AccelArgs::default();
            a.mode = AccelMode::Power;
            a.scale = 1.0;
            a.exponent_power = 0.05;
            a.gain = true;
            p.prof.accel_x = a.clone();
            p.prof.accel_y = a;
        }
        "synchronous" => {
            let mut a = AccelArgs::default();
            a.mode = AccelMode::Synchronous;
            a.sync_speed = 5.0;
            a.motivity = 1.5;
            a.gamma = 1.0;
            a.smooth = 0.5;
            a.gain = true;
            p.prof.accel_x = a.clone();
            p.prof.accel_y = a;
        }
        "jump" => {
            let mut a = AccelArgs::default();
            a.mode = AccelMode::Jump;
            a.cap = Vec2d::new(15.0, 1.5);
            a.smooth = 0.5;
            a.gain = true;
            p.prof.accel_x = a.clone();
            p.prof.accel_y = a;
        }
        _ => return None,
    }
    Some(p)
}
