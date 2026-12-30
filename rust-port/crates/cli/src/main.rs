use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use rawaccel_core::config::{
    find_config_path, from_windows_json, load_config, load_config_raw, save_config,
    to_windows_json, validate_config, AppConfig, DeviceConfig,
};
use rawaccel_core::presets;

#[derive(Parser)]
#[command(name = "rawaccel-cli", version, about = "RawAccel Linux (Rust port) CLI")]
struct Cli {
    /// Config path (defaults to user/system config)
    #[arg(long)]
    config: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show active profile
    Get,
    /// List profiles
    List,
    /// Set active profile by name
    SetProfile { name: String },
    /// Create a profile from a preset
    CreatePreset { preset: String, name: String },
    /// Show available presets
    Presets,
    /// Set a simple numeric param on active profile (e.g. output-dpi, rotation)
    SetParam { key: String, value: String },
    /// Show config path
    Path,
    /// Print full config JSON
    Show,
    /// Validate config file and report errors explicitly
    Validate,
    /// Export config in original Windows RawAccel settings.json format
    ExportWindows {
        /// Optional output file (prints to stdout when omitted)
        output: Option<String>,
    },
    /// Import original Windows RawAccel settings.json into the Rust config
    ImportWindows { input: String },
    /// Ping running daemon
    DaemonPing,
    /// Ask daemon to reload config
    DaemonReload,
    /// Show daemon active profile name
    DaemonActive,
    /// List Logitech hidraw nodes seen by daemon
    DaemonHidraw,
    /// Query basic HID++ status (DPI/report rate) via daemon
    DaemonHidppStatus,
    /// Set DPI via daemon HID++ (args: <hidraw_path> <dpi>)
    DaemonSetDpi { hidraw: String, dpi: u16 },
    /// Set report rate (ms) via daemon HID++ (args: <hidraw_path> <ms>)
    DaemonSetRate { hidraw: String, ms: u8 },
    /// Set report rate (Hz) via daemon HID++ (args: <hidraw_path> <hz>)
    DaemonSetRateHz { hidraw: String, hz: u32 },
    /// Query battery via daemon HID++
    DaemonBattery { hidraw: String },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let path = cli.config.map(std::path::PathBuf::from).unwrap_or_else(find_config_path);

    match cli.command {
        Command::Path => {
            println!("{}", path.display());
        }
        Command::Show => {
            let cfg = load_config(&path).with_context(|| format!("failed to load {}", path.display()))?;
            println!("{}", serde_json::to_string_pretty(&cfg)?);
        }
        Command::Validate => {
            let cfg = if path.exists() {
                load_config_raw(&path).with_context(|| format!("failed to load {}", path.display()))?
            } else {
                AppConfig::default()
            };
            let errors = validate_config(&cfg);
            if errors.is_empty() {
                println!("ok");
            } else {
                for e in &errors {
                    eprintln!("{e}");
                }
                bail!("config validation failed ({} error(s))", errors.len());
            }
        }
        Command::ExportWindows { output } => {
            let cfg = load_config(&path).with_context(|| format!("failed to load {}", path.display()))?;
            let json = to_windows_json(&cfg)?;
            if let Some(out) = output {
                std::fs::write(&out, &json).with_context(|| format!("failed to write {out}"))?;
                println!("exported Windows settings: {out}");
            } else {
                println!("{json}");
            }
        }
        Command::ImportWindows { input } => {
            let text = std::fs::read_to_string(&input).with_context(|| format!("failed to read {input}"))?;
            let cfg = from_windows_json(&text)?;
            save_config(&cfg, &path)?;
            println!("imported Windows settings ({} profile(s))", cfg.profiles.len());
        }
        Command::Get => {
            let cfg = load_config(&path).with_context(|| format!("failed to load {}", path.display()))?;
            if let Some(p) = cfg.active_profile() {
                println!("active_profile: {}", cfg.active_profile);
                println!("{}", serde_json::to_string_pretty(&p.prof)?);
            } else {
                bail!("no active profile");
            }
        }
        Command::List => {
            let cfg = load_config(&path).with_context(|| format!("failed to load {}", path.display()))?;
            for p in &cfg.profiles {
                let marker = if p.name == cfg.active_profile { "*" } else { " " };
                println!("{} {}", marker, p.name);
            }
        }
        Command::SetProfile { name } => {
            let mut cfg = load_or_default(&path)?;
            if !cfg.profiles.iter().any(|p| p.name == name) {
                bail!("profile not found: {name}");
            }
            cfg.active_profile = name;
            save_config(&cfg, &path)?;
            println!("active profile set");
        }
        Command::CreatePreset { preset, name } => {
            let mut cfg = load_or_default(&path)?;
            let mut dp = presets::make_preset(&preset).ok_or_else(|| anyhow::anyhow!("unknown preset: {preset}"))?;
            dp.name = name.clone();
            dp.prof.name = name.clone();
            if cfg.profiles.iter().any(|p| p.name == name) {
                bail!("profile already exists: {name}");
            }
            cfg.profiles.push(dp);
            cfg.active_profile = name;
            save_config(&cfg, &path)?;
            println!("profile created");
        }
        Command::Presets => {
            for n in presets::preset_names() { println!("{n}"); }
        }
        Command::SetParam { key, value } => {
            let mut cfg = load_or_default(&path)?;
            let active = cfg.active_profile.clone();
            let prof = cfg.profiles.iter_mut().find(|p| p.name == active).ok_or_else(|| anyhow::anyhow!("active profile not found"))?;
            set_param(&mut prof.prof, &mut prof.dev_cfg, &key, &value)?;
            prof.sanitize();
            save_config(&cfg, &path)?;
            println!("ok");
        }
        Command::DaemonPing => { println!("{}", daemon_cmd("ping")?); }
        Command::DaemonReload => { println!("{}", daemon_cmd("reload")?); }
        Command::DaemonActive => { println!("{}", daemon_cmd("active")?); }
        Command::DaemonHidraw => { println!("{}", daemon_cmd("hidraw")?); }
        Command::DaemonHidppStatus => { println!("{}", daemon_cmd("hidpp-status")?); }
        Command::DaemonSetDpi { hidraw, dpi } => { println!("{}", daemon_cmd(&format!("set-dpi {hidraw} {dpi}"))?); }
        Command::DaemonSetRate { hidraw, ms } => { println!("{}", daemon_cmd(&format!("set-rate {hidraw} {ms}"))?); }
        Command::DaemonSetRateHz { hidraw, hz } => { println!("{}", daemon_cmd(&format!("set-rate-hz {hidraw} {hz}"))?); }
        Command::DaemonBattery { hidraw } => { println!("{}", daemon_cmd(&format!("battery {hidraw}"))?); }
    }
    Ok(())
}

fn daemon_cmd(cmd: &str) -> Result<String> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    let candidates = [
        std::env::var("XDG_RUNTIME_DIR").ok().map(|rt| std::path::PathBuf::from(rt).join("rawaccel-rust.sock")),
        Some(std::path::PathBuf::from("/tmp/rawaccel-rust.sock")),
    ];
    let mut last_err = None;
    for p in candidates.into_iter().flatten() {
        match UnixStream::connect(&p) {
            Ok(mut stream) => {
                stream.write_all(format!("{cmd}\n").as_bytes())?;
                let mut reader = BufReader::new(stream);
                let mut out = String::new();
                use std::io::Read;
                reader.read_to_string(&mut out)?;
                return Ok(out.trim_end().to_string());
            }
            Err(e) => last_err = Some(format!("{}: {e}", p.display())),
        }
    }
    anyhow::bail!("failed to connect daemon socket ({})", last_err.unwrap_or_else(|| "no candidate".into()))
}

fn load_or_default(path: &std::path::Path) -> Result<AppConfig> {
    if path.exists() {
        Ok(load_config(path).with_context(|| format!("failed to load {}", path.display()))?)
    } else {
        Ok(AppConfig::default())
    }
}

fn set_param(
    prof: &mut rawaccel_core::config::Profile,
    dev: &mut DeviceConfig,
    key: &str,
    value: &str,
) -> Result<()> {
    match key {
        "dpi" => dev.dpi = value.parse()?,
        "polling-rate" => dev.polling_rate = value.parse()?,
        "disable" => dev.disable = parse_bool(value)?,
        "set-extra-info" => dev.set_extra_info = parse_bool(value)?,
        "poll-time-lock" => dev.poll_time_lock = parse_bool(value)?,
        "minimum-time" => dev.minimum_time = value.parse()?,
        "maximum-time" => dev.maximum_time = value.parse()?,
        "output-dpi" => prof.output_dpi = value.parse()?,
        "rotation" | "degrees-rotation" => prof.degrees_rotation = value.parse()?,
        "snap" | "degrees-snap" => prof.degrees_snap = value.parse()?,
        "speed-min" => prof.speed_min = value.parse()?,
        "speed-max" => prof.speed_max = value.parse()?,
        "yx-ratio" => prof.yx_output_dpi_ratio = value.parse()?,
        "lr-ratio" => prof.lr_output_dpi_ratio = value.parse()?,
        "ud-ratio" => prof.ud_output_dpi_ratio = value.parse()?,
        "raw-passthrough" => prof.raw_passthrough = parse_bool(value)?,
        "whole" => prof.speed_processor_args.whole = parse_bool(value)?,
        "lp-norm" => prof.speed_processor_args.lp_norm = value.parse()?,
        "input-smooth-halflife" => prof.speed_processor_args.input_speed_smooth_halflife = value.parse()?,
        "scale-smooth-halflife" => prof.speed_processor_args.scale_smooth_halflife = value.parse()?,
        "output-smooth-halflife" => prof.speed_processor_args.output_speed_smooth_halflife = value.parse()?,
        "mode-x" => prof.accel_x.mode = parse_mode(value)?,
        "mode-y" => prof.accel_y.mode = parse_mode(value)?,
        "gain-x" => prof.accel_x.gain = parse_bool(value)?,
        "gain-y" => prof.accel_y.gain = parse_bool(value)?,
        "accel-x" => prof.accel_x.acceleration = value.parse()?,
        "accel-y" => prof.accel_y.acceleration = value.parse()?,
        "limit-x" => prof.accel_x.limit = value.parse()?,
        "limit-y" => prof.accel_y.limit = value.parse()?,
        "offset-x" => prof.accel_x.input_offset = value.parse()?,
        "offset-y" => prof.accel_y.input_offset = value.parse()?,
        "output-offset-x" => prof.accel_x.output_offset = value.parse()?,
        "output-offset-y" => prof.accel_y.output_offset = value.parse()?,
        "decay-x" => prof.accel_x.decay_rate = value.parse()?,
        "decay-y" => prof.accel_y.decay_rate = value.parse()?,
        "gamma-x" => prof.accel_x.gamma = value.parse()?,
        "gamma-y" => prof.accel_y.gamma = value.parse()?,
        "motivity-x" => prof.accel_x.motivity = value.parse()?,
        "motivity-y" => prof.accel_y.motivity = value.parse()?,
        "exponent-x" => prof.accel_x.exponent_classic = value.parse()?,
        "exponent-y" => prof.accel_y.exponent_classic = value.parse()?,
        "scale-x" => prof.accel_x.scale = value.parse()?,
        "scale-y" => prof.accel_y.scale = value.parse()?,
        "power-exp-x" => prof.accel_x.exponent_power = value.parse()?,
        "power-exp-y" => prof.accel_y.exponent_power = value.parse()?,
        "sync-speed-x" => prof.accel_x.sync_speed = value.parse()?,
        "sync-speed-y" => prof.accel_y.sync_speed = value.parse()?,
        "smooth-x" => prof.accel_x.smooth = value.parse()?,
        "smooth-y" => prof.accel_y.smooth = value.parse()?,
        "cap-x-x" => prof.accel_x.cap.x = value.parse()?,
        "cap-x-y" => prof.accel_x.cap.y = value.parse()?,
        "cap-y-x" => prof.accel_y.cap.x = value.parse()?,
        "cap-y-y" => prof.accel_y.cap.y = value.parse()?,
        _ => bail!("unknown key: {key}"),
    }
    Ok(())
}

fn parse_bool(v: &str) -> Result<bool> {
    match v.to_ascii_lowercase().as_str() {
        "1"|"true"|"yes"|"on" => Ok(true),
        "0"|"false"|"no"|"off" => Ok(false),
        _ => bail!("invalid bool: {v}"),
    }
}

fn parse_mode(v: &str) -> Result<rawaccel_core::config::AccelMode> {
    use rawaccel_core::config::AccelMode::*;
    Ok(match v.to_ascii_lowercase().as_str() {
        "classic" => Classic,
        "jump" => Jump,
        "natural" => Natural,
        "synchronous" | "sync" => Synchronous,
        "power" => Power,
        "lookup" | "lut" => Lookup,
        "noaccel" | "none" | "off" => Noaccel,
        _ => bail!("unknown mode: {v}"),
    })
}
