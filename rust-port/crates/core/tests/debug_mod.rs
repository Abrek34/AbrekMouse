#[test]
fn debug_mod() {
    use rawaccel_core::accel::Modifier;
    use rawaccel_core::config::{AppConfig, load_config};
    use rawaccel_core::math::Vec2d;
    let cfg = load_config(std::path::Path::new("/home/a/.config/rawaccel/settings.json")).unwrap();
    let p = cfg.active_profile().unwrap();
    eprintln!("mode={:?} acc={} exp={} limit={} cap={:?} gain={} passthrough={}", p.prof.accel_x.mode, p.prof.accel_x.acceleration, p.prof.accel_x.exponent_classic, p.prof.accel_x.limit, p.prof.accel_x.cap, p.prof.accel_x.gain, p.prof.raw_passthrough);
    let mut m = Modifier::new(&p.prof);
    for v in [1.0,2.0,5.0,10.0,20.0,50.0] {
        let o = m.modify(Vec2d::new(v,0.0), 8.0);
        eprintln!("in={v} out={:?}", o);
    }
}
