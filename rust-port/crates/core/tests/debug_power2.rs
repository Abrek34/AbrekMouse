#[test]
fn debug_power2() {
    use rawaccel_core::accel::Modifier;
    use rawaccel_core::config::{load_config};
    use rawaccel_core::math::Vec2d;
    let mut cfg = load_config(std::path::Path::new("/home/a/.config/rawaccel/settings.json")).unwrap();
    let mut p = cfg.active_profile().unwrap().clone();
    for scale in [0.1, 1.0, 10.0, 100.0] {
        p.prof.accel_x.scale = scale;
        p.prof.accel_y.scale = scale;
        let mut m = Modifier::new(&p.prof);
        let o = m.modify(Vec2d::new(20.0,0.0), 8.0);
        eprintln!("scale={scale} in=20 out_x={}", o.x);
    }
}
