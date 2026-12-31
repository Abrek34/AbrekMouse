use rawaccel_core::config::{
    app_config_from_json, app_config_to_json, load_config, load_config_raw, save_config,
    validate_config_json, version_lt, AppConfig, DeviceConfig, Profile, RAWACCEL_VERSION,
    MAX_PROFILES,
};
use serde_json::json;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn tmp_dir(name: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "rawaccel_rust_test_{}_{}_{}",
        std::process::id(),
        name,
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn utf8_names_truncate_on_char_boundary() {
    use rawaccel_core::config::{DeviceProfile, MAX_NAME_LEN};
    let mut p = Profile::default();
    // Three-byte UTF-8 code points; byte truncation at MAX_NAME_LEN would
    // either panic on a non-boundary or cut the name far too short.
    let long = "éğ漢".repeat(MAX_NAME_LEN);
    let expected: String = long.chars().take(MAX_NAME_LEN).collect();
    p.name = long;
    p.sanitize();
    assert_eq!(p.name.chars().count(), MAX_NAME_LEN);
    assert!(p.name.is_char_boundary(p.name.len()));
    assert_eq!(p.name, expected);

    let mut dp = DeviceProfile::default();
    dp.name = "ğ".repeat(MAX_NAME_LEN + 7);
    dp.prof.name = "ş".repeat(MAX_NAME_LEN + 11);
    dp.sanitize();
    assert_eq!(dp.name.chars().count(), MAX_NAME_LEN);
    assert_eq!(dp.prof.name.chars().count(), MAX_NAME_LEN);
    assert!(std::str::from_utf8(dp.name.as_bytes()).is_ok());
}

#[test]
fn config_size_limit_applies_to_all_load_and_validate_paths() {
    use rawaccel_core::config::{
        validate_config_file, validate_config_path, MAX_CONFIG_BYTES,
    };
    let dir = tmp_dir("size");
    let big = dir.join("big.json");
    fs::write(&big, vec![b' '; MAX_CONFIG_BYTES + 1]).unwrap();

    let errors = [
        load_config(&big).unwrap_err().to_string(),
        load_config_raw(&big).unwrap_err().to_string(),
        validate_config_file(&big).unwrap_err().to_string(),
        validate_config_path(&big, false).unwrap_err(),
    ];
    for err in errors {
        assert!(err.contains("too large"), "unexpected error: {err}");
        assert!(err.contains(&MAX_CONFIG_BYTES.to_string()), "missing limit: {err}");
    }

    let huge_text = " ".repeat(MAX_CONFIG_BYTES + 1);
    for err in [
        app_config_from_json(&huge_text).unwrap_err().to_string(),
        validate_config_json(&huge_text).unwrap_err().to_string(),
    ] {
        assert!(err.contains("too large"), "unexpected error: {err}");
    }

    // A valid config exactly at the limit is still accepted everywhere.
    let base = r#"{"active_profile":"p","profiles":[{"name":"p","prof":{"name":"p"}}]}"#;
    let mut exact = String::with_capacity(MAX_CONFIG_BYTES);
    exact.push_str(base);
    exact.extend(std::iter::repeat_n(' ', MAX_CONFIG_BYTES - base.len()));
    assert_eq!(exact.len(), MAX_CONFIG_BYTES);
    let exact_path = dir.join("exact.json");
    fs::write(&exact_path, &exact).unwrap();
    assert!(load_config(&exact_path).is_ok());
    assert!(load_config_raw(&exact_path).is_ok());
    assert!(validate_config_file(&exact_path).is_ok());
    assert!(validate_config_path(&exact_path, false).is_ok());
    assert!(app_config_from_json(&exact).is_ok());
    assert!(validate_config_json(&exact).is_ok());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn profile_output_dpi_sanitize_matches_linux_port() {
    let mut p = Profile::default();
    p.output_dpi = -500.0;
    p.sanitize();
    assert_eq!(p.output_dpi, 0.0);

    p.output_dpi = 0.0;
    p.sanitize();
    assert_eq!(p.output_dpi, 0.0);

    p.output_dpi = 0.5;
    p.sanitize();
    assert_eq!(p.output_dpi, 1.0);

    p.output_dpi = 99999.0;
    p.sanitize();
    assert_eq!(p.output_dpi, 32000.0);

    p.output_dpi = f64::NAN;
    p.sanitize();
    assert_eq!(p.output_dpi, 1000.0);
}

#[test]
fn load_native_cpp_config_is_converted_not_defaulted() {
    let dir = tmp_dir("native");
    let path = dir.join("settings.json");
    let native = json!({
        "version": "1.2.12",
        "active_profile": "gaming",
        "use_raw_input": 0,
        "profiles": [
            {
                "name": "gaming",
                "device_id": "usb:046d:c52b:ABC",
                "dpi": 1600,
                "polling_rate": 1000,
                "disable": 1,
                "match_app": "cs2",
                "profile": {
                    "name": "stale-inner",
                    "raw_passthrough": 0,
                    "domain_weights": [1.0, 2.0],
                    "range_weights": [0.5, 1.0],
                    "accel_x": {
                        "mode": "classic", "gain": 1, "acceleration": 0.007,
                        "exponent_classic": 2.5, "limit": 1.8,
                        "cap": [12.0, 1.8], "cap_mode": "out"
                    },
                    "accel_y": {"mode": "noaccel"},
                    "speed_processor": {
                        "whole": false, "lp_norm": 2.5,
                        "input_speed_smooth_halflife": 1.0,
                        "scale_smooth_halflife": 2.0,
                        "output_speed_smooth_halflife": 3.0
                    },
                    "output_dpi": 0.0,
                    "yx_output_dpi_ratio": 0.75,
                    "lr_output_dpi_ratio": 1.1,
                    "ud_output_dpi_ratio": 0.8,
                    "degrees_rotation": 15.0,
                    "degrees_snap": 5.0,
                    "speed_min": 2.0,
                    "speed_max": 80.0
                }
            },
            {
                "name": "lookup",
                "profile": {
                    "accel_x": {
                        "mode": "lookup", "gain": true,
                        "lut_data": [0.0, 0.0, 10.0, 1.5, 20.0, 2.0], "lut_length": 6
                    }
                }
            }
        ]
    });
    fs::write(&path, native.to_string()).unwrap();
    let cfg = load_config(&path).unwrap();
    assert_eq!(cfg.active_profile, "gaming");
    assert!(!cfg.use_raw_input);
    assert_eq!(cfg.profiles.len(), 2);

    let g = &cfg.profiles[0];
    assert_eq!(g.name, "gaming");
    assert_eq!(g.prof.name, "gaming", "outer name must win over stale inner name");
    assert_eq!(g.device_id, "usb:046d:c52b:ABC");
    assert_eq!(g.match_app, "cs2");
    assert_eq!(g.dev_cfg.dpi, 1600);
    assert_eq!(g.dev_cfg.polling_rate, 1000);
    assert!(g.dev_cfg.disable);
    assert!(!g.prof.raw_passthrough);
    assert_eq!(g.prof.domain_weights.x, 1.0);
    assert_eq!(g.prof.domain_weights.y, 2.0);
    assert_eq!(g.prof.range_weights.x, 0.5);
    assert_eq!(g.prof.range_weights.y, 1.0);
    assert_eq!(g.prof.accel_x.cap.x, 12.0);
    assert_eq!(g.prof.accel_x.cap.y, 1.8);
    assert_eq!(g.prof.accel_x.exponent_classic, 2.5);
    assert!(!g.prof.speed_processor_args.whole);
    assert_eq!(g.prof.speed_processor_args.lp_norm, 2.5);
    assert_eq!(g.prof.speed_processor_args.scale_smooth_halflife, 2.0);
    assert_eq!(g.prof.output_dpi, 0.0, "sentinel 0 survives load/sanitize");
    assert_eq!(g.prof.yx_output_dpi_ratio, 0.75);
    assert_eq!(g.prof.lr_output_dpi_ratio, 1.1);
    assert_eq!(g.prof.ud_output_dpi_ratio, 0.8);
    assert_eq!(g.prof.degrees_rotation, 15.0);
    assert_eq!(g.prof.degrees_snap, 5.0);
    assert_eq!(g.prof.speed_min, 2.0);
    assert_eq!(g.prof.speed_max, 80.0);

    let l = &cfg.profiles[1];
    assert_eq!(l.prof.accel_x.length, 6);
    assert_eq!(l.prof.accel_x.data, vec![0.0, 0.0, 10.0, 1.5, 20.0, 2.0]);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn rust_schema_roundtrip_and_malformed_containers_are_rejected() {
    let cfg = AppConfig::default();
    let text = app_config_to_json(&cfg).unwrap();
    let parsed = app_config_from_json(&text).unwrap();
    assert_eq!(parsed.profiles.len(), 1);
    assert_eq!(parsed.active_profile, "default");

    assert!(app_config_from_json("[]").is_err());
    assert!(app_config_from_json("42").is_err());
    assert!(app_config_from_json(r#"{"profiles": "nope"}"#).is_err());
    assert!(app_config_from_json(r#"{"profiles": [1, 2]}"#).is_err());
    assert!(app_config_from_json(r#"{"profiles": [{"name":"a","prof":{"accel_x":{"mode":"bogus"}}}]}"#).is_err());

    // IPC path caps retained profiles at MAX_PROFILES.
    let many: Vec<serde_json::Value> = (0..(MAX_PROFILES + 5))
        .map(|i| json!({"name": format!("p{i}"), "prof": {"name": format!("p{i}")}}))
        .collect();
    let capped = app_config_from_json(&json!({"profiles": many}).to_string()).unwrap();
    assert_eq!(capped.profiles.len(), MAX_PROFILES);
}

#[test]
fn file_load_does_not_truncate_above_ipc_cap() {
    let dir = tmp_dir("many");
    let path = dir.join("settings.json");
    let profiles: Vec<serde_json::Value> = (0..(MAX_PROFILES + 30))
        .map(|i| json!({"name": format!("p{i}"), "prof": {"name": format!("p{i}")}}))
        .collect();
    fs::write(
        &path,
        json!({"version": RAWACCEL_VERSION, "active_profile": "p0", "profiles": profiles}).to_string(),
    )
    .unwrap();
    let cfg = load_config(&path).unwrap();
    assert_eq!(cfg.profiles.len(), MAX_PROFILES + 30);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn version_comparison_and_migration_gate_match_cpp() {
    assert!(!version_lt("0.4", "0.4.0"));
    assert!(!version_lt("0.4.0.1", "0.4.0"));
    assert!(version_lt("0.3.9", "0.4.0"));
    assert!(version_lt("0.6.4", "0.6.4.1"));
    assert!(version_lt("abc", "0.4.0"));
    assert!(version_lt("0.6.-1", "0.4.0"));
    assert!(version_lt("99999999999", "0.4.0"));
    assert!(version_lt("2147483648.0", "0.4.0"));
    assert!(!version_lt("2147483647.0", "0.4.0"));
    assert!(!version_lt("1.2.12-rust", "0.4.0"));
    assert!(!version_lt("99.0.0", RAWACCEL_VERSION));
    assert!(version_lt("0.4.0", RAWACCEL_VERSION));

    let dir = tmp_dir("migrate");
    let cases: Vec<(Option<&str>, f64, Option<&str>)> = vec![
        (None, 20000.0, Some(RAWACCEL_VERSION)),
        (Some("0.3.0"), 20000.0, Some(RAWACCEL_VERSION)),
        (Some("0.4.0"), 200.0, Some("0.4.0")),
        (Some("0.4"), 200.0, Some("0.4")),
        (Some("0.4.0.1"), 200.0, Some("0.4.0.1")),
        (Some("abc"), 20000.0, Some(RAWACCEL_VERSION)),
        (Some("0.6.-1"), 20000.0, Some(RAWACCEL_VERSION)),
        (Some("99999999999"), 20000.0, Some(RAWACCEL_VERSION)),
        (Some("2147483647.0"), 200.0, Some("2147483647.0")),
        (Some("2147483648.0"), 20000.0, Some(RAWACCEL_VERSION)),
        (Some("99.0.0"), 200.0, Some("99.0.0")),
    ];
    for (i, (version, expected_y, expected_ver)) in cases.into_iter().enumerate() {
        let path = dir.join(format!("m{i}.json"));
        let mut root = json!({
            "active_profile": "t",
            "use_raw_input": true,
            "profiles": [{
                "name": "t", "device_id": "",
                "prof": {
                    "name": "t",
                    "accel_x": {"mode": "lookup", "gain": true, "length": 4, "data": [0.0, 0.0, 100.0, 200.0]},
                    "accel_y": {"mode": "lookup", "gain": true, "length": 4, "data": [0.0, 0.0, 100.0, 200.0]}
                }
            }]
        });
        if let Some(v) = version {
            root["version"] = json!(v);
        }
        fs::write(&path, root.to_string()).unwrap();
        let cfg = load_config(&path).unwrap();
        assert!(
            (cfg.profiles[0].prof.accel_x.data[3] - expected_y as f32).abs() < 1e-3,
            "case {i} version {version:?}: got {} expected {expected_y}",
            cfg.profiles[0].prof.accel_x.data[3]
        );
        assert_eq!(cfg.version.as_str(), expected_ver.unwrap(), "case {i} stamped version");
    }

    // A future version is preserved by serialization and save.
    let path = dir.join("future.json");
    let mut cfg = load_config(&dir.join("m10.json")).unwrap();
    assert_eq!(cfg.version, "99.0.0");
    save_config(&cfg, &path).unwrap();
    let reloaded = load_config(&path).unwrap();
    assert_eq!(reloaded.version, "99.0.0");
    assert!((reloaded.profiles[0].prof.accel_x.data[3] - 200.0).abs() < 1e-3);

    // Old version saved through app_config_to_json is stamped current.
    cfg.version = "0.4.0".into();
    let text = app_config_to_json(&cfg).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["version"], RAWACCEL_VERSION);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn validate_config_json_reports_raw_errors_for_native_config() {
    let text = json!({
        "version": "1.2.12",
        "profiles": [{
            "name": "native",
            "dpi": 800,
            "profile": {
                "accel_x": {"mode": "classic", "acceleration": 0.0},
                "output_dpi": 50000.0
            }
        }]
    })
    .to_string();
    let errs = validate_config_json(&text).unwrap();
    assert!(errs.iter().any(|e| e.contains("acceleration must be positive")), "{errs:?}");
    assert!(errs.iter().any(|e| e.contains("output DPI must be at most 32000")), "{errs:?}");
}

#[test]
fn save_config_is_atomic_symlink_safe_and_preserves_metadata() {
    let dir = tmp_dir("save");
    let real = dir.join("real.json");
    let link = dir.join("settings.json");
    let mut cfg = AppConfig::default();
    cfg.version = RAWACCEL_VERSION.to_string();
    // Write initial file manually with a distinct mode.
    fs::write(&real, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let mut cfg2 = cfg.clone();
    cfg2.profiles[0].name = "updated".into();
    cfg2.profiles[0].prof.name = "updated".into();
    cfg2.profiles[0].dev_cfg.dpi = 3200;
    cfg2.active_profile = "updated".into();
    save_config(&cfg2, &link).unwrap();

    // Symlink must survive and point at the real file.
    let meta = fs::symlink_metadata(&link).unwrap();
    assert!(meta.file_type().is_symlink(), "symlink was replaced");
    let loaded = load_config(&link).unwrap();
    assert_eq!(loaded.active_profile, "updated");
    assert_eq!(loaded.profiles[0].dev_cfg.dpi, 3200);
    let rmeta = fs::metadata(&real).unwrap();
    assert_eq!(rmeta.mode() & 0o777, 0o640, "mode must be preserved");
    assert_eq!(rmeta.uid(), fs::metadata(&dir).unwrap().uid());

    // Backup of the previous generation exists and holds the old profile.
    let bak = dir.join("real.json.bak");
    assert!(bak.exists(), "backup must be created");
    let bak_cfg = load_config(&bak).unwrap();
    assert_eq!(bak_cfg.profiles[0].name, "default");

    // No temporary files left behind.
    for entry in fs::read_dir(&dir).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().to_string();
        assert!(!name.contains(".tmp"), "leftover temp file: {name}");
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn concurrent_saves_never_corrupt_config() {
    let dir = tmp_dir("concurrent");
    let path = dir.join("settings.json");
    let mut cfg = AppConfig::default();
    cfg.version = RAWACCEL_VERSION.to_string();
    save_config(&cfg, &path).unwrap();
    let mut handles = Vec::new();
    for t in 0..8 {
        let p = path.clone();
        handles.push(std::thread::spawn(move || {
            for i in 0..20 {
                let mut c = AppConfig::default();
                c.version = RAWACCEL_VERSION.to_string();
                let name = format!("t{t}-{i}");
                c.profiles[0].name = name.clone();
                c.profiles[0].prof.name = name.clone();
                c.active_profile = name;
                save_config(&c, &p).unwrap();
                // Every observed file must be complete, valid JSON.
                let raw = fs::read_to_string(&p).unwrap();
                let _: AppConfig = serde_json::from_str(&raw).unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let loaded = load_config(&path).unwrap();
    assert_eq!(loaded.profiles.len(), 1);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn native_cap_partial_array_keeps_default_second_component() {
    let dir = tmp_dir("cap");
    let path = dir.join("settings.json");
    let raw = json!({
        "version": "1.2.12",
        "profiles": [{
            "name": "p",
            "profile": {"accel_x": {"mode": "jump", "cap": [10.0]}}
        }]
    });
    fs::write(&path, raw.to_string()).unwrap();
    let cfg = load_config(&path).unwrap();
    assert_eq!(cfg.profiles[0].prof.accel_x.cap.x, 10.0);
    assert_eq!(cfg.profiles[0].prof.accel_x.cap.y, 1.5);
    // Raw load (no sanitize) is also usable for validation.
    let raw_cfg = load_config_raw(&path).unwrap();
    assert_eq!(raw_cfg.profiles[0].prof.accel_x.cap.x, 10.0);
    let _ = DeviceConfig::default();
    fs::remove_dir_all(&dir).unwrap();
}
