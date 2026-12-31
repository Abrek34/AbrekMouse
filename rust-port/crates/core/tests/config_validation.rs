use rawaccel_core::config::{
    app_config_from_json, from_windows_json, load_config, to_windows_json, to_windows_value,
    validate_config, validate_config_file, validate_config_json, validate_device_config,
    validate_device_profile, validate_profile, AccelArgs, AccelMode, AppConfig, CapMode, DeviceConfig, DeviceProfile,
    Profile, SpeedArgs, DEFAULT_TIME_MAX, DEFAULT_TIME_MIN,
};
use rawaccel_core::math::Vec2d;
use serde_json::json;

fn valid_lut_profile() -> Profile {
    let mut p = Profile::default();
    p.accel_x.mode = AccelMode::Lookup;
    p.accel_x.length = 4;
    p.accel_x.data = vec![1.0, 1.5, 2.0, 2.5];
    p
}

fn has_error(errors: &[String], needle: &str) -> bool {
    errors.iter().any(|e| e.contains(needle))
}

#[test]
fn legacy_device_config_loads_with_new_field_defaults() {
    let old_json = r#"{
        "profiles": [{
            "device_id": "",
            "name": "default",
            "dev_cfg": { "disable": false, "dpi": 800, "polling_rate": 1000 },
            "prof": {
                "name": "default",
                "raw_passthrough": true,
                "accel_x": { "mode": "noaccel" },
                "accel_y": { "mode": "noaccel" },
                "output_dpi": 1000.0
            },
            "match_app": ""
        }],
        "active_profile": "default",
        "use_raw_input": true,
        "version": "1.0.0"
    }"#;
    let mut path = std::env::temp_dir();
    path.push(format!("rawaccel-legacy-{}-{}.json", std::process::id(), line!()));
    std::fs::write(&path, old_json).unwrap();
    let cfg = load_config(&path).unwrap();
    let _ = std::fs::remove_file(&path);

    let dc = &cfg.profiles[0].dev_cfg;
    assert_eq!(dc.dpi, 800);
    assert_eq!(dc.polling_rate, 1000);
    assert!(!dc.disable);
    assert!(!dc.set_extra_info);
    assert!(!dc.poll_time_lock);
    assert_eq!(dc.minimum_time, DEFAULT_TIME_MIN);
    assert_eq!(dc.maximum_time, DEFAULT_TIME_MAX);
    assert!(cfg.profiles[0].prof.raw_passthrough);

    // Camel-case aliases from original RawAccel config are accepted too.
    let aliased: DeviceConfig = serde_json::from_str(
        r#"{
            "setExtraInfo": true,
            "pollTimeLock": true,
            "dpi": 1600,
            "pollingRate": 500,
            "minimumTime": 0.25,
            "maximumTime": 25.0
        }"#,
    )
    .unwrap();
    assert!(aliased.set_extra_info);
    assert!(aliased.poll_time_lock);
    assert_eq!(aliased.dpi, 1600);
    assert_eq!(aliased.polling_rate, 500);
    assert_eq!(aliased.minimum_time, 0.25);
    assert_eq!(aliased.maximum_time, 25.0);
}

#[test]
fn device_dpi_and_time_policy_match_original_device_setup() {
    let dc = DeviceConfig::default(); // dpi=800, polling=1000, poll_time_lock=false
    assert_eq!(dc.dpi_factor(), 1.25);
    let policy = dc.time_policy();
    assert!(policy.keep_time);
    // keep_time uses kernel timestamps clamped by the configured window; a
    // configured polling rate must NOT overwrite minimum_time.
    assert_eq!(policy.min_time, DEFAULT_TIME_MIN);
    assert_eq!(policy.max_time, 100.0);
    assert_eq!(dc.effective_time_ms(0.2), 0.2);
    assert_eq!(dc.effective_time_ms(5.0), 5.0);
    assert_eq!(dc.effective_time_ms(200.0), 100.0);
    assert_eq!(dc.effective_time_ms(f64::NAN), DEFAULT_TIME_MIN);
    assert_eq!(dc.effective_time_ms(f64::INFINITY), DEFAULT_TIME_MIN);

    let mut locked = dc.clone();
    locked.poll_time_lock = true;
    let p = locked.time_policy();
    assert!(!p.keep_time);
    assert_eq!(p.min_time, 1.0);
    assert_eq!(p.max_time, 1.0);
    assert_eq!(locked.effective_time_ms(7.5), 1.0);
    assert_eq!(locked.effective_time_ms(-3.0), 1.0);

    // poll_time_lock + polling_rate=0: without a measured rate hint the
    // configured clamp is used; a measured/detected rate turns the lock into
    // a fixed interval (automatic adjustment).
    let mut no_rate = dc.clone();
    no_rate.polling_rate = 0;
    no_rate.poll_time_lock = true;
    no_rate.minimum_time = 0.25;
    no_rate.maximum_time = 50.0;
    let p = no_rate.time_policy();
    assert!(p.keep_time);
    assert_eq!(p.min_time, 0.25);
    assert_eq!(p.max_time, 50.0);
    assert_eq!(no_rate.effective_time_ms(0.1), 0.25);
    assert_eq!(no_rate.effective_time_ms(75.0), 50.0);
    let auto = no_rate.time_policy_with_rate(4000);
    assert!(!auto.keep_time);
    assert_eq!(auto.min_time, 0.25);
    assert_eq!(auto.max_time, 0.25);
    assert_eq!(no_rate.effective_time_ms_with_rate(10.0, 4000), 0.25);
    // Out-of-range hints are bounded by POLL_RATE_MAX.
    let auto8k = no_rate.time_policy_with_rate(99_999);
    assert_eq!(auto8k.min_time, 1000.0 / 8000.0);

    // Configured minimum_time is respected under keep_time even when a poll
    // rate is present (previously it was overwritten by 1000/rate).
    let mut overridden = dc.clone();
    overridden.minimum_time = 5.0;
    let p = overridden.time_policy();
    assert_eq!(p.min_time, 5.0);

    // A 2/4/8 kHz mouse with a stale/default polling_rate=1000 no longer
    // clamps real sub-millisecond report intervals up to 1 ms.
    let mut high_rate_keep = dc.clone();
    high_rate_keep.polling_rate = 1000;
    assert_eq!(high_rate_keep.effective_time_ms(0.25), 0.25);
    assert_eq!(high_rate_keep.effective_time_ms(0.125), 0.125);
    assert_eq!(high_rate_keep.effective_time_ms(0.01), DEFAULT_TIME_MIN);
    // An automatic (polling_rate=0) lock does not interfere with keep_time.
    let mut auto_keep = dc.clone();
    auto_keep.polling_rate = 0;
    assert_eq!(auto_keep.effective_time_ms_with_rate(0.125, 8000), 0.125);

    let mut high_rate = dc.clone();
    high_rate.polling_rate = 8000;
    high_rate.poll_time_lock = true;
    let p = high_rate.time_policy();
    assert_eq!(p.min_time, 0.125);
    assert_eq!(p.max_time, 0.125);

    // DPI 0 is the original "no normalization" sentinel.
    let mut no_dpi = dc.clone();
    no_dpi.dpi = 0;
    assert_eq!(no_dpi.dpi_factor(), 1.0);
    let mut dpi_3200 = dc.clone();
    dpi_3200.dpi = 3200;
    assert_eq!(dpi_3200.dpi_factor(), 0.3125);
}

#[test]
fn device_sanitize_and_validation() {
    assert!(validate_device_config(&DeviceConfig::default()).is_empty());

    let mut zero = DeviceConfig::default();
    zero.dpi = 0;
    zero.polling_rate = 0;
    assert!(validate_device_config(&zero).is_empty());

    let bad = DeviceConfig {
        disable: false,
        set_extra_info: false,
        poll_time_lock: false,
        dpi: -1,
        polling_rate: -1,
        minimum_time: 0.0,
        maximum_time: -5.0,
    };
    let errs = validate_device_config(&bad);
    assert!(has_error(&errs, "dpi can not be negative"), "{errs:?}");
    assert!(has_error(&errs, "polling rate can not be negative"), "{errs:?}");
    assert!(has_error(&errs, "minimum time must be positive"), "{errs:?}");
    assert!(has_error(&errs, "max time is less than min time"), "{errs:?}");

    let mut reverse = DeviceConfig::default();
    reverse.minimum_time = 10.0;
    reverse.maximum_time = 5.0;
    let errs = validate_device_config(&reverse);
    assert!(has_error(&errs, "max time is less than min time"), "{errs:?}");

    let mut nan = DeviceConfig::default();
    nan.minimum_time = f64::NAN;
    assert!(has_error(&validate_device_config(&nan), "minimum time must be positive"));

    let mut sanitized = bad.clone();
    sanitized.sanitize();
    assert_eq!(sanitized.dpi, 0);
    assert_eq!(sanitized.polling_rate, 0);
    assert_eq!(sanitized.minimum_time, DEFAULT_TIME_MIN);
    assert_eq!(sanitized.maximum_time, DEFAULT_TIME_MAX);
    assert!(sanitized.maximum_time >= sanitized.minimum_time);

    let mut sanitized_reverse = reverse.clone();
    sanitized_reverse.sanitize();
    assert_eq!(sanitized_reverse.maximum_time, 10.0);
}

#[test]
fn profile_validation_matches_original_rules() {
    assert!(validate_config(&AppConfig::default()).is_empty());

    let mut p = Profile::default();
    p.degrees_snap = 46.0;
    assert!(has_error(&validate_profile(&p), "snap angle must be between 0 and 45 degrees"));
    p.degrees_snap = 45.0;
    assert!(validate_profile(&p).is_empty());

    let mut p = Profile::default();
    // 0 is the "no output-DPI normalization" sentinel in the Linux port.
    p.output_dpi = 0.0;
    assert!(validate_profile(&p).is_empty());
    p.output_dpi = -1.0;
    assert!(has_error(&validate_profile(&p), "output DPI"));
    p.output_dpi = 0.5;
    assert!(has_error(&validate_profile(&p), "output DPI must be 0 or at least 1"));
    p.output_dpi = 32001.0;
    assert!(has_error(&validate_profile(&p), "output DPI must be at most 32000"));
    p.output_dpi = 1000.0;
    p.yx_output_dpi_ratio = 0.0;
    assert!(has_error(&validate_profile(&p), "Y/X output DPI ratio must be positive"));
    p.yx_output_dpi_ratio = 1.0;
    p.lr_output_dpi_ratio = -1.0;
    assert!(has_error(&validate_profile(&p), "L/R output DPI ratio must be positive"));
    p.lr_output_dpi_ratio = 1.0;
    p.ud_output_dpi_ratio = 0.0;
    assert!(has_error(&validate_profile(&p), "U/D output DPI ratio must be positive"));

    let mut p = Profile::default();
    p.domain_weights = Vec2d::new(0.0, 1.0);
    assert!(has_error(&validate_profile(&p), "domain weight x must be positive"));
    p.domain_weights = Vec2d::new(1.0, -1.0);
    assert!(has_error(&validate_profile(&p), "domain weight y must be positive"));
    p.domain_weights = Vec2d::new(1.0, 1.0);
    p.range_weights = Vec2d::new(-0.1, 1.0);
    assert!(has_error(&validate_profile(&p), "range weight x can not be negative"));
    p.range_weights = Vec2d::new(1.0, 1.0);
    p.speed_processor_args.lp_norm = 0.0;
    assert!(has_error(&validate_profile(&p), "Lp norm must be positive"));

    let mut p = Profile::default();
    p.name.clear();
    assert!(has_error(&validate_profile(&p), "profile name can not be empty"));

    let mut p = Profile::default();
    p.speed_min = 5.0;
    p.speed_max = 2.0;
    assert!(has_error(&validate_profile(&p), "max speed is less than min speed"));
    p.speed_max = -1.0;
    assert!(has_error(&validate_profile(&p), "speed cap is negative"));

    let mut p = Profile::default();
    p.accel_x.acceleration = 0.0;
    assert!(has_error(&validate_profile(&p), "acceleration must be positive"));
    p.accel_x.acceleration = 0.005;
    p.accel_x.scale = 0.0;
    assert!(has_error(&validate_profile(&p), "scale must be positive"));
    p.accel_x.scale = 1.0;
    p.accel_x.gamma = 0.0;
    assert!(has_error(&validate_profile(&p), "gamma must be positive"));
    p.accel_x.gamma = 1.0;
    p.accel_x.decay_rate = 0.0;
    assert!(has_error(&validate_profile(&p), "decay rate must be positive"));
    p.accel_x.decay_rate = 0.1;
    p.accel_x.motivity = 1.0;
    assert!(has_error(&validate_profile(&p), "motivity must be greater than 1"));
    p.accel_x.motivity = 1.5;
    p.accel_x.exponent_classic = 1.0;
    assert!(has_error(&validate_profile(&p), "exponent must be greater than 1"));
    p.accel_x.exponent_classic = 2.0;
    p.accel_x.exponent_power = 0.0;
    assert!(has_error(&validate_profile(&p), "exponent must be positive"));
    p.accel_x.exponent_power = 0.05;
    p.accel_x.limit = 0.0;
    assert!(has_error(&validate_profile(&p), "limit must be positive"));
    p.accel_x.limit = 1.5;
    p.accel_x.sync_speed = 0.0;
    assert!(has_error(&validate_profile(&p), "synchronous speed must be positive"));
    p.accel_x.sync_speed = 5.0;
    p.accel_x.smooth = 1.1;
    assert!(has_error(&validate_profile(&p), "smooth must be between 0 and 1"));
    p.accel_x.smooth = 0.5;
    p.accel_x.input_offset = -0.1;
    assert!(has_error(&validate_profile(&p), "offset can not be negative"));
    p.accel_x.input_offset = 0.0;
    p.accel_x.output_offset = -0.1;
    assert!(has_error(&validate_profile(&p), "offset can not be negative"));

    let mut jump = Profile::default();
    jump.accel_x.mode = AccelMode::Jump;
    jump.accel_x.cap = Vec2d::new(0.0, 1.5);
    assert!(has_error(&validate_profile(&jump), "cap (input) can not be 0"));
    jump.accel_x.cap = Vec2d::new(15.0, 0.0);
    assert!(has_error(&validate_profile(&jump), "cap (output) can not be 0"));

    let mut classic = Profile::default();
    classic.accel_x.mode = AccelMode::Classic;
    classic.accel_x.cap_mode_val = CapMode::Io;
    classic.accel_x.cap = Vec2d::new(5.0, 1.5);
    classic.accel_x.input_offset = 10.0;
    assert!(has_error(&validate_profile(&classic), "cap < offset"));
    classic.accel_x.cap_mode_val = CapMode::Out;
    assert!(validate_profile(&classic).is_empty());

    let mut power = Profile::default();
    power.accel_x.mode = AccelMode::Power;
    power.accel_x.cap_mode_val = CapMode::Io;
    power.accel_x.cap = Vec2d::new(15.0, 1.0);
    power.accel_x.output_offset = 2.0;
    assert!(has_error(&validate_profile(&power), "cap < offset"));
    power.accel_x.cap_mode_val = CapMode::In;
    assert!(validate_profile(&power).is_empty());

    // Original validator only checks argsY in separate (whole=false) mode.
    let mut sep = Profile::default();
    sep.accel_y.acceleration = 0.0;
    sep.speed_processor_args.whole = true;
    assert!(validate_profile(&sep).is_empty());
    sep.speed_processor_args.whole = false;
    assert!(has_error(&validate_profile(&sep), "acceleration must be positive"));

    let mut cfg = AppConfig::default();
    cfg.profiles[0].prof.degrees_snap = 50.0;
    let errs = cfg.validate();
    assert!(has_error(&errs, "profiles[0] (default).prof"));
    assert!(has_error(&errs, "snap angle"));
}

#[test]
fn lut_validation_constraints() {
    assert!(validate_profile(&valid_lut_profile()).is_empty());

    let mut p = valid_lut_profile();
    p.accel_x.length = 2;
    p.accel_x.data = vec![1.0, 1.5];
    assert!(has_error(&validate_profile(&p), "lookup mode requires at least 2 points"));

    let mut p = Profile::default();
    p.accel_x.mode = AccelMode::Lookup;
    p.accel_x.length = 0;
    p.accel_x.data.clear();
    assert!(has_error(&validate_profile(&p), "lookup mode requires at least 2 points"));

    let mut p = valid_lut_profile();
    p.accel_x.length = 516;
    p.accel_x.data = vec![1.0; 516];
    assert!(has_error(&validate_profile(&p), "too many data points (max=257)"));

    let mut p = valid_lut_profile();
    p.accel_x.length = 5;
    p.accel_x.data = vec![1.0, 1.5, 2.0, 2.5, 3.0];
    assert!(has_error(&validate_profile(&p), "LUT length must be even"));

    let mut p = valid_lut_profile();
    p.accel_x.length = 6;
    assert!(has_error(&validate_profile(&p), "LUT data has fewer values than length"));

    let mut p = valid_lut_profile();
    p.accel_x.data[1] = f32::NAN;
    assert!(has_error(&validate_profile(&p), "must be finite"));

    let mut p = valid_lut_profile();
    p.accel_x.data = vec![2.0, 1.5, 2.0, 2.5]; // duplicate x
    assert!(has_error(&validate_profile(&p), "strictly ascending"));
    p.accel_x.data = vec![3.0, 1.5, 2.0, 2.5]; // descending x
    assert!(has_error(&validate_profile(&p), "strictly ascending"));

    let mut p = valid_lut_profile();
    p.accel_x.data = vec![1.0, 0.0, 2.0, 2.5];
    assert!(has_error(&validate_profile(&p), "y must be positive"));
    p.accel_x.data = vec![1.0, -1.0, 2.0, 2.5];
    assert!(has_error(&validate_profile(&p), "y must be positive"));

    let mut p = valid_lut_profile();
    p.accel_x.data = vec![0.0, 1.0, 2.0, 2.5];
    assert!(has_error(&validate_profile(&p), "x must be positive"));
    p.accel_x.data = vec![-1.0, 1.0, 2.0, 2.5];
    assert!(has_error(&validate_profile(&p), "x must be positive"));

    // Stored LUT curve in a non-lookup mode is still checked for structure.
    let mut p = Profile::default();
    p.accel_x.length = 4;
    p.accel_x.data = vec![2.0, 1.0, 1.0, 1.0];
    assert!(has_error(&validate_profile(&p), "strictly ascending"));
    p.accel_x.length = 3;
    assert!(has_error(&validate_profile(&p), "LUT length must be even"));

    // Raw JSON validation reports invalid values before sanitize masks them.
    let mut value = serde_json::to_value(AppConfig::default()).unwrap();
    value["profiles"][0]["prof"]["output_dpi"] = json!(-5.0);
    let text = value.to_string();
    let errs = validate_config_json(&text).unwrap();
    assert!(has_error(&errs, "output DPI"));
    let sanitized = app_config_from_json(&text).unwrap();
    assert_eq!(sanitized.profiles[0].prof.output_dpi, 0.0);
    value["profiles"][0]["prof"]["output_dpi"] = json!(0.5);
    let text = value.to_string();
    let errs = validate_config_json(&text).unwrap();
    assert!(has_error(&errs, "output DPI"));
    let sanitized = app_config_from_json(&text).unwrap();
    assert_eq!(sanitized.profiles[0].prof.output_dpi, 1.0);
}

fn windows_profile(name: &str, args_x: serde_json::Value) -> serde_json::Value {
    json!({
        "name": name,
        "Stretches domain for horizontal vs vertical inputs": {"x": 1.0, "y": 1.5},
        "Stretches accel range for horizontal vs vertical inputs": {"x": 2.0, "y": 1.0},
        "Whole or horizontal accel parameters": args_x,
        "Vertical accel parameters": {
            "mode": "noaccel",
            "Gain / Velocity": true,
            "inputOffset": 0.0,
            "outputOffset": 0.0,
            "acceleration": 0.005,
            "decayRate": 0.1,
            "gamma": 1.0,
            "motivity": 1.5,
            "exponentClassic": 2.0,
            "scale": 1.0,
            "exponentPower": 0.05,
            "limit": 1.5,
            "syncSpeed": 5.0,
            "smooth": 0.5,
            "Cap / Jump": {"x": 15.0, "y": 1.5},
            "Cap mode": "output",
            "data": []
        },
        "Input speed calculation parameters": {
            "Whole/combined accel (set false for 'by component' mode)": true,
            "lpNorm": 3.0,
            "Time in ms after which an input is weighted at half its original value.": 4.0,
            "Time in ms after which scale is weighted at half its original value.": 5.0,
            "Time in ms after which an output is weighted at half its original value.": 6.0
        },
        "Output DPI": 1600.0,
        "Y/X output DPI ratio (vertical sens multiplier)": 0.9,
        "L/R output DPI ratio (left sens multiplier)": 1.1,
        "U/D output DPI ratio (up sens multiplier)": 0.8,
        "Degrees of rotation": 5.0,
        "Degrees of angle snapping": 10.0,
        "Input Speed Cap": 50.0
    })
}

#[test]
fn windows_json_import_export() {
    let classic_args = json!({
        "mode": "classic",
        "Gain / Velocity": false,
        "inputOffset": 0.5,
        "outputOffset": 1.0,
        "acceleration": 0.01,
        "decayRate": 0.2,
        "gamma": 1.2,
        "motivity": 1.8,
        "exponentClassic": 2.5,
        "scale": 1.2,
        "exponentPower": 0.06,
        "limit": 1.7,
        "syncSpeed": 6.0,
        "smooth": 0.4,
        "Cap / Jump": {"x": 20.0, "y": 2.0},
        "Cap mode": "in_out",
        "data": []
    });
    let lut_args = json!({
        "mode": "lut",
        "Gain / Velocity": true,
        "Cap / Jump": {"x": 15.0, "y": 1.5},
        "Cap mode": "output",
        "data": [1.0, 1.5, 2.0, 2.5]
    });
    let original = json!({
        "version": "1.2.12",
        "defaultDeviceConfig": {
            "disable": false,
            "setExtraInfo": true,
            "pollTimeLock": true,
            "dpi": 1600,
            "pollingRate": 500,
            "minimumTime": 0.25,
            "maximumTime": 50.0
        },
        "profiles": [
            windows_profile("gaming", classic_args),
            windows_profile("lutprofile", lut_args)
        ],
        "devices": [
            {
                "name": "G502",
                "profile": "gaming",
                "id": "usb-1234",
                "config": {
                    "disable": true,
                    "setExtraInfo": false,
                    "pollTimeLock": false,
                    "dpi": 800,
                    "pollingRate": 1000,
                    "minimumTime": 0.125,
                    "maximumTime": 20.0
                }
            },
            {
                "name": "Default",
                "profile": "gaming",
                "id": "",
                "config": {
                    "disable": false,
                    "dpi": 0,
                    "pollingRate": 0,
                    "minimumTime": 0.0625,
                    "maximumTime": 100.0
                }
            }
        ]
    });

    let cfg = from_windows_json(&original.to_string()).unwrap();
    assert_eq!(cfg.profiles.len(), 3);
    assert_eq!(cfg.active_profile, "gaming");
    assert_eq!(cfg.version, "1.2.12");

    let gaming = &cfg.profiles[0];
    assert_eq!(gaming.name, "gaming");
    assert_eq!(gaming.dev_cfg.dpi, 1600);
    assert_eq!(gaming.dev_cfg.polling_rate, 500);
    assert!(gaming.dev_cfg.set_extra_info);
    assert!(gaming.dev_cfg.poll_time_lock);
    assert_eq!(gaming.dev_cfg.minimum_time, 0.25);
    assert_eq!(gaming.dev_cfg.maximum_time, 50.0);
    assert_eq!(gaming.prof.domain_weights, Vec2d::new(1.0, 1.5));
    assert_eq!(gaming.prof.range_weights, Vec2d::new(2.0, 1.0));
    assert_eq!(gaming.prof.accel_x.mode, AccelMode::Classic);
    assert!(!gaming.prof.accel_x.gain);
    assert_eq!(gaming.prof.accel_x.input_offset, 0.5);
    assert_eq!(gaming.prof.accel_x.output_offset, 1.0);
    assert_eq!(gaming.prof.accel_x.cap, Vec2d::new(20.0, 2.0));
    assert_eq!(gaming.prof.accel_x.cap_mode_val, CapMode::Io);
    assert_eq!(gaming.prof.accel_x.exponent_classic, 2.5);
    assert_eq!(gaming.prof.speed_processor_args.lp_norm, 3.0);
    assert_eq!(gaming.prof.speed_processor_args.input_speed_smooth_halflife, 4.0);
    assert_eq!(gaming.prof.speed_processor_args.scale_smooth_halflife, 5.0);
    assert_eq!(gaming.prof.speed_processor_args.output_speed_smooth_halflife, 6.0);
    assert_eq!(gaming.prof.output_dpi, 1600.0);
    assert_eq!(gaming.prof.yx_output_dpi_ratio, 0.9);
    assert_eq!(gaming.prof.lr_output_dpi_ratio, 1.1);
    assert_eq!(gaming.prof.ud_output_dpi_ratio, 0.8);
    assert_eq!(gaming.prof.degrees_rotation, 5.0);
    assert_eq!(gaming.prof.degrees_snap, 10.0);
    assert_eq!(gaming.prof.speed_max, 50.0);

    let lut = &cfg.profiles[1];
    assert_eq!(lut.prof.accel_x.mode, AccelMode::Lookup);
    assert_eq!(lut.prof.accel_x.length, 4);
    assert_eq!(lut.prof.accel_x.data, vec![1.0, 1.5, 2.0, 2.5]);
    assert_eq!(lut.prof.accel_x.cap_mode_val, CapMode::Out);

    let device = &cfg.profiles[2];
    assert_eq!(device.device_id, "usb-1234");
    assert_eq!(device.name, "G502");
    assert!(device.dev_cfg.disable);
    assert_eq!(device.dev_cfg.dpi, 800);
    assert_eq!(device.dev_cfg.minimum_time, 0.125);
    assert_eq!(device.dev_cfg.maximum_time, 20.0);
    assert_eq!(device.prof.accel_x.mode, AccelMode::Classic);
    assert_eq!(device.prof.accel_x.cap.x, 20.0);

    let exported = to_windows_value(&cfg);
    assert_eq!(exported["version"], "1.2.12");
    let ddc = &exported["defaultDeviceConfig"];
    assert_eq!(ddc["disable"], false);
    assert_eq!(ddc["setExtraInfo"], true);
    assert_eq!(
        ddc["Use constant time interval based on polling rate"],
        true
    );
    assert_eq!(
        ddc["DPI (normalizes input speed unit: counts/ms -> in/s)"],
        1600
    );
    assert_eq!(
        ddc["Polling rate Hz (keep at 0 for automatic adjustment)"],
        500
    );
    assert_eq!(ddc["minimumTime"], 0.25);
    assert_eq!(ddc["maximumTime"], 50.0);

    let profiles = exported["profiles"].as_array().unwrap();
    assert_eq!(profiles[0]["name"], "gaming");
    let ax = &profiles[0]["Whole or horizontal accel parameters"];
    assert_eq!(ax["mode"], "classic");
    assert_eq!(ax["Gain / Velocity"], false);
    assert_eq!(ax["inputOffset"], 0.5);
    assert_eq!(ax["Cap / Jump"]["x"], 20.0);
    assert_eq!(ax["Cap / Jump"]["y"], 2.0);
    assert_eq!(ax["Cap mode"], "in_out");
    let sp = &profiles[0]["Input speed calculation parameters"];
    assert_eq!(sp["Whole/combined accel (set false for 'by component' mode)"], true);
    assert_eq!(sp["lpNorm"], 3.0);
    assert_eq!(
        sp["Time in ms after which an input is weighted at half its original value."],
        4.0
    );
    assert_eq!(profiles[0]["Output DPI"], 1600.0);
    assert_eq!(
        profiles[0]["Y/X output DPI ratio (vertical sens multiplier)"],
        0.9
    );
    assert_eq!(profiles[0]["Degrees of rotation"], 5.0);
    assert_eq!(profiles[0]["Input Speed Cap"], 50.0);
    assert_eq!(profiles[1]["Whole or horizontal accel parameters"]["mode"], "lut");
    assert_eq!(
        profiles[1]["Whole or horizontal accel parameters"]["data"],
        json!([1.0, 1.5, 2.0, 2.5])
    );

    let devices = exported["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["id"], "usb-1234");
    assert_eq!(devices[0]["name"], "G502");
    assert_eq!(devices[0]["profile"], "G502");
    assert_eq!(devices[0]["config"]["disable"], true);
    assert_eq!(
        devices[0]["config"]["DPI (normalizes input speed unit: counts/ms -> in/s)"],
        800
    );

    // Exported JSON is itself accepted by the importer.
    let reparsed = from_windows_json(&exported.to_string()).unwrap();
    assert_eq!(reparsed.active_profile, "gaming");
    assert_eq!(reparsed.profiles[0].prof.accel_x.cap, Vec2d::new(20.0, 2.0));
    assert!(reparsed
        .profiles
        .iter()
        .any(|p| p.device_id == "usb-1234"
            && p.dev_cfg.disable
            && p.prof.accel_x.mode == AccelMode::Classic));

    // Round-trip through the public string API too.
    let string_json = to_windows_json(&cfg).unwrap();
    assert!(string_json.contains("\"Output DPI\""));
    assert!(from_windows_json(&string_json).is_ok());

    // Original RawAccel has no "linear" accel mode; reject it rather than
    // silently degrading to noaccel.
    let mut bad = original.clone();
    bad["profiles"][0]["Whole or horizontal accel parameters"]["mode"] = json!("linear");
    assert!(from_windows_json(&bad.to_string()).is_err());

    // Invalid LUT (wrong number of values / descending x) is rejected.
    let mut bad_lut = original.clone();
    bad_lut["profiles"][1]["Whole or horizontal accel parameters"]["data"] = json!([1.0, 1.0]);
    assert!(from_windows_json(&bad_lut.to_string()).is_err());
    let mut bad_lut = original.clone();
    bad_lut["profiles"][1]["Whole or horizontal accel parameters"]["data"] =
        json!([2.0, 1.0, 1.0, 1.0]);
    assert!(from_windows_json(&bad_lut.to_string()).is_err());

    // Wrongly typed numeric/boolean fields are rejected instead of silently
    // falling back to defaults.
    let mut bad_type = original.clone();
    bad_type["profiles"][0]["Whole or horizontal accel parameters"]["acceleration"] =
        json!("fast");
    assert!(from_windows_json(&bad_type.to_string()).is_err());
    let mut bad_bool = original.clone();
    bad_bool["profiles"][0]["Whole or horizontal accel parameters"]["Gain / Velocity"] =
        json!("yes");
    assert!(from_windows_json(&bad_bool.to_string()).is_err());
    let mut bad_speed = original.clone();
    bad_speed["profiles"][0]["Input speed calculation parameters"]["lpNorm"] = json!([2]);
    assert!(from_windows_json(&bad_speed.to_string()).is_err());
}

#[test]
fn windows_import_accepts_field_name_aliases_and_array_vecs() {
    let original = json!({
        "version": "1.2.12",
        "defaultDeviceConfig": {"disable": false, "polling_rate": 1000, "dpi": 800},
        "profiles": [{
            "name": "aliases",
            "domainXY": [1.0, 2.0],
            "rangeXY": [0.5, 1.0],
            "argsX": {
                "mode": "power",
                "gain": false,
                "scale": 1.5,
                "exponentPower": 0.05,
                "cap": [15.0, 1.5],
                "capMode": "input"
            },
            "inputSpeedArgs": {
                "combineMagnitudes": false,
                "lp_norm": 2.5,
                "scaleSmoothHalflife": 2.0
            },
            "outputDPI": 1200.0,
            "yxOutputDPIRatio": 0.75,
            "rotation": 3.0,
            "snap": 4.0,
            "maximumSpeed": 30.0
        }]
    });
    let cfg = from_windows_json(&original.to_string()).unwrap();
    let p = &cfg.profiles[0];
    assert_eq!(p.prof.domain_weights, Vec2d::new(1.0, 2.0));
    assert_eq!(p.prof.range_weights, Vec2d::new(0.5, 1.0));
    assert_eq!(p.prof.accel_x.mode, AccelMode::Power);
    assert!(!p.prof.accel_x.gain);
    assert_eq!(p.prof.accel_x.scale, 1.5);
    assert_eq!(p.prof.accel_x.cap_mode_val, CapMode::In);
    assert!(!p.prof.speed_processor_args.whole);
    assert_eq!(p.prof.speed_processor_args.lp_norm, 2.5);
    assert_eq!(p.prof.speed_processor_args.scale_smooth_halflife, 2.0);
    assert_eq!(p.prof.output_dpi, 1200.0);
    assert_eq!(p.prof.degrees_snap, 4.0);
    assert_eq!(p.prof.speed_max, 30.0);
}

#[test]
fn windows_import_accepts_original_device_config_property_names() {
    let original = json!({
        "version": "1.2.12",
        "defaultDeviceConfig": {
            "disable": false,
            "setExtraInfo": true,
            "Use constant time interval based on polling rate": true,
            "DPI (normalizes input speed unit: counts/ms -> in/s)": 3200,
            "Polling rate Hz (keep at 0 for automatic adjustment)": 4000,
            "minimumTime": 0.2,
            "maximumTime": 30.0
        },
        "profiles": [
            windows_profile("canonical", json!({"mode": "noaccel"}))
        ],
        "devices": [{
            "name": "Canonical Mouse",
            "profile": "canonical",
            "id": "usb-canonical",
            "config": {
                "disable": true,
                "setExtraInfo": false,
                "Use constant time interval based on polling rate": false,
                "DPI (normalizes input speed unit: counts/ms -> in/s)": 800,
                "Polling rate Hz (keep at 0 for automatic adjustment)": 1000,
                "minimumTime": 0.125,
                "maximumTime": 20.0
            }
        }]
    });
    let cfg = from_windows_json(&original.to_string()).unwrap();
    let dc = &cfg.profiles[0].dev_cfg;
    assert!(dc.set_extra_info);
    assert!(dc.poll_time_lock);
    assert_eq!(dc.dpi, 3200);
    assert_eq!(dc.polling_rate, 4000);
    assert_eq!(dc.minimum_time, 0.2);
    assert_eq!(dc.maximum_time, 30.0);

    let dev = cfg.profiles.iter().find(|p| p.device_id == "usb-canonical").unwrap();
    assert_eq!(dev.name, "Canonical Mouse");
    assert!(dev.dev_cfg.disable);
    assert!(!dev.dev_cfg.poll_time_lock);
    assert_eq!(dev.dev_cfg.dpi, 800);
    assert_eq!(dev.dev_cfg.polling_rate, 1000);
    assert_eq!(dev.dev_cfg.minimum_time, 0.125);
    assert_eq!(dev.dev_cfg.maximum_time, 20.0);
}

#[test]
fn config_level_validation_reports_structural_errors() {
    let mut cfg = AppConfig::default();
    cfg.profiles.clear();
    assert!(has_error(&validate_config(&cfg), "profiles must not be empty"));

    let mut cfg = AppConfig::default();
    let mut dup = cfg.profiles[0].clone();
    dup.name = "default".into();
    cfg.profiles.push(dup);
    assert!(has_error(&validate_config(&cfg), "duplicate profile name"));

    let mut cfg = AppConfig::default();
    cfg.active_profile = "missing".into();
    assert!(has_error(
        &validate_config(&cfg),
        "active_profile 'missing' does not match any profile"
    ));

    // Overlong profile names are reported for both outer and inner names
    // (multi-byte characters counted as characters, matching sanitize/CLI).
    let mut cfg = AppConfig::default();
    let long = "ş".repeat(rawaccel_core::config::MAX_NAME_LEN + 1);
    cfg.profiles[0].name = long.clone();
    cfg.profiles[0].prof.name = long;
    let errs = validate_config(&cfg);
    assert_eq!(
        errs.iter().filter(|e| e.contains("profile name is too long")).count(),
        2,
        "{errs:?}"
    );
    assert!(validate_device_profile(&{
        let mut dp = DeviceProfile::default();
        dp.name = "ğ".repeat(rawaccel_core::config::MAX_NAME_LEN + 1);
        dp
    })
    .iter()
    .any(|e| e.contains("profile name is too long")));

    // File validation must report raw invalid values, not sanitized ones.
    let mut value = serde_json::to_value(AppConfig::default()).unwrap();
    value["profiles"][0]["dev_cfg"]["minimum_time"] = json!(0.0);
    value["profiles"][0]["prof"]["degrees_snap"] = json!(60.0);
    let mut path = std::env::temp_dir();
    path.push(format!(
        "rawaccel-invalid-{}-{}.json",
        std::process::id(),
        line!()
    ));
    std::fs::write(&path, value.to_string()).unwrap();
    let errs = validate_config_file(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(has_error(&errs, "minimum time must be positive"));
    assert!(has_error(&errs, "snap angle must be between 0 and 45 degrees"));
}

#[test]
fn speed_args_and_profile_defaults_are_consistent() {
    // Ensure the default profile remains valid under the explicit validator.
    let dp = DeviceProfile::default();
    assert!(validate_profile(&dp.prof).is_empty());
    assert!(validate_profile(&Profile::default()).is_empty());
    assert!(validate_profile(&valid_lut_profile()).is_empty());
    let _ = SpeedArgs::default();
    let _ = AccelArgs::default();
}
