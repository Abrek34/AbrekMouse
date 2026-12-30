#[test]
fn debug_power() {
    use rawaccel_core::accel::Modifier;
    use rawaccel_core::config::{load_config};
    use rawaccel_core::math::Vec2d;
    let cfg = load_config(std::path::Path::new("/home/a/.config/rawaccel/settings.json")).unwrap();
    let p = cfg.active_profile().unwrap();
    let mut m = Modifier::new(&p.prof);
    for v in [1.0,2.0,5.0,10.0,20.0,50.0,100.0] {
        let o = m.modify(Vec2d::new(v,0.0), 8.0);
        eprintln!("in={v} out_x={}", o.x);
    }
}
