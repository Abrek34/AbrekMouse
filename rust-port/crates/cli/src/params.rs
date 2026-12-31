use anyhow::{bail, Result};
use rawaccel_core::config::*;

pub const ALL_KEYS: &[&str] = &[
    "mode", "gain", "cap_mode", "cap_x", "cap_y", "acceleration",
    "exponent_classic", "exponent_power", "limit", "decay_rate",
    "input_offset", "output_offset", "scale", "sync_speed", "smooth",
    "motivity", "gamma", "raw", "device_id", "rotation", "snap", "dpi",
    "polling_rate", "speed_min", "speed_max", "output_dpi", "lr_ratio",
    "ud_ratio", "yx_ratio", "distance_mode", "lp_norm",
    "input_smooth_halflife", "scale_smooth_halflife",
    "output_smooth_halflife", "domain_weights", "domain_weight_x",
    "domain_weight_y", "range_weights", "range_weight_x", "range_weight_y",
    "disable", "match_app",
];

fn parse_strict_bool(s: &str) -> Option<bool> {
    match s {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn parse_mode(s: &str) -> Option<AccelMode> {
    Some(match s {
        "classic" => AccelMode::Classic,
        "power" => AccelMode::Power,
        "natural" => AccelMode::Natural,
        "jump" => AccelMode::Jump,
        "synchronous" => AccelMode::Synchronous,
        "lookup" => AccelMode::Lookup,
        "noaccel" | "off" | "none" => AccelMode::Noaccel,
        _ => return None,
    })
}

fn parse_num(s: &str) -> Result<f64> {
    let v: f64 = s.parse().map_err(|_| anyhow::anyhow!("Invalid numeric value: {s}"))?;
    if !v.is_finite() {
        bail!("Invalid numeric value: {s} (NaN/Inf not allowed)");
    }
    Ok(v)
}

fn range_ok(key: &str, v: f64, lo: f64, hi: f64) -> Result<()> {
    if !(v >= lo && v <= hi) {
        bail!("Invalid value for '{key}': {v}  (valid range: {lo}..{hi})");
    }
    Ok(())
}

fn int_ok(key: &str, v: f64, lo: f64, hi: f64) -> Result<()> {
    if v != v.floor() {
        bail!("Invalid value for '{key}': {v}  (must be an integer)");
    }
    range_ok(key, v, lo, hi)
}

pub fn mode_name(m: AccelMode) -> &'static str {
    match m {
        AccelMode::Classic => "classic",
        AccelMode::Power => "power",
        AccelMode::Natural => "natural",
        AccelMode::Jump => "jump",
        AccelMode::Synchronous => "synchronous",
        AccelMode::Lookup => "lookup",
        AccelMode::Noaccel => "noaccel",
    }
}

pub fn cap_mode_name(c: CapMode) -> &'static str {
    match c {
        CapMode::In => "in",
        CapMode::Out => "out",
        CapMode::Io => "io",
    }
}

fn stored_value(dp: &DeviceProfile, key: &str) -> String {
    let p = &dp.prof;
    let a = &p.accel_x;
    match key {
        "mode" => mode_name(a.mode).to_string(),
        "gain" => a.gain.to_string(),
        "cap_mode" => cap_mode_name(a.cap_mode_val).to_string(),
        "cap_x" => a.cap.x.to_string(),
        "cap_y" => a.cap.y.to_string(),
        "acceleration" => a.acceleration.to_string(),
        "exponent_classic" => a.exponent_classic.to_string(),
        "exponent_power" => a.exponent_power.to_string(),
        "limit" => a.limit.to_string(),
        "decay_rate" => a.decay_rate.to_string(),
        "motivity" => a.motivity.to_string(),
        "gamma" => a.gamma.to_string(),
        "input_offset" => a.input_offset.to_string(),
        "output_offset" => a.output_offset.to_string(),
        "scale" => a.scale.to_string(),
        "sync_speed" => a.sync_speed.to_string(),
        "smooth" => a.smooth.to_string(),
        "raw" => p.raw_passthrough.to_string(),
        "device_id" => format!("'{}'", dp.device_id),
        "rotation" => p.degrees_rotation.to_string(),
        "snap" => p.degrees_snap.to_string(),
        "dpi" => dp.dev_cfg.dpi.to_string(),
        "polling_rate" => dp.dev_cfg.polling_rate.to_string(),
        "speed_min" => p.speed_min.to_string(),
        "speed_max" => p.speed_max.to_string(),
        "output_dpi" => p.output_dpi.to_string(),
        "lr_ratio" => p.lr_output_dpi_ratio.to_string(),
        "ud_ratio" => p.ud_output_dpi_ratio.to_string(),
        "yx_ratio" => p.yx_output_dpi_ratio.to_string(),
        "distance_mode" => {
            let sp = &p.speed_processor_args;
            if !sp.whole {
                "separate".into()
            } else if sp.lp_norm >= 16.0 || sp.lp_norm <= 0.0 {
                "max".into()
            } else if (sp.lp_norm - 2.0).abs() > 1e-9 {
                "lp".into()
            } else {
                "euclidean".into()
            }
        }
        "lp_norm" => p.speed_processor_args.lp_norm.to_string(),
        "input_smooth_halflife" => p.speed_processor_args.input_speed_smooth_halflife.to_string(),
        "scale_smooth_halflife" => p.speed_processor_args.scale_smooth_halflife.to_string(),
        "output_smooth_halflife" => p.speed_processor_args.output_speed_smooth_halflife.to_string(),
        "domain_weights" => p.domain_weights.x.to_string(),
        "domain_weight_x" => p.domain_weights.x.to_string(),
        "domain_weight_y" => p.domain_weights.y.to_string(),
        "range_weights" => p.range_weights.x.to_string(),
        "range_weight_x" => p.range_weights.x.to_string(),
        "range_weight_y" => p.range_weights.y.to_string(),
        "disable" => dp.dev_cfg.disable.to_string(),
        "match_app" => format!("'{}'", dp.match_app),
        _ => String::new(),
    }
}

/// Apply a C++-compatible `set-param <profile> <key> <value>` mutation.
/// Validates domain before mutating so rejected values never leak into the
/// saved config; returns a human-readable "key = stored-value" line.
pub fn apply_param(dp: &mut DeviceProfile, key: &str, val: &str) -> Result<String> {
    if key == "use_raw_input" {
        bail!("'use_raw_input' is a top-level (global) setting, not a per-profile key — set it in the config file or via the GUI's 'Raw Input' toggle; set-param cannot change it.");
    }
    if !ALL_KEYS.contains(&key) {
        bail!("Unknown key: {key}\nValid keys: {}", ALL_KEYS.join(", "));
    }
    let numeric = !matches!(
        key,
        "mode" | "gain" | "cap_mode" | "distance_mode" | "raw" | "device_id" | "disable" | "match_app"
    );
    let v = if numeric { parse_num(val)? } else { 0.0 };
    let ax = &dp.prof.accel_x;
    let ay = &dp.prof.accel_y;

    match key {
        "dpi" => int_ok(key, v, 1.0, 32000.0)?,
        "output_dpi" => {
            if v != 0.0 {
                range_ok(key, v, 1.0, 32000.0)?;
            }
        }
        "polling_rate" => int_ok(key, v, POLL_RATE_MIN as f64, POLL_RATE_MAX as f64)?,
        "snap" => range_ok(key, v, 0.0, 45.0)?,
        "lr_ratio" | "ud_ratio" | "yx_ratio" => range_ok(key, v, 0.01, 100.0)?,
        "exponent_classic" => range_ok(key, v, 1.0, 10.0)?,
        "exponent_power" => range_ok(key, v, 1e-4, EXP_POWER_MAX)?,
        "acceleration" => {
            if v > ACCEL_MAX {
                bail!("Invalid value for 'acceleration': {val}  (must be <= {ACCEL_MAX})");
            }
        }
        "sync_speed" => range_ok(key, v, 1e-4, SYNC_SPEED_MAX)?,
        "lp_norm" => {
            if v <= 0.0 {
                bail!("Invalid value for 'lp_norm': {val}  (must be > 0)");
            }
        }
        "cap_x" => {
            range_ok(key, v, 0.0, CAP_X_MAX)?;
            if v < ax.input_offset || v < ay.input_offset {
                let worst = ax.input_offset.max(ay.input_offset);
                bail!("Invalid value for 'cap_x': {val}  (must be >= input_offset {worst} — a lower cap would make the loader silently raise cap_x to the input_offset)");
            }
        }
        "cap_y" => range_ok(key, v, 0.0, CAP_Y_MAX)?,
        "output_offset" => range_ok(key, v, 0.0, OUTPUT_OFFSET_MAX)?,
        "scale" => range_ok(key, v, 0.01, SCALE_MAX)?,
        "decay_rate" => {
            range_ok(key, v, 0.0, DECAY_RATE_MAX)?;
            if v > 0.0 && v < NATURAL_DECAY_RATE_MIN {
                bail!("Invalid value for 'decay_rate': {val}  (must be 0 or >= {NATURAL_DECAY_RATE_MIN} — in natural mode a smaller value makes the gain go negative and inverts the axis; the loader would clamp it to {NATURAL_DECAY_RATE_MIN} anyway)");
            }
        }
        "limit" => range_ok(key, v, 0.0, LIMIT_MAX)?,
        "motivity" => range_ok(key, v, 0.0, MOTIVITY_MAX)?,
        "gamma" => range_ok(key, v, 0.0, GAMMA_MAX)?,
        "smooth" => range_ok(key, v, 0.0, SMOOTH_MAX)?,
        "speed_min" | "speed_max" => range_ok(key, v, 0.0, SPEED_MAX)?,
        "input_offset" => {
            range_ok(key, v, 0.0, CAP_X_MAX)?;
            if v > ax.cap.x || v > ay.cap.x {
                let worst = ax.cap.x.max(ay.cap.x);
                bail!("Invalid value for 'input_offset': {val}  (must be <= cap_x {worst} — a larger offset would make the loader silently raise cap_x to the input_offset)");
            }
        }
        "input_smooth_halflife" | "scale_smooth_halflife" | "output_smooth_halflife" => {
            range_ok(key, v, 0.0, SMOOTH_HALFLIFE_MAX)?
        }
        "domain_weights" | "domain_weight_x" | "domain_weight_y" | "range_weights"
        | "range_weight_x" | "range_weight_y" => range_ok(key, v, 0.0, 1e6)?,
        _ => {}
    }

    match key {
        "mode" => {
            let m = parse_mode(val).ok_or_else(|| anyhow::anyhow!("Invalid mode: '{val}'.  Valid: classic, power, natural, jump, synchronous, lookup, noaccel"))?;
            dp.prof.accel_x.mode = m;
            dp.prof.accel_y.mode = m;
            if m == AccelMode::Lookup && dp.prof.accel_x.length == 0 {
                eprintln!("WARNING: mode=lookup has no LUT data yet — there is no set-param lut-data key; import a profile that already carries a lookup curve (e.g. `rawaccel-cli-rust export <profile>` output) instead.");
            }
        }
        "gain" => {
            let b = parse_strict_bool(val).ok_or_else(|| anyhow::anyhow!("Invalid bool for 'gain': '{val}'.  Valid: true/false/1/0/yes/no/on/off"))?;
            dp.prof.accel_x.gain = b;
            dp.prof.accel_y.gain = b;
        }
        "acceleration" => { dp.prof.accel_x.acceleration = v; dp.prof.accel_y.acceleration = v; }
        "exponent_classic" => { dp.prof.accel_x.exponent_classic = v; dp.prof.accel_y.exponent_classic = v; }
        "exponent_power" => { dp.prof.accel_x.exponent_power = v; dp.prof.accel_y.exponent_power = v; }
        "limit" => { dp.prof.accel_x.limit = v; dp.prof.accel_y.limit = v; }
        "decay_rate" => { dp.prof.accel_x.decay_rate = v; dp.prof.accel_y.decay_rate = v; }
        "input_offset" => { dp.prof.accel_x.input_offset = v; dp.prof.accel_y.input_offset = v; }
        "output_offset" => { dp.prof.accel_x.output_offset = v; dp.prof.accel_y.output_offset = v; }
        "scale" => { dp.prof.accel_x.scale = v; dp.prof.accel_y.scale = v; }
        "sync_speed" => { dp.prof.accel_x.sync_speed = v; dp.prof.accel_y.sync_speed = v; }
        "smooth" => { dp.prof.accel_x.smooth = v; dp.prof.accel_y.smooth = v; }
        "motivity" => { dp.prof.accel_x.motivity = v; dp.prof.accel_y.motivity = v; }
        "gamma" => { dp.prof.accel_x.gamma = v; dp.prof.accel_y.gamma = v; }
        "cap_x" => { dp.prof.accel_x.cap.x = v; dp.prof.accel_y.cap.x = v; }
        "cap_y" => { dp.prof.accel_x.cap.y = v; dp.prof.accel_y.cap.y = v; }
        "cap_mode" => {
            let m = match val {
                "in" => CapMode::In,
                "out" => CapMode::Out,
                "io" | "in_out" | "both" => CapMode::Io,
                _ => bail!("Invalid cap_mode: '{val}'.  Valid: in, out, io"),
            };
            dp.prof.accel_x.cap_mode_val = m;
            dp.prof.accel_y.cap_mode_val = m;
        }
        "raw" => {
            let b = parse_strict_bool(val).ok_or_else(|| anyhow::anyhow!("Invalid bool for 'raw': '{val}'"))?;
            dp.prof.raw_passthrough = b;
        }
        "disable" => {
            let b = parse_strict_bool(val).ok_or_else(|| anyhow::anyhow!("Invalid bool for 'disable': '{val}'.  Valid: true/false/1/0/yes/no/on/off"))?;
            dp.dev_cfg.disable = b;
        }
        "match_app" => {
            let t = val.trim();
            if t.chars().count() > 128 {
                bail!("match_app too long: {} chars (max 128).", t.chars().count());
            }
            dp.match_app = t.to_string();
        }
        "device_id" => {
            let mut id = val.to_string();
            if matches!(id.as_str(), "(all)" | "all" | "*") {
                id.clear();
            }
            if id.len() > 256 {
                bail!("device_id too long: {} chars (max 256).", id.len());
            }
            dp.device_id = id;
        }
        "rotation" => dp.prof.degrees_rotation = v,
        "snap" => dp.prof.degrees_snap = v,
        "dpi" => dp.dev_cfg.dpi = v as i32,
        "polling_rate" => dp.dev_cfg.polling_rate = v as i32,
        "speed_min" => {
            dp.prof.speed_min = v;
            if dp.prof.speed_max > 0.0 && dp.prof.speed_min > dp.prof.speed_max {
                bail!("ERROR: speed_min ({v}) > speed_max ({}) — reject (set speed_max first or lower speed_min).", dp.prof.speed_max);
            }
        }
        "speed_max" => {
            dp.prof.speed_max = v;
            if dp.prof.speed_max > 0.0 && dp.prof.speed_max < dp.prof.speed_min {
                bail!("ERROR: speed_max ({v}) < speed_min ({}) — reject (set speed_min first or lower speed_max).", dp.prof.speed_min);
            }
        }
        "output_dpi" => dp.prof.output_dpi = v,
        "lr_ratio" => dp.prof.lr_output_dpi_ratio = v,
        "ud_ratio" => dp.prof.ud_output_dpi_ratio = v,
        "yx_ratio" => dp.prof.yx_output_dpi_ratio = v,
        "distance_mode" => match val {
            "separate" | "manhattan" => dp.prof.speed_processor_args.whole = false,
            "max" | "chebyshev" => {
                dp.prof.speed_processor_args.whole = true;
                dp.prof.speed_processor_args.lp_norm = 9999.0;
            }
            "lp" => {
                dp.prof.speed_processor_args.whole = true;
                if dp.prof.speed_processor_args.lp_norm >= 16.0 {
                    dp.prof.speed_processor_args.lp_norm = 2.0;
                }
            }
            "euclidean" => {
                dp.prof.speed_processor_args.whole = true;
                dp.prof.speed_processor_args.lp_norm = 2.0;
            }
            _ => bail!("Invalid distance_mode: '{val}'.  Valid: euclidean, max, lp, separate"),
        },
        "lp_norm" => dp.prof.speed_processor_args.lp_norm = v,
        "input_smooth_halflife" => dp.prof.speed_processor_args.input_speed_smooth_halflife = v,
        "scale_smooth_halflife" => dp.prof.speed_processor_args.scale_smooth_halflife = v,
        "output_smooth_halflife" => dp.prof.speed_processor_args.output_speed_smooth_halflife = v,
        "domain_weights" => { dp.prof.domain_weights.x = v; dp.prof.domain_weights.y = v; }
        "domain_weight_x" => dp.prof.domain_weights.x = v,
        "domain_weight_y" => dp.prof.domain_weights.y = v,
        "range_weights" => { dp.prof.range_weights.x = v; dp.prof.range_weights.y = v; }
        "range_weight_x" => dp.prof.range_weights.x = v,
        "range_weight_y" => dp.prof.range_weights.y = v,
        _ => unreachable!(),
    }
    dp.sanitize();
    Ok(format!("{key} = {}", stored_value(dp, key)))
}

/// Legacy 2-argument `set-param <key> <value>` form from the earlier Rust CLI.
/// Kept working by applying against the active profile with hyphenated keys.
pub fn apply_legacy_active_param(dp: &mut DeviceProfile, key: &str, val: &str) -> Result<String> {
    let mapped = key.replace('-', "_");
    let direct = match mapped.as_str() {
        "output_dpi" | "rotation" | "snap" | "speed_min" | "speed_max" | "yx_output_dpi_ratio"
        | "lr_output_dpi_ratio" | "ud_output_dpi_ratio" | "raw_passthrough" | "lp_norm"
        | "input_speed_smooth_halflife" | "scale_smooth_halflife"
        | "output_speed_smooth_halflife" | "exponent_classic" | "exponent_power" => None,
        _ => Some(mapped.as_str()),
    };
    let alias = match key {
        "output-dpi" => Some("output_dpi"),
        "rotation" | "degrees-rotation" => Some("rotation"),
        "snap" | "degrees-snap" => Some("snap"),
        "speed-min" => Some("speed_min"),
        "speed-max" => Some("speed_max"),
        "raw-passthrough" => Some("raw"),
        "lr-ratio" => Some("lr_ratio"),
        "ud-ratio" => Some("ud_ratio"),
        "yx-ratio" => Some("yx_ratio"),
        "input-smooth-halflife" => Some("input_smooth_halflife"),
        "scale-smooth-halflife" => Some("scale_smooth_halflife"),
        "output-smooth-halflife" => Some("output_smooth_halflife"),
        "disable" | "set-extra-info" | "poll-time-lock" | "minimum-time" | "maximum-time" => None,
        _ => direct,
    };
    match alias {
        Some(k) if ALL_KEYS.contains(&k) => apply_param(dp, k, val),
        _ => legacy_extra(dp, key, val),
    }
}

fn legacy_extra(dp: &mut DeviceProfile, key: &str, val: &str) -> Result<String> {
    let b = |v: &str| parse_strict_bool(v).ok_or_else(|| anyhow::anyhow!("invalid bool: {v}"));
    match key {
        "set-extra-info" => dp.dev_cfg.set_extra_info = b(val)?,
        "poll-time-lock" => dp.dev_cfg.poll_time_lock = b(val)?,
        "minimum-time" => dp.dev_cfg.minimum_time = val.parse()?,
        "maximum-time" => dp.dev_cfg.maximum_time = val.parse()?,
        "whole" => dp.prof.speed_processor_args.whole = b(val)?,
        "mode-x" => dp.prof.accel_x.mode = parse_mode(val).ok_or_else(|| anyhow::anyhow!("unknown mode: {val}"))?,
        "mode-y" => dp.prof.accel_y.mode = parse_mode(val).ok_or_else(|| anyhow::anyhow!("unknown mode: {val}"))?,
        "gain-x" => dp.prof.accel_x.gain = b(val)?,
        "gain-y" => dp.prof.accel_y.gain = b(val)?,
        "accel-x" => dp.prof.accel_x.acceleration = val.parse()?,
        "accel-y" => dp.prof.accel_y.acceleration = val.parse()?,
        "limit-x" => dp.prof.accel_x.limit = val.parse()?,
        "limit-y" => dp.prof.accel_y.limit = val.parse()?,
        "offset-x" => dp.prof.accel_x.input_offset = val.parse()?,
        "offset-y" => dp.prof.accel_y.input_offset = val.parse()?,
        "output-offset-x" => dp.prof.accel_x.output_offset = val.parse()?,
        "output-offset-y" => dp.prof.accel_y.output_offset = val.parse()?,
        "decay-x" => dp.prof.accel_x.decay_rate = val.parse()?,
        "decay-y" => dp.prof.accel_y.decay_rate = val.parse()?,
        "gamma-x" => dp.prof.accel_x.gamma = val.parse()?,
        "gamma-y" => dp.prof.accel_y.gamma = val.parse()?,
        "motivity-x" => dp.prof.accel_x.motivity = val.parse()?,
        "motivity-y" => dp.prof.accel_y.motivity = val.parse()?,
        "exponent-x" => dp.prof.accel_x.exponent_classic = val.parse()?,
        "exponent-y" => dp.prof.accel_y.exponent_classic = val.parse()?,
        "scale-x" => dp.prof.accel_x.scale = val.parse()?,
        "scale-y" => dp.prof.accel_y.scale = val.parse()?,
        "power-exp-x" => dp.prof.accel_x.exponent_power = val.parse()?,
        "power-exp-y" => dp.prof.accel_y.exponent_power = val.parse()?,
        "sync-speed-x" => dp.prof.accel_x.sync_speed = val.parse()?,
        "sync-speed-y" => dp.prof.accel_y.sync_speed = val.parse()?,
        "smooth-x" => dp.prof.accel_x.smooth = val.parse()?,
        "smooth-y" => dp.prof.accel_y.smooth = val.parse()?,
        "cap-x-x" => dp.prof.accel_x.cap.x = val.parse()?,
        "cap-x-y" => dp.prof.accel_x.cap.y = val.parse()?,
        "cap-y-x" => dp.prof.accel_y.cap.x = val.parse()?,
        "cap-y-y" => dp.prof.accel_y.cap.y = val.parse()?,
        _ => bail!("unknown key: {key}"),
    }
    dp.sanitize();
    Ok(format!("{key} = {val}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> DeviceProfile {
        DeviceProfile::default()
    }

    #[test]
    fn apply_param_validates_domain_before_accepting() {
        let mut dp = base();
        assert!(apply_param(&mut dp, "mode", "classic").is_ok());
        assert_eq!(dp.prof.accel_x.mode, AccelMode::Classic);
        assert!(apply_param(&mut dp, "mode", "linear").is_err());
        assert_eq!(dp.prof.accel_x.mode, AccelMode::Classic);

        assert!(apply_param(&mut dp, "output_dpi", "0").is_ok());
        assert_eq!(dp.prof.output_dpi, 0.0);
        assert!(apply_param(&mut dp, "output_dpi", "-100").is_err());
        assert!(apply_param(&mut dp, "output_dpi", "0.5").is_err());
        assert!(apply_param(&mut dp, "output_dpi", "40000").is_err());

        assert!(apply_param(&mut dp, "polling_rate", "1000").is_ok());
        assert!(apply_param(&mut dp, "polling_rate", "0").is_err());
        assert!(apply_param(&mut dp, "polling_rate", "1000.5").is_err());

        assert!(apply_param(&mut dp, "gain", "yes").is_ok());
        assert!(dp.prof.accel_x.gain);
        assert!(apply_param(&mut dp, "gain", "maybe").is_err());

        assert!(apply_param(&mut dp, "match_app", "  cs2  ").is_ok());
        assert_eq!(dp.match_app, "cs2");
        assert!(apply_param(&mut dp, "device_id", "(all)").is_ok());
        assert_eq!(dp.device_id, "");

        assert!(apply_param(&mut dp, "use_raw_input", "true").is_err());
        assert!(apply_param(&mut dp, "no-such-key", "1").is_err());
        assert!(apply_param(&mut dp, "acceleration", "NaN").is_err());
        assert!(apply_param(&mut dp, "acceleration", "inf").is_err());
    }

    #[test]
    fn legacy_spellings_map_to_modern_keys() {
        let mut dp = base();
        assert!(apply_legacy_active_param(&mut dp, "output-dpi", "800").is_ok());
        assert_eq!(dp.prof.output_dpi, 800.0);
        assert!(apply_legacy_active_param(&mut dp, "raw-passthrough", "true").is_ok());
        assert!(dp.prof.raw_passthrough);
        assert!(apply_legacy_active_param(&mut dp, "minimum-time", "0.5").is_ok());
        assert_eq!(dp.dev_cfg.minimum_time, 0.5);
        assert!(apply_legacy_active_param(&mut dp, "whole", "false").is_ok());
        assert!(!dp.prof.speed_processor_args.whole);
        assert!(apply_legacy_active_param(&mut dp, "bogus", "1").is_err());
    }
}
