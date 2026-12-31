use rawaccel_core::config::*;
use rawaccel_core::logitech;
use rawaccel_core::presets;
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

mod ipc;
mod params;

const VERSION: &str = RAWACCEL_VERSION;

static STOP_FLAG: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sigint(_: libc::c_int) {
    STOP_FLAG.store(true, Ordering::SeqCst);
}

fn main() {
    std::process::exit(run());
}

fn print_help() {
    println!(
        r#"rawaccel-cli-rust v{VERSION} — Raw Accel Linux

Usage: rawaccel-cli-rust [OPTIONS] <COMMAND> [ARGS...]

Commands:
  list                          List all profiles
  show [profile]                Show profile details (no arg: full config JSON)
  set <profile>                 Set active profile
  create <profile>              Create new profile with defaults
  create-preset <preset> <name> Create profile from preset (gaming, office, precision, disable, cs2, valorant, apex, fps)
  delete <profile>              Delete a profile
  rename <old> <new>            Rename a profile
  duplicate <src> <dst>         Duplicate a profile (clears device_id)
  set-param <profile> <key> <value>
                                 Set a parameter in a profile
  export [profile]              Export profile as JSON to stdout
  import <file.json>            Import profile from JSON file
  diff <a> <b>                  Diff two profiles (name or JSON file); exit 0 = same, 1 = differ, 2 = error
  monitor [interval-ms]         Live per-device telemetry (default 500 ms, 1-60000)
  status                        Show daemon status, profiles, and device assignments
  receivers                     List detected Logitech receivers
  hidpp                         List detected Logitech HID++ devices and query info
  hidpp-set-dpi <hidraw> <dpi> [device-index]
  hidpp-set-rate <hidraw> <hz> [device-index]   (aliases: hidpp-set-polling-rate, hidpp-set-report-rate)
  hidpp-set-lod <hidraw> <low|medium|high> [device-index]
  set-config <file|->           Push a full config JSON to the daemon
  set-active-app <app>          Notify daemon of the focused application (match_app gate)
  set-active-profile <name>     Change the daemon's active profile via IPC
  validate                      Validate config file for errors
  reload                        Reload daemon config (IPC, else SIGHUP)
  stop                          Stop daemon (SIGTERM)
  latency                       Show/reset per-device latency stats (IPC, else SIGUSR1)
  presets                       List available presets
  path                          Show resolved config path
  get                           Show active profile JSON
  export-windows [output]       Export original Windows RawAccel settings.json
  import-windows <input>        Import original Windows RawAccel settings.json

Options:
  -c, --config PATH             Config file path
  -h, --help                    Show this help
  -V, --version                 Show version
  --json                        Emit machine-readable JSON
  -n, --no-daemon, --dry-run    Save config changes locally only, do NOT push to daemon
"#
    );
}

struct Options {
    config_path: Option<PathBuf>,
    config_explicit: bool,
    json: bool,
    no_daemon: bool,
    args: Vec<String>,
}

fn parse_args() -> Result<Options, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut o = Options {
        config_path: None,
        config_explicit: false,
        json: false,
        no_daemon: false,
        args: Vec::new(),
    };
    let mut i = 0;
    while i < argv.len() {
        let a = &argv[i];
        if a == "-c" || a == "--config" {
            if i + 1 >= argv.len() {
                return Err(format!("Option '{a}' requires a path argument."));
            }
            let v = &argv[i + 1];
            if v.starts_with('-') && v.len() > 1 {
                return Err(format!(
                    "Option '{a}' requires a path argument — '{v}' is an option, not a path."
                ));
            }
            o.config_path = Some(PathBuf::from(v));
            o.config_explicit = true;
            i += 2;
            continue;
        }
        if let Some(v) = a.strip_prefix("--config=") {
            o.config_path = Some(PathBuf::from(v));
            o.config_explicit = true;
            i += 1;
            continue;
        }
        match a.as_str() {
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("rawaccel-cli-rust {VERSION}");
                std::process::exit(0);
            }
            "--json" => o.json = true,
            "-n" | "--no-daemon" | "--dry-run" => o.no_daemon = true,
            "--" => {
                o.args.extend(argv[i + 1..].iter().cloned());
                break;
            }
            _ => o.args.push(a.clone()),
        }
        i += 1;
    }
    if o.config_explicit
        && o.config_path
            .as_ref()
            .map(|p| p.as_os_str().is_empty())
            .unwrap_or(true)
    {
        return Err("Option '-c/--config' requires a non-empty path (empty string would silently edit the default config).".into());
    }
    Ok(o)
}

fn arity_spec(cmd: &str) -> Option<(usize, usize)> {
    Some(match cmd {
        "show" => (0, 1),
        "set" | "set-profile" => (1, 1),
        "create" | "delete" => (1, 1),
        "rename" | "duplicate" | "diff" => (2, 2),
        "create-preset" => (2, 2),
        "set-param" => (2, 3),
        "import" | "import-windows" => (1, 1),
        "export" | "export-windows" => (0, 1),
        "monitor" => (0, 1),
        "hidpp-set-dpi" => (2, 3),
        "hidpp-set-rate" | "hidpp-set-polling-rate" | "hidpp-set-report-rate" => (2, 3),
        "hidpp-set-lod" => (2, 3),
        "set-config" | "set-active-app" | "set-active-profile" => (1, 1),
        "daemon-set-dpi" => (2, 2),
        "daemon-set-rate" | "daemon-set-rate-hz" | "daemon-battery" => (2, 2),
        "list" | "validate" | "status" | "receivers" | "hidpp" | "reload" | "stop"
        | "latency" | "presets" | "path" | "get" | "daemon-ping" | "daemon-reload"
        | "daemon-active" | "daemon-hidraw" | "daemon-hidpp-status" | "daemon-devices" => (0, 0),
        _ => return None,
    })
}

fn usage_for(cmd: &str) -> &'static str {
    match cmd {
        "show" | "set" | "set-profile" | "create" | "delete" => " <profile>",
        "rename" => " <old> <new>",
        "duplicate" => " <src> <dst>",
        "create-preset" => " <preset> <name>",
        "set-param" => " <profile> <key> <value>",
        "import" | "import-windows" => " <file.json>",
        "export" | "export-windows" => " [profile]",
        "diff" => " <profile-or-file> <profile-or-file>",
        "monitor" => " [interval-ms]",
        "hidpp-set-dpi" => " <hidraw> <dpi> [device-index]",
        "hidpp-set-rate" | "hidpp-set-polling-rate" | "hidpp-set-report-rate" => {
            " <hidraw> <hz> [device-index]"
        }
        "hidpp-set-lod" => " <hidraw> <low|medium|high> [device-index]",
        "set-config" => " <file|->",
        "set-active-app" => " <app>",
        "set-active-profile" => " <name>",
        _ => "",
    }
}

fn run() -> i32 {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    if opts.args.is_empty() {
        print_help();
        return 0;
    }
    let cmd = opts.args[0].clone();
    let Some((min_a, max_a)) = arity_spec(&cmd) else {
        eprintln!("Unknown command: {cmd}");
        print_help();
        return 1;
    };
    let nargs = opts.args.len() - 1;
    if nargs < min_a {
        eprintln!("Command '{cmd}' is missing {} argument(s).", min_a - nargs);
        eprintln!("Usage: rawaccel-cli-rust {cmd}{}", usage_for(&cmd));
        return 1;
    }
    if nargs > max_a {
        eprintln!(
            "Command '{cmd}' takes at most {max_a} argument(s), but got {nargs}."
        );
        eprintln!("Usage: rawaccel-cli-rust {cmd}{}", usage_for(&cmd));
        return 1;
    }

    let path = opts
        .config_path
        .clone()
        .unwrap_or_else(find_config_path);
    let path = match validate_config_path(&path, opts.config_explicit) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };

    // Commands that do not need the config file loaded.
    match cmd.as_str() {
        "reload" | "daemon-reload" => return cmd_reload(),
        "stop" => return cmd_stop(),
        "status" => return cmd_status(&path, opts.json),
        "monitor" => return cmd_monitor(&opts.args),
        "receivers" => return cmd_receivers(opts.json),
        "hidpp" => return cmd_hidpp(opts.json),
        "hidpp-set-dpi" => return cmd_hidpp_set_dpi(&opts.args, opts.json),
        "hidpp-set-rate" | "hidpp-set-polling-rate" | "hidpp-set-report-rate" => {
            return cmd_hidpp_set_rate(&opts.args, opts.json)
        }
        "hidpp-set-lod" => return cmd_hidpp_set_lod(&opts.args, opts.json),
        "set-config" => return cmd_set_config(&opts.args[1], opts.json),
        "set-active-app" => return cmd_set_active_app(&opts.args[1], opts.json),
        "set-active-profile" => return cmd_set_active_profile(&opts.args[1], opts.json),
        "validate" => return cmd_validate(&path, opts.json),
        "latency" => return cmd_latency(opts.json),
        "presets" => {
            for n in presets::preset_names() {
                println!("{n}");
            }
            return 0;
        }
        "daemon-ping" => return legacy_simple_ipc("ping", opts.json),
        "daemon-active" => return legacy_simple_ipc("active", opts.json),
        "daemon-hidraw" => return legacy_simple_ipc("hidraw", opts.json),
        "daemon-hidpp-status" => return legacy_simple_ipc("hidpp-status", opts.json),
        "daemon-devices" => return legacy_simple_ipc("devices", opts.json),
        "daemon-set-dpi" => {
            return legacy_ipc(&format!(
                "set-dpi {} {}",
                opts.args[1], opts.args[2]
            ))
        }
        "daemon-set-rate" => {
            return legacy_ipc(&format!("set-rate {} {}", opts.args[1], opts.args[2]))
        }
        "daemon-set-rate-hz" => {
            return legacy_ipc(&format!("set-rate-hz {} {}", opts.args[1], opts.args[2]))
        }
        "daemon-battery" => return legacy_ipc(&format!("battery {}", opts.args[1])),
        _ => {}
    }

    if cmd == "path" {
        println!("{}", path.display());
        return 0;
    }

    if cmd == "import-windows" {
        let text = match std::fs::read_to_string(&opts.args[1]) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("failed to read {}: {e}", opts.args[1]);
                return 1;
            }
        };
        match from_windows_json(&text) {
            Ok(cfg) => {
                if let Err(e) = save_config(&cfg, &path) {
                    eprintln!("failed to save config: {e}");
                    return 1;
                }
                println!(
                    "imported Windows settings ({} profile(s))",
                    cfg.profiles.len()
                );
                return apply_to_daemon(&cfg, opts.no_daemon);
            }
            Err(e) => {
                eprintln!("invalid Windows settings: {e}");
                return 1;
            }
        }
    }

    let mut cfg = match load_cli_config(&path) {
        Ok(c) => c,
        Err(()) => return 1,
    };

    match cmd.as_str() {
        "list" => cmd_list(&cfg, opts.json),
        "show" => cmd_show(&cfg, opts.args.get(1).map(|s| s.as_str()), opts.json),
        "get" => {
            if let Some(p) = cfg.active_profile() {
                match serde_json::to_string_pretty(&p.prof) {
                    Ok(j) => {
                        println!("active_profile: {}", cfg.active_profile);
                        println!("{j}");
                        0
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        1
                    }
                }
            } else {
                eprintln!("no active profile");
                1
            }
        }
        "set" | "set-profile" => cmd_set(&mut cfg, &path, &opts.args[1], opts.no_daemon),
        "create" => cmd_create(&mut cfg, &path, &opts.args[1], opts.no_daemon),
        "delete" => cmd_delete(&mut cfg, &path, &opts.args[1], opts.no_daemon),
        "rename" => cmd_rename(&mut cfg, &path, &opts.args[1], &opts.args[2], opts.no_daemon),
        "duplicate" => {
            cmd_duplicate(&mut cfg, &path, &opts.args[1], &opts.args[2], opts.no_daemon)
        }
        "create-preset" => {
            cmd_create_preset(&mut cfg, &path, &opts.args[1], &opts.args[2], opts.no_daemon)
        }
        "set-param" => cmd_set_param(&mut cfg, &path, &opts.args, opts.no_daemon),
        "export" => cmd_export(&cfg, opts.args.get(1).map(|s| s.as_str())),
        "import" => cmd_import(&mut cfg, &path, &opts.args[1], opts.no_daemon),
        "diff" => cmd_diff(&cfg, &opts.args[1], &opts.args[2]),
        "export-windows" => {
            let json = match to_windows_json(&cfg) {
                Ok(j) => j,
                Err(e) => {
                    eprintln!("{e}");
                    return 1;
                }
            };
            if let Some(out) = opts.args.get(1) {
                if let Err(e) = std::fs::write(out, &json) {
                    eprintln!("failed to write {out}: {e}");
                    return 1;
                }
                println!("exported Windows settings: {out}");
            } else {
                println!("{json}");
            }
            0
        }
        _ => 1,
    }
}

// ── Config loading/helpers ────────────────────────────────────────────────

fn load_cli_config(path: &Path) -> Result<AppConfig, ()> {
    if !path.exists() {
        let cfg = AppConfig::default();
        if let Err(e) = save_config(&cfg, path) {
            eprintln!("ERROR: could not save default config: {e}");
            return Err(());
        }
        return Ok(cfg);
    }
    match load_config(path) {
        Ok(cfg) => Ok(cfg),
        Err(e) => {
            eprintln!("Config is unreadable or invalid: {}", path.display());
            eprintln!("  ({e})");
            eprintln!("  Refusing to overwrite it — run `rawaccel-cli-rust validate` for details.");
            Err(())
        }
    }
}

fn safe_save(cfg: &AppConfig, path: &Path) -> bool {
    match save_config(cfg, path) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("ERROR: failed to save config {}: {e}", path.display());
            false
        }
    }
}

fn apply_to_daemon(cfg: &AppConfig, no_daemon: bool) -> i32 {
    if no_daemon {
        println!("Config updated locally (not applied to daemon — use 'rawaccel-cli-rust reload' or remove --no-daemon)");
        return 0;
    }
    let json = match app_config_to_json(cfg) {
        Ok(j) => j,
        Err(e) => {
            eprintln!("failed to serialize config: {e}");
            return 1;
        }
    };
    match ipc::push_config(&json) {
        Ok(resp) => {
            if ipc::response_ok(&resp) {
                println!("Config applied to the daemon.");
                0
            } else {
                eprintln!(
                    "Warning: config saved locally but the daemon did not apply it ({}).",
                    resp.trim()
                );
                eprintln!("  Check the daemon: rawaccel-cli-rust status");
                eprintln!("  If it is not running, start it: sudo systemctl start rawaccel-rust");
                eprintln!("  If it is running but refused the config: journalctl -u rawaccel-rust -n 20");
                1
            }
        }
        Err(e) => {
            // Legacy daemon fallback: SIGHUP reload (only if the daemon was
            // not reachable at all — a responsive rejection returned above).
            if let Ok(resp) = ipc::query("reload") {
                if ipc::response_ok(&resp) || resp == "ok" {
                    println!("Config applied to the daemon.");
                    return 0;
                }
            }
            eprintln!("Warning: config saved locally but the daemon did not apply it ({e}).");
            eprintln!("  Check the daemon: rawaccel-cli-rust status");
            eprintln!("  If it is not running, start it: sudo systemctl start rawaccel-rust");
            eprintln!("  If it is running but refused the config: journalctl -u rawaccel-rust -n 20");
            1
        }
    }
}

fn mode_summary(dp: &DeviceProfile) -> &'static str {
    if dp.prof.raw_passthrough {
        "raw"
    } else {
        params::mode_name(dp.prof.accel_x.mode)
    }
}

fn print_profile(dp: &DeviceProfile) {
    println!("Profile: {}", dp.name);
    if !dp.device_id.is_empty() {
        println!("  device_id: {}", dp.device_id);
    }
    if !dp.match_app.is_empty() {
        println!("  match_app: {}", dp.match_app);
    }
    println!(
        "  mode: {}  dpi: {}  polling_rate: {} Hz{}",
        mode_summary(dp),
        dp.dev_cfg.dpi,
        dp.dev_cfg.polling_rate,
        if dp.dev_cfg.disable { "  [disabled]" } else { "" }
    );
    println!(
        "  raw_passthrough: {}  output_dpi: {}  rotation: {}  snap: {}  speed_min: {}  speed_max: {}",
        dp.prof.raw_passthrough,
        dp.prof.output_dpi,
        dp.prof.degrees_rotation,
        dp.prof.degrees_snap,
        dp.prof.speed_min,
        dp.prof.speed_max
    );
    println!(
        "  ratios: yx={} lr={} ud={}  domain_weights=({}, {})  range_weights=({}, {})",
        dp.prof.yx_output_dpi_ratio,
        dp.prof.lr_output_dpi_ratio,
        dp.prof.ud_output_dpi_ratio,
        dp.prof.domain_weights.x,
        dp.prof.domain_weights.y,
        dp.prof.range_weights.x,
        dp.prof.range_weights.y
    );
    print_accel("  accel_x", &dp.prof.accel_x);
    let x_json = serde_json::to_value(&dp.prof.accel_x).ok();
    let y_json = serde_json::to_value(&dp.prof.accel_y).ok();
    if x_json != y_json {
        print_accel("  accel_y", &dp.prof.accel_y);
    } else {
        println!("  accel_y: same as X");
    }
    let sp = &dp.prof.speed_processor_args;
    println!(
        "  speed: whole={} lp_norm={} input_smooth={} scale_smooth={} output_smooth={}",
        sp.whole,
        sp.lp_norm,
        sp.input_speed_smooth_halflife,
        sp.scale_smooth_halflife,
        sp.output_speed_smooth_halflife
    );
}

fn print_accel(prefix: &str, a: &AccelArgs) {
    println!(
        "{prefix}: mode={} gain={} accel={} exp_classic={} limit={} decay={} input_offset={} output_offset={} scale={} exp_power={} sync_speed={} smooth={} motivity={} gamma={} cap=({}, {}) cap_mode={} lut_len={}",
        params::mode_name(a.mode),
        a.gain,
        a.acceleration,
        a.exponent_classic,
        a.limit,
        a.decay_rate,
        a.input_offset,
        a.output_offset,
        a.scale,
        a.exponent_power,
        a.sync_speed,
        a.smooth,
        a.motivity,
        a.gamma,
        a.cap.x,
        a.cap.y,
        params::cap_mode_name(a.cap_mode_val),
        a.length
    );
}

// ── Config commands ───────────────────────────────────────────────────────

fn cmd_list(cfg: &AppConfig, json: bool) -> i32 {
    if json {
        match serde_json::to_string(&serde_json::from_str::<Value>(
            &app_config_to_json(cfg).unwrap_or_default(),
        ).unwrap_or(Value::Null)) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        }
        return 0;
    }
    println!("Active profile: {}", cfg.active_profile);
    println!();
    for dp in &cfg.profiles {
        print_profile(dp);
        println!();
    }
    0
}

fn cmd_show(cfg: &AppConfig, name: Option<&str>, json: bool) -> i32 {
    let Some(name) = name else {
        return match app_config_to_json(cfg) {
            Ok(j) => {
                println!("{j}");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    };
    for dp in &cfg.profiles {
        if dp.name == name {
            if json {
                match serde_json::to_string(dp) {
                    Ok(j) => println!("{j}"),
                    Err(e) => {
                        eprintln!("{e}");
                        return 1;
                    }
                }
            } else {
                print_profile(dp);
            }
            return 0;
        }
    }
    eprintln!("Profile not found: {name}");
    1
}

fn validate_new_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Profile name must not be empty.".into());
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(format!(
            "Profile name too long: {} chars (max {}).",
            name.chars().count(),
            MAX_NAME_LEN
        ));
    }
    Ok(())
}

fn cmd_set(cfg: &mut AppConfig, path: &Path, name: &str, no_daemon: bool) -> i32 {
    if !cfg.profiles.iter().any(|p| p.name == name) {
        eprintln!("Profile not found: {name}");
        return 1;
    }
    cfg.active_profile = name.to_string();
    if !safe_save(cfg, path) {
        return 1;
    }
    println!("Active profile set to: {name}");
    apply_to_daemon(cfg, no_daemon)
}

fn cmd_create(cfg: &mut AppConfig, path: &Path, name: &str, no_daemon: bool) -> i32 {
    if let Err(e) = validate_new_name(name) {
        eprintln!("{e}");
        return 1;
    }
    if cfg.profiles.iter().any(|p| p.name == name) {
        eprintln!("Profile already exists: {name}");
        return 1;
    }
    if cfg.profiles.len() >= MAX_PROFILES {
        eprintln!("Cannot create '{name}': config is at the {MAX_PROFILES}-profile maximum (SEC-9). Delete a profile first.");
        return 1;
    }
    let mut dp = DeviceProfile::default();
    dp.name = name.to_string();
    dp.prof.name = name.to_string();
    dp.dev_cfg.dpi = 800;
    dp.dev_cfg.polling_rate = 1000;
    dp.prof.accel_x.mode = AccelMode::Noaccel;
    dp.prof.accel_y.mode = AccelMode::Noaccel;
    cfg.profiles.push(dp);
    if !safe_save(cfg, path) {
        return 1;
    }
    println!("Created profile: {name}");
    apply_to_daemon(cfg, no_daemon)
}

fn cmd_delete(cfg: &mut AppConfig, path: &Path, name: &str, no_daemon: bool) -> i32 {
    let before = cfg.profiles.len();
    cfg.profiles.retain(|p| p.name != name);
    if cfg.profiles.len() == before {
        eprintln!("Profile not found: {name}");
        return 1;
    }
    let mut active_changed = false;
    if cfg.active_profile == name && !cfg.profiles.is_empty() {
        cfg.active_profile = cfg.profiles[0].name.clone();
        active_changed = true;
    }
    if cfg.profiles.is_empty() {
        cfg.active_profile.clear();
        active_changed = true;
        println!("No profiles remain — a fresh 'default' profile is recreated on the next run.");
    }
    if !safe_save(cfg, path) {
        return 1;
    }
    println!("Deleted profile: {name}");
    if active_changed && !cfg.active_profile.is_empty() {
        println!("Active profile is now: {}", cfg.active_profile);
    }
    if cfg.profiles.is_empty() {
        // save_config persisted a self-consistent default; push that too.
        if let Ok(saved) = load_config(path) {
            return apply_to_daemon(&saved, no_daemon);
        }
    }
    apply_to_daemon(cfg, no_daemon)
}

fn cmd_rename(
    cfg: &mut AppConfig,
    path: &Path,
    old_name: &str,
    new_name: &str,
    no_daemon: bool,
) -> i32 {
    if let Err(e) = validate_new_name(new_name) {
        eprintln!("{e}");
        return 1;
    }
    if cfg.profiles.iter().any(|p| p.name == new_name) {
        eprintln!("Profile already exists: {new_name}");
        return 1;
    }
    let mut found = false;
    for dp in &mut cfg.profiles {
        if dp.name == old_name {
            dp.name = new_name.to_string();
            if dp.prof.name == old_name || dp.prof.name.is_empty() {
                dp.prof.name = new_name.to_string();
            }
            if cfg.active_profile == old_name {
                cfg.active_profile = new_name.to_string();
            }
            found = true;
            break;
        }
    }
    if !found {
        eprintln!("Profile not found: {old_name}");
        return 1;
    }
    if !safe_save(cfg, path) {
        return 1;
    }
    println!("Renamed profile: '{old_name}' → '{new_name}'");
    apply_to_daemon(cfg, no_daemon)
}

fn cmd_duplicate(
    cfg: &mut AppConfig,
    path: &Path,
    src: &str,
    dst: &str,
    no_daemon: bool,
) -> i32 {
    if let Err(e) = validate_new_name(dst) {
        eprintln!("{e}");
        return 1;
    }
    if cfg.profiles.iter().any(|p| p.name == dst) {
        eprintln!("Profile already exists: {dst}");
        return 1;
    }
    let Some(src_dp) = cfg.profiles.iter().find(|p| p.name == src).cloned() else {
        eprintln!("Source profile not found: {src}");
        return 1;
    };
    if cfg.profiles.len() >= MAX_PROFILES {
        eprintln!("Cannot duplicate: config is at the {MAX_PROFILES}-profile maximum (SEC-9). Delete a profile first.");
        return 1;
    }
    let mut dst_dp = src_dp;
    dst_dp.name = dst.to_string();
    dst_dp.device_id.clear();
    if !dst_dp.match_app.is_empty() {
        eprintln!(
            "Warning: duplicated profile keeps match_app '{}'; both profiles match the same app (first match wins).",
            dst_dp.match_app
        );
    }
    cfg.profiles.push(dst_dp);
    if !safe_save(cfg, path) {
        return 1;
    }
    println!("Duplicated profile: '{src}' → '{dst}'");
    apply_to_daemon(cfg, no_daemon)
}

fn cmd_create_preset(
    cfg: &mut AppConfig,
    path: &Path,
    preset: &str,
    name: &str,
    no_daemon: bool,
) -> i32 {
    if let Err(e) = validate_new_name(name) {
        eprintln!("{e}");
        return 1;
    }
    if cfg.profiles.iter().any(|p| p.name == name) {
        eprintln!("Profile already exists: {name}");
        return 1;
    }
    let Some(mut dp) = presets::make_preset(preset) else {
        eprintln!("Unknown preset: '{preset}'.  Available: gaming, office, precision, disable (alias: none/off), cs2, valorant, apex, fps (plus legacy Rust presets)");
        return 1;
    };
    if cfg.profiles.len() >= MAX_PROFILES {
        eprintln!("Cannot create preset profile: config is at the {MAX_PROFILES}-profile maximum (SEC-9). Delete a profile first.");
        return 1;
    }
    dp.name = name.to_string();
    dp.prof.name = name.to_string();
    cfg.profiles.push(dp);
    if !safe_save(cfg, path) {
        return 1;
    }
    println!("Created profile '{name}' from preset '{preset}'");
    apply_to_daemon(cfg, no_daemon)
}

fn cmd_set_param(cfg: &mut AppConfig, path: &Path, args: &[String], no_daemon: bool) -> i32 {
    // args[0] is "set-param". Legacy 2-arg form applies to the active profile.
    let (profile_name, key, val, legacy) = if args.len() == 3 {
        let active = cfg.active_profile.clone();
        (active, args[1].as_str(), args[2].as_str(), true)
    } else {
        (args[1].clone(), args[2].as_str(), args[3].as_str(), false)
    };
    let Some(dp) = cfg.profiles.iter_mut().find(|p| p.name == profile_name) else {
        eprintln!("Profile not found: {profile_name}");
        return 1;
    };
    let res = if legacy {
        params::apply_legacy_active_param(dp, key, val)
    } else {
        params::apply_param(dp, key, val)
    };
    match res {
        Ok(line) => {
            if !safe_save(cfg, path) {
                return 1;
            }
            println!("Set {line} in profile '{profile_name}'");
            apply_to_daemon(cfg, no_daemon)
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn cmd_export(cfg: &AppConfig, name: Option<&str>) -> i32 {
    let mut out = std::io::stdout().lock();
    let write_dp = |out: &mut dyn Write, dp: &DeviceProfile| -> bool {
        match serde_json::to_string(dp) {
            Ok(line) => writeln!(out, "{line}").is_ok(),
            Err(e) => {
                eprintln!("{e}");
                false
            }
        }
    };
    if let Some(name) = name {
        for dp in &cfg.profiles {
            if dp.name == name {
                return if write_dp(&mut out, dp) { 0 } else { 1 };
            }
        }
        eprintln!("Profile not found: {name}");
        return 1;
    }
    for dp in &cfg.profiles {
        if !write_dp(&mut out, dp) {
            return 1;
        }
    }
    0
}

// ── Import / export / diff helpers ────────────────────────────────────────

fn read_limited(path: &str, max: usize, what: &str) -> Result<String, String> {
    use std::io::Read;
    let f = std::fs::File::open(path).map_err(|_| format!("Cannot open: {path}"))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    let mut f = f;
    loop {
        match f.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > max {
                    return Err(format!("Refusing to {what}: {path} is larger than 1MB"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Cannot read {path}: {e}")),
        }
    }
    String::from_utf8(buf).map_err(|_| format!("{path} is not valid UTF-8"))
}

/// Split an import/diff payload into individual profile JSON fragments.
/// Accepts single object, {"profiles":[...]}, bare array, or the line-stream
/// export format.  Returns wrapper info for {"profiles":...}.
fn split_profile_payload(content: &str, err_prefix: &str) -> Result<(Vec<String>, Option<Value>), String> {
    match serde_json::from_str::<Value>(content) {
        Ok(Value::Object(map)) => {
            if let Some(profiles) = map.get("profiles") {
                let arr = profiles.as_array().ok_or_else(|| {
                    format!("{err_prefix}Invalid profile JSON: 'profiles' must be an array.")
                })?;
                if arr.is_empty() {
                    return Ok((Vec::new(), Some(Value::Object(map))));
                }
                let frags = arr
                    .iter()
                    .map(|v| serde_json::to_string(v).unwrap_or_default())
                    .collect();
                Ok((frags, Some(Value::Object(map))))
            } else {
                Ok((vec![content.to_string()], None))
            }
        }
        Ok(Value::Array(arr)) => {
            if arr.is_empty() || !arr[0].is_object() {
                return Err(format!(
                    "{err_prefix}Invalid profile JSON: expected a profile object, a {{\"profiles\":[...]}} array, or a line stream."
                ));
            }
            if !arr.iter().all(|v| v.is_object()) {
                return Err(format!("{err_prefix}Invalid profile JSON: array entries must be objects."));
            }
            Ok((
                arr.iter()
                    .map(|v| serde_json::to_string(v).unwrap_or_default())
                    .collect(),
                None,
            ))
        }
        Ok(_) => Err(format!(
            "{err_prefix}Invalid profile JSON: expected a profile object, a {{\"profiles\":[...]}} array, or a line stream."
        )),
        Err(_) => {
            // Line-stream format: one JSON object per non-empty line.
            let mut frags = Vec::new();
            for line in content.lines() {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(t) {
                    Ok(Value::Object(_)) => frags.push(t.to_string()),
                    _ => {
                        return Err(format!(
                            "{}Invalid profile JSON line in stream: {t}",
                            err_prefix
                        ))
                    }
                }
            }
            Ok((frags, None))
        }
    }
}

fn is_rust_schema_object(v: &Value) -> bool {
    v.as_object()
        .map(|m| m.contains_key("prof") || m.contains_key("dev_cfg"))
        .unwrap_or(false)
}

/// Parse one profile fragment into a sanitized DeviceProfile, accepting both
/// the Rust (`prof`/`dev_cfg`) and native C++ (`profile`/top-level) layouts.
fn parse_profile_fragment(frag: &str) -> Result<DeviceProfile, String> {
    let raw: Value = serde_json::from_str(frag).map_err(|e| format!("Invalid profile JSON: {e}"))?;
    // Reject a missing/empty name before core sanitization would replace it
    // with the generic "default" fallback.
    let top_name = raw
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let inner_name = raw
        .get("prof")
        .or_else(|| raw.get("profile"))
        .and_then(|v| v.as_object())
        .and_then(|m| m.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if top_name.is_empty() && inner_name.is_empty() {
        return Err("Imported profile has no 'name' — refusing to import (would leave the config ambiguous).".into());
    }
    if is_rust_schema_object(&raw) {
        // Raw-field cap checks before serde silently truncates anything.
        if let Some(m) = raw.as_object() {
            for (field, cap) in [("name", MAX_NAME_LEN), ("device_id", 256), ("match_app", 128)] {
                if let Some(Value::String(s)) = m.get(field) {
                    if s.chars().count() > cap {
                        return Err(format!(
                            "ERROR: imported profile '{field}' is {} chars (max {cap}) — import rejected.",
                            s.chars().count()
                        ));
                    }
                }
            }
            if let Some(Value::Object(prof)) = m.get("prof") {
                if let Some(Value::String(s)) = prof.get("name") {
                    if s.chars().count() > MAX_NAME_LEN {
                        return Err(format!(
                            "ERROR: imported profile.name is {} chars (max {MAX_NAME_LEN}) — import rejected.",
                            s.chars().count()
                        ));
                    }
                }
                for axis in ["accel_x", "accel_y"] {
                    if let Some(Value::Object(a)) = prof.get(axis) {
                        for key in ["data", "lut_data"] {
                            if let Some(Value::Array(arr)) = a.get(key) {
                                let n = arr.len();
                                if n % 2 != 0 || n / 2 > LUT_POINTS_CAPACITY {
                                    return Err(format!(
                                        "ERROR: LUT ({axis}) in imported profile has {n} raw elements ({} points); maximum is {LUT_POINTS_CAPACITY} points ({LUT_RAW_DATA_CAPACITY} raw elements). Import rejected — fix the file.",
                                        n / 2
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut dp = profile_from_json(frag).map_err(|e| format!("Invalid profile JSON: {e}"))?;
        dp.sanitize();
        if dp.name.is_empty() {
            return Err("Imported profile has no 'name' — refusing to import (would leave the config ambiguous).".into());
        }
        if dp.name.chars().count() > MAX_NAME_LEN {
            return Err(format!(
                "ERROR: imported profile 'name' is {} chars (max {MAX_NAME_LEN}) — import rejected.",
                dp.name.chars().count()
            ));
        }
        return Ok(dp);
    }
    // Native C++ layout: convert through the core accepted-config path.
    let wrapper = format!(
        "{{\"version\":\"{RAWACCEL_VERSION}\",\"profiles\":[{frag}]}}"
    );
    let mut cfg = app_config_from_json(&wrapper)
        .map_err(|e| format!("Invalid profile JSON: {e}"))?;
    if cfg.profiles.len() != 1 {
        return Err("Invalid profile JSON: expected exactly one profile".into());
    }
    let mut dp = cfg.profiles.remove(0);
    dp.sanitize();
    if dp.name.is_empty() {
        return Err("Imported profile has no 'name' — refusing to import (would leave the config ambiguous).".into());
    }
    Ok(dp)
}

fn cmd_import(cfg: &mut AppConfig, path: &Path, file: &str, no_daemon: bool) -> i32 {
    let content = match read_limited(file, 1024 * 1024, "import") {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let (frags, wrapper) = match split_profile_payload(&content, "") {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    if frags.is_empty() {
        eprintln!("No profiles found in: {file}");
        return 1;
    }
    let mut batch: Vec<DeviceProfile> = Vec::new();
    let mut batch_versions: Vec<String> = Vec::new();
    for fr in &frags {
        let dp = match parse_profile_fragment(fr) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        // Embedded per-profile version stamp (all exports carry one); empty
        // means the fragment predates stamping and is treated as legacy.
        let embedded_version = serde_json::from_str::<Value>(fr)
            .ok()
            .and_then(|v| v.get("version").and_then(|x| x.as_str()).map(str::to_string))
            .unwrap_or_default();
        if cfg.profiles.iter().any(|p| p.name == dp.name) {
            eprintln!(
                "Profile '{}' already exists. Delete it first or rename the JSON before importing.",
                dp.name
            );
            return 1;
        }
        if batch.iter().any(|p| p.name == dp.name) {
            eprintln!(
                "Duplicate profile '{}' in import file — refusing to import.",
                dp.name
            );
            return 1;
        }
        batch.push(dp);
        batch_versions.push(embedded_version);
    }
    if cfg.profiles.len() + batch.len() > MAX_PROFILES {
        eprintln!(
            "Import rejected: importing {} profile(s) would exceed the {MAX_PROFILES}-profile maximum (config already has {}). Delete profiles or split the import file and try again.",
            batch.len(),
            cfg.profiles.len()
        );
        return 1;
    }
    // Wrapper-level version is the migration context for the imported batch
    // only; never copy it onto `cfg.version` (cfg was already migrated and
    // stamped at load, and re-running migration over existing profiles would
    // double-scale lookup+gain curves).
    let mut import_version = String::new();
    if let Some(Value::Object(w)) = &wrapper {
        if let Some(v) = w.get("active_profile") {
            if let Some(s) = v.as_str() {
                cfg.active_profile = s.to_string();
            } else {
                eprintln!("Warning: ignoring non-string active_profile in wrapper");
            }
        }
        if let Some(v) = w.get("version").and_then(|x| x.as_str()) {
            import_version = v.to_string();
        }
        if let Some(ur) = w.get("use_raw_input") {
            let parsed = match ur {
                Value::Bool(b) => Some(*b),
                Value::Number(n) => n
                    .as_f64()
                    .and_then(|d| if d == 0.0 { Some(false) } else if d == 1.0 { Some(true) } else { None }),
                _ => None,
            };
            match parsed {
                Some(v) => {
                    if v != cfg.use_raw_input {
                        eprintln!(
                            "Warning: imported use_raw_input={} (previous {}) — the daemon will {}.",
                            v,
                            cfg.use_raw_input,
                            if v { "grab all devices" } else { "grab NO devices" }
                        );
                    }
                    cfg.use_raw_input = v;
                }
                None => eprintln!("Warning: ignoring non-boolean use_raw_input in wrapper"),
            }
        }
    }
    // Run version-gated migration exactly once per imported profile, using
    // the profile's own stamp first, then the wrapper's version, else legacy.
    for (i, dp) in batch.iter_mut().enumerate() {
        let ctx_version = if !batch_versions[i].is_empty() {
            batch_versions[i].clone()
        } else {
            import_version.clone()
        };
        let mut ctx = AppConfig {
            profiles: vec![dp.clone()],
            version: ctx_version,
            ..AppConfig::default()
        };
        migrate_config(&mut ctx);
        if let Some(migrated) = ctx.profiles.into_iter().next() {
            *dp = migrated;
        }
    }
    for dp in batch {
        println!("Imported profile: {}", dp.name);
        cfg.profiles.push(dp);
    }
    let active_found = cfg.profiles.iter().any(|p| p.name == cfg.active_profile);
    if !active_found {
        if let Some(first) = cfg.profiles.first() {
            let old = cfg.active_profile.clone();
            let first_name = first.name.clone();
            if !old.is_empty() {
                eprintln!(
                    "Warning: active_profile '{old}' is not among the import result — falling back to '{first_name}'."
                );
            }
            cfg.active_profile = first_name;
        } else {
            cfg.active_profile.clear();
        }
    }
    if !safe_save(cfg, path) {
        return 1;
    }
    apply_to_daemon(cfg, no_daemon)
}

fn diff_lut_differs(a: &AccelArgs, b: &AccelArgs) -> bool {
    if a.length != b.length {
        return true;
    }
    for i in 0..a.length.min(LUT_RAW_DATA_CAPACITY as i32) as usize {
        let av = a.data.get(i).copied().unwrap_or(0.0) as f64;
        let bv = b.data.get(i).copied().unwrap_or(0.0) as f64;
        if (av - bv).abs() > 1e-5 {
            return true;
        }
    }
    false
}

fn cmd_diff(cfg: &AppConfig, a_ref: &str, b_ref: &str) -> i32 {
    #[derive(PartialEq)]
    enum Kind {
        Profile,
        File,
    }
    let resolve = |r: &str| -> Result<(DeviceProfile, Kind), ()> {
        let mut first: Option<&DeviceProfile> = None;
        let mut matches = 0usize;
        for dp in &cfg.profiles {
            if dp.name == r {
                if first.is_none() {
                    first = Some(dp);
                }
                matches += 1;
            }
        }
        if let Some(dp) = first {
            if matches > 1 {
                eprintln!(
                    "Warning: duplicate profile name '{r}' ({matches} entries in the config) — using the first match."
                );
            }
            return Ok((dp.clone(), Kind::Profile));
        }
        let content = match read_limited(r, 1024 * 1024, "diff") {
            Ok(c) => c,
            Err(e) => {
                eprintln!("Diff source is neither a profile name nor a readable file: {r}");
                eprintln!("  {e}");
                return Err(());
            }
        };
        let (frags, _) = match split_profile_payload(&content, &format!("diff: '{r}': ")) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return Err(());
            }
        };
        if frags.len() != 1 {
            eprintln!(
                "diff: '{r}' contains {} profiles; extract one first (rawaccel-cli-rust export <name>).",
                frags.len()
            );
            return Err(());
        }
        match parse_profile_fragment(&frags[0]) {
            Ok(dp) => Ok((dp, Kind::File)),
            Err(e) => {
                eprintln!("diff: '{r}': {e}");
                Err(())
            }
        }
    };
    let (a, ka) = match resolve(a_ref) {
        Ok(v) => v,
        Err(()) => return 2,
    };
    let (b, kb) = match resolve(b_ref) {
        Ok(v) => v,
        Err(()) => return 2,
    };
    println!("diff '{}' vs '{}'", a.name, b.name);
    if a_ref != b_ref && a.name == b.name && ka != kb {
        println!(
            "note: both sides share the name '{}' (one side is a config profile, the other a file) — check the values below.",
            a.name
        );
    }
    let mut diffs = 0usize;
    let dbl = |key: &str, x: f64, y: f64, diffs: &mut usize| {
        if (x - y).abs() > 1e-9 {
            println!("  {:<26} {:.10}  vs  {:.10}", key, x, y);
            *diffs += 1;
        }
    };
    let sval = |key: &str, x: &str, y: &str, diffs: &mut usize| {
        if x != y {
            println!("  {:<26} {}  vs  {}", key, x, y);
            *diffs += 1;
        }
    };
    let bval = |key: &str, x: bool, y: bool, diffs: &mut usize| {
        if x != y {
            println!("  {:<26} {}  vs  {}", key, x, y);
            *diffs += 1;
        }
    };
    let ival = |key: &str, x: i32, y: i32, diffs: &mut usize| {
        if x != y {
            println!("  {:<26} {}  vs  {}", key, x, y);
            *diffs += 1;
        }
    };
    sval("name", &a.name, &b.name, &mut diffs);
    sval("device_id", &a.device_id, &b.device_id, &mut diffs);
    sval("match_app", &a.match_app, &b.match_app, &mut diffs);
    bval("disable", a.dev_cfg.disable, b.dev_cfg.disable, &mut diffs);
    ival("dpi", a.dev_cfg.dpi, b.dev_cfg.dpi, &mut diffs);
    ival(
        "polling_rate",
        a.dev_cfg.polling_rate,
        b.dev_cfg.polling_rate,
        &mut diffs,
    );
    bval(
        "raw_passthrough",
        a.prof.raw_passthrough,
        b.prof.raw_passthrough,
        &mut diffs,
    );
    dbl("domain_weights.x", a.prof.domain_weights.x, b.prof.domain_weights.x, &mut diffs);
    dbl("domain_weights.y", a.prof.domain_weights.y, b.prof.domain_weights.y, &mut diffs);
    dbl("range_weights.x", a.prof.range_weights.x, b.prof.range_weights.x, &mut diffs);
    dbl("range_weights.y", a.prof.range_weights.y, b.prof.range_weights.y, &mut diffs);
    bval("speed.whole", a.prof.speed_processor_args.whole, b.prof.speed_processor_args.whole, &mut diffs);
    dbl("speed.lp_norm", a.prof.speed_processor_args.lp_norm, b.prof.speed_processor_args.lp_norm, &mut diffs);
    dbl("speed.input_smooth_halflife", a.prof.speed_processor_args.input_speed_smooth_halflife, b.prof.speed_processor_args.input_speed_smooth_halflife, &mut diffs);
    dbl("speed.scale_smooth_halflife", a.prof.speed_processor_args.scale_smooth_halflife, b.prof.speed_processor_args.scale_smooth_halflife, &mut diffs);
    dbl("speed.output_smooth_halflife", a.prof.speed_processor_args.output_speed_smooth_halflife, b.prof.speed_processor_args.output_speed_smooth_halflife, &mut diffs);
    dbl("output_dpi", a.prof.output_dpi, b.prof.output_dpi, &mut diffs);
    dbl("yx_output_dpi_ratio", a.prof.yx_output_dpi_ratio, b.prof.yx_output_dpi_ratio, &mut diffs);
    dbl("lr_output_dpi_ratio", a.prof.lr_output_dpi_ratio, b.prof.lr_output_dpi_ratio, &mut diffs);
    dbl("ud_output_dpi_ratio", a.prof.ud_output_dpi_ratio, b.prof.ud_output_dpi_ratio, &mut diffs);
    dbl("degrees_rotation", a.prof.degrees_rotation, b.prof.degrees_rotation, &mut diffs);
    dbl("degrees_snap", a.prof.degrees_snap, b.prof.degrees_snap, &mut diffs);
    dbl("speed_min", a.prof.speed_min, b.prof.speed_min, &mut diffs);
    dbl("speed_max", a.prof.speed_max, b.prof.speed_max, &mut diffs);

    let cmp_args = |axis: &str, x: &AccelArgs, y: &AccelArgs, diffs: &mut usize| {
        if x.mode != y.mode {
            println!("  {:<26} {}  vs  {}", format!("{axis}.mode"), params::mode_name(x.mode), params::mode_name(y.mode));
            *diffs += 1;
        }
        bval(&format!("{axis}.gain"), x.gain, y.gain, diffs);
        if x.cap_mode_val != y.cap_mode_val {
            println!("  {:<26} {}  vs  {}", format!("{axis}.cap_mode"), params::cap_mode_name(x.cap_mode_val), params::cap_mode_name(y.cap_mode_val));
            *diffs += 1;
        }
        dbl(&format!("{axis}.input_offset"), x.input_offset, y.input_offset, diffs);
        dbl(&format!("{axis}.output_offset"), x.output_offset, y.output_offset, diffs);
        dbl(&format!("{axis}.acceleration"), x.acceleration, y.acceleration, diffs);
        dbl(&format!("{axis}.decay_rate"), x.decay_rate, y.decay_rate, diffs);
        dbl(&format!("{axis}.gamma"), x.gamma, y.gamma, diffs);
        dbl(&format!("{axis}.motivity"), x.motivity, y.motivity, diffs);
        dbl(&format!("{axis}.exponent_classic"), x.exponent_classic, y.exponent_classic, diffs);
        dbl(&format!("{axis}.scale"), x.scale, y.scale, diffs);
        dbl(&format!("{axis}.exponent_power"), x.exponent_power, y.exponent_power, diffs);
        dbl(&format!("{axis}.limit"), x.limit, y.limit, diffs);
        dbl(&format!("{axis}.sync_speed"), x.sync_speed, y.sync_speed, diffs);
        dbl(&format!("{axis}.smooth"), x.smooth, y.smooth, diffs);
        dbl(&format!("{axis}.cap_x"), x.cap.x, y.cap.x, diffs);
        dbl(&format!("{axis}.cap_y"), x.cap.y, y.cap.y, diffs);
        if x.length != y.length {
            println!("  {:<26} {}  vs  {}", format!("{axis}.lut.length"), x.length, y.length);
            *diffs += 1;
        }
        if diff_lut_differs(x, y) {
            println!("  {:<26} [different]", format!("{axis}.lut.data"));
            *diffs += 1;
        }
    };
    cmp_args("accel_x", &a.prof.accel_x, &b.prof.accel_x, &mut diffs);
    let x_eq = |p: &Profile| {
        serde_json::to_value(&p.accel_x).ok() == serde_json::to_value(&p.accel_y).ok()
    };
    if !x_eq(&a.prof) || !x_eq(&b.prof) {
        cmp_args("accel_y", &a.prof.accel_y, &b.prof.accel_y, &mut diffs);
    }
    if diffs == 0 {
        println!("no differences");
        0
    } else {
        println!("{diffs} difference(s)");
        1
    }
}

// ── Validation ────────────────────────────────────────────────────────────

fn cmd_validate(path: &Path, json: bool) -> i32 {
    if !path.exists() {
        if json {
            println!(
                "{}",
                serde_json::json!({"ok": false, "error": format!("config file not found: {}", path.display())})
            );
        } else {
            eprintln!("ERROR: config file not found: {}", path.display());
        }
        return 1;
    }
    match validate_config_file(path) {
        Ok(errors) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"ok": errors.is_empty(), "errors": errors, "config": path.display().to_string()})
                );
            } else {
                println!("Validating config: {}", path.display());
                for e in &errors {
                    eprintln!("  ERROR: {e}");
                }
                if errors.is_empty() {
                    println!("Config is valid.");
                }
            }
            if errors.is_empty() {
                0
            } else {
                1
            }
        }
        Err(e) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"ok": false, "error": e.to_string()})
                );
            } else {
                eprintln!("Invalid JSON/schema in {}: {e}", path.display());
            }
            1
        }
    }
}

// ── Daemon liveness / PID helpers ─────────────────────────────────────────

fn pid_is_daemon(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // Match only the Rust port's binary name.  The C++ reference port's
    // /usr/bin/rawaccel-daemon (and its comm, which is truncated to the same
    // 15 bytes) must never be signalled or restarted by this CLI.
    let exe = std::fs::read_link(format!("/proc/{pid}/exe"));
    if let Ok(p) = exe {
        if p.file_name().and_then(|s| s.to_str()) != Some("rawaccel-daemon-rust") {
            return false;
        }
    } else if !Path::new(&format!("/proc/{pid}")).exists() {
        return false;
    }
    true
}

fn read_pid_file(path: &Path) -> Option<i32> {
    let s = std::fs::read_to_string(path).ok()?;
    let pid: i32 = s.trim().parse().ok()?;
    if pid_is_daemon(pid) {
        Some(pid)
    } else {
        None
    }
}

fn find_daemon_pid() -> Option<i32> {
    let mut paths = Vec::new();
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            paths.push(PathBuf::from(rt).join("rawaccel-rust.pid"));
        }
    }
    paths.push(PathBuf::from("/run/rawaccel-rust.pid"));
    paths.push(PathBuf::from("/tmp/rawaccel-rust.pid"));
    for p in &paths {
        if let Some(pid) = read_pid_file(p) {
            return Some(pid);
        }
    }
    // No PID file: scan /proc for the daemon binary.
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for ent in entries.flatten() {
            if let Some(name) = ent.file_name().to_str() {
                if let Ok(pid) = name.parse::<i32>() {
                    if pid_is_daemon(pid) {
                        return Some(pid);
                    }
                }
            }
        }
    }
    None
}

fn send_signal(pid: i32, sig: i32) -> Result<(), std::io::Error> {
    let rc = unsafe { libc::kill(pid, sig) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn cmd_reload() -> i32 {
    if let Ok(resp) = ipc::query("reload") {
        if ipc::response_ok(&resp) || resp.trim() == "ok" {
            println!("Daemon reloaded.");
            return 0;
        }
        if ipc::response_rejected(&resp) {
            eprintln!("Daemon refused reload: {}", resp.trim());
            return 1;
        }
    } else if let Some(pid) = find_daemon_pid() {
        return match send_signal(pid, libc::SIGHUP) {
            Ok(()) => {
                println!("Reload signal sent (unverified — no IPC confirmation; the daemon may not have processed it).");
                0
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("Permission denied while trying to reload the daemon.");
                eprintln!("  sudo systemctl reload-or-restart rawaccel-rust");
                1
            }
            Err(e) => {
                eprintln!("Could not reload the daemon: {e}");
                1
            }
        };
    }
    if ipc::any_socket_exists() {
        eprintln!("Daemon is running but does not support the 'reload' IPC command, and no PID file is available to send SIGHUP.");
    } else {
        eprintln!("Daemon is not running.  Start it with: sudo systemctl start rawaccel-rust");
    }
    1
}

fn cmd_stop() -> i32 {
    let Some(pid) = find_daemon_pid() else {
        eprintln!("Daemon is not running.");
        return 1;
    };
    match send_signal(pid, libc::SIGTERM) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("Permission denied while trying to stop the daemon.");
            eprintln!("  sudo systemctl stop rawaccel-rust");
            return 1;
        }
        Err(e) => {
            eprintln!("Could not stop the daemon: {e}");
            return 1;
        }
    }
    for _ in 0..20 {
        if !Path::new(&format!("/proc/{pid}")).exists() {
            println!("Daemon stopped.");
            return 0;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    eprintln!("Daemon did not stop (signal sent; check with 'systemctl status rawaccel-rust').");
    1
}

fn cmd_latency(json: bool) -> i32 {
    match ipc::query("latency") {
        Ok(resp) => {
            let v: Value = match serde_json::from_str(&resp) {
                Ok(v) => v,
                Err(_) => {
                    // Legacy daemon may reply with a plain string.
                    println!("{}", resp.trim());
                    return 0;
                }
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or(resp));
                return 0;
            }
            if let Some(devs) = v.get("devices").and_then(|d| d.as_array()) {
                if devs.is_empty() {
                    println!("No devices.");
                    return 0;
                }
                for d in devs {
                    let name = d.get("name").and_then(|x| x.as_str()).unwrap_or("(unnamed)");
                    println!("Device: {} ({})", name, d.get("path").and_then(|x| x.as_str()).unwrap_or(""));
                    if let Some(prof) = d.get("profile").and_then(|x| x.as_str()) {
                        if !prof.is_empty() {
                            println!("  profile: {prof}");
                        }
                    }
                    let samples = d.get("lat_samples").and_then(|x| x.as_u64()).unwrap_or(0);
                    if samples == 0 {
                        println!("  no samples");
                        continue;
                    }
                    println!(
                        "  samples: {samples}  avg: {:.2} µs  p50: {:.2} µs  p95: {:.2} µs  p99: {:.2} µs  max: {:.2} µs",
                        d.get("lat_avg_us").and_then(|x| x.as_f64()).unwrap_or(0.0),
                        d.get("lat_p50_us").and_then(|x| x.as_f64()).unwrap_or(0.0),
                        d.get("lat_p95_us").and_then(|x| x.as_f64()).unwrap_or(0.0),
                        d.get("lat_p99_us").and_then(|x| x.as_f64()).unwrap_or(0.0),
                        d.get("lat_max_us").and_then(|x| x.as_f64()).unwrap_or(0.0),
                    );
                }
            }
            println!("Latency histograms reset after this snapshot.");
            0
        }
        Err(e) => {
            if let Some(pid) = find_daemon_pid() {
                match send_signal(pid, libc::SIGUSR1) {
                    Ok(()) => {
                        println!("SIGUSR1 sent. View stats with: journalctl -u rawaccel-rust -n 30");
                        return 0;
                    }
                    Err(se) if se.kind() == std::io::ErrorKind::PermissionDenied => {
                        eprintln!("Permission denied while requesting latency stats from the daemon.");
                        return 1;
                    }
                    Err(_) => {}
                }
            }
            eprintln!("Daemon is not reachable ({e}).");
            1
        }
    }
}

// ── Status / monitor ──────────────────────────────────────────────────────

/// Copy the motion-loop stall diagnostics from the daemon status payload into
/// the CLI's merged status object.  Only numeric values are forwarded so malformed
/// or older daemon responses cannot pollute the CLI output.
fn copy_loop_stall_fields(live: &Value, out: &mut serde_json::Map<String, Value>) {
    for key in ["loop_stall_last_us", "loop_stall_max_us"] {
        if let Some(v) = live.get(key).filter(|v| v.is_u64()) {
            out.insert(key.into(), v.clone());
        }
    }
}

fn cmd_status(path: &Path, json: bool) -> i32 {
    let (running, live, _err) = ipc::probe_status();
    let unreachable = !running && ipc::any_socket_exists();
    let cfg_res = load_config(path);
    let config_ok = cfg_res.is_ok();
    if json {
        let mut out = serde_json::Map::new();
        out.insert(
            "daemon".into(),
            Value::String(
                if running {
                    "running"
                } else if unreachable {
                    "unreachable"
                } else {
                    "stopped"
                }
                .into(),
            ),
        );
        out.insert(
            "config".into(),
            Value::String(path.display().to_string()),
        );
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        out.insert("timestamp_ms".into(), Value::from(ts));
        out.insert("profiles".into(), Value::Array(Vec::new()));
        match &cfg_res {
            Ok(cfg) => {
                out.insert("active_profile".into(), Value::String(cfg.active_profile.clone()));
                out.insert("use_raw_input".into(), Value::Bool(cfg.use_raw_input));
                let profiles: Vec<Value> = cfg
                    .profiles
                    .iter()
                    .map(|p| {
                        serde_json::json!({
                            "name": p.name,
                            "active": p.name == cfg.active_profile,
                            "device_id": p.device_id,
                            "match_app": p.match_app,
                            "dpi": p.dev_cfg.dpi,
                            "polling_rate": p.dev_cfg.polling_rate,
                            "disable": p.dev_cfg.disable,
                            "mode": mode_summary(p),
                        })
                    })
                    .collect();
                out.insert("profiles".into(), Value::Array(profiles));
            }
            Err(_) => {
                out.insert("config_error".into(), Value::Bool(true));
            }
        }
        let devices = if running {
            live.as_ref()
                .and_then(|v| v.get("devices"))
                .and_then(|d| d.as_array())
                .cloned()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        out.insert("devices".into(), Value::Array(devices));
        if running {
            if let Some(live) = &live {
                copy_loop_stall_fields(live, &mut out);
            }
        }
        let v = Value::Object(out);
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        if !config_ok {
            return 1;
        }
        if unreachable {
            return 3;
        }
        if !running {
            return 2;
        }
        return 0;
    }

    println!(
        "Daemon:  {}",
        if running {
            "running"
        } else if unreachable {
            "unreachable"
        } else {
            "stopped"
        }
    );
    let cfg = match &cfg_res {
        Ok(c) => {
            println!("Config:  {}", path.display());
            println!("Active:  {}", c.active_profile);
            if !c.use_raw_input {
                println!("Raw-input: off (use_raw_input=false — daemon grabs NO devices; the desktop receives raw mouse input)");
            } else {
                println!("Raw-input: on (use_raw_input=true — daemon intercepts devices; per-profile raw 1:1 = set-param <profile> raw true)");
            }
            println!("Profiles ({}):", c.profiles.len());
            for p in &c.profiles {
                print!("  {} {}", if p.name == c.active_profile { "*" } else { " " }, p.name);
                if p.dev_cfg.disable {
                    print!("  [disabled]");
                }
                if !p.device_id.is_empty() {
                    print!("  [device: {}]", p.device_id);
                }
                if !p.match_app.is_empty() {
                    print!("  [app: {}]", p.match_app);
                }
                println!(
                    "  (mode: {}, DPI: {}, poll: {}Hz)",
                    mode_summary(p),
                    p.dev_cfg.dpi,
                    p.dev_cfg.polling_rate
                );
            }
            Some(c)
        }
        Err(e) => {
            println!("Config:  {} (unreadable or missing: {e})", path.display());
            None
        }
    };
    if running {
        if let Some(live) = &live {
            let stall_last = live.get("loop_stall_last_us").and_then(|v| v.as_u64());
            let stall_max = live.get("loop_stall_max_us").and_then(|v| v.as_u64());
            if let (Some(last), Some(max)) = (stall_last, stall_max) {
                println!("\nLoop stall: last {last} µs, max {max} µs since latency reset");
            }
            let devs = live
                .get("devices")
                .and_then(|d| d.as_array())
                .cloned()
                .unwrap_or_default();
            if devs.is_empty() {
                println!("\nDevices: daemon reports none grabbed.");
            } else {
                println!("\nDevices ({}):", devs.len());
                for d in &devs {
                    let name = d.get("name").and_then(|x| x.as_str()).unwrap_or("");
                    let dev_path = d.get("path").and_then(|x| x.as_str()).unwrap_or("");
                    let dev_id = d.get("device_id").and_then(|x| x.as_str()).unwrap_or("");
                    println!("  - {}", if name.is_empty() { "(unnamed)" } else { name });
                    println!("    path       : {dev_path}");
                    println!("    device_id  : {dev_id}");
                    println!(
                        "    config dpi/poll: {} / {} Hz",
                        d.get("dpi").and_then(|x| x.as_i64()).unwrap_or(0),
                        d.get("poll_rate").and_then(|x| x.as_i64()).unwrap_or(0)
                    );
                    let det_dpi = d.get("detected_dpi").and_then(|x| x.as_i64()).unwrap_or(0);
                    let det_poll = d.get("detected_polling_rate").and_then(|x| x.as_i64()).unwrap_or(0);
                    let real_poll = d.get("real_polling_rate").and_then(|x| x.as_i64()).unwrap_or(0);
                    if det_poll > 0 || real_poll > 0 {
                        println!("    detected   : {det_dpi} dpi / {det_poll} Hz    live: {real_poll} Hz");
                    }
                    let battery = d.get("detected_battery").and_then(|x| x.as_i64()).unwrap_or(-1);
                    if (0..=100).contains(&battery) {
                        println!("    battery    : {battery}%{}", if battery <= 20 { " (LOW)" } else { "" });
                    }
                    if let Some(prof) = d.get("profile").and_then(|x| x.as_str()) {
                        if !prof.is_empty() {
                            println!("    profile    : {prof}");
                        }
                    }
                    let emit_transient = d
                        .get("emit_transient_errors")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    let emit_dropped = d
                        .get("emit_dropped_reports")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    let emit_pending = d
                        .get("emit_pending_bytes")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    if emit_transient > 0 || emit_dropped > 0 || emit_pending > 0 {
                        println!(
                            "    emit       : transient={emit_transient}, dropped={emit_dropped}, pending={emit_pending} B"
                        );
                    }
                    let samples = d.get("lat_samples").and_then(|x| x.as_u64()).unwrap_or(0);
                    if samples > 0 {
                        println!(
                            "    latency    : {samples} samples, p50 {:.1} µs, p95 {:.1} µs, max {:.1} µs",
                            d.get("lat_p50_us").and_then(|x| x.as_f64()).unwrap_or(0.0),
                            d.get("lat_p95_us").and_then(|x| x.as_f64()).unwrap_or(0.0),
                            d.get("lat_max_us").and_then(|x| x.as_f64()).unwrap_or(0.0)
                        );
                    }
                }
            }
            println!("\nTip: rawaccel-cli-rust latency  → show/reset latency stats");
        }
        let _ = cfg;
    }
    if !config_ok {
        return 1;
    }
    if unreachable {
        return 3;
    }
    if !running {
        return 2;
    }
    0
}

fn cmd_monitor(args: &[String]) -> i32 {
    let mut interval_ms: u64 = 500;
    if let Some(a) = args.get(1) {
        match a.parse::<i64>() {
            Ok(v) if (1..=60000).contains(&v) => interval_ms = v as u64,
            _ => {
                eprintln!("Monitor interval must be 1-60000 ms: {a}");
                return 1;
            }
        }
    }
    STOP_FLAG.store(false, Ordering::SeqCst);
    unsafe {
        libc::signal(libc::SIGINT, on_sigint as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_sigint as *const () as libc::sighandler_t);
    }
    let tty = unsafe { libc::isatty(libc::STDOUT_FILENO) == 1 };
    if !tty {
        println!("timestamp_ms\tdevice\tprofile\tin_ips\tout_ips\tgain\tp50_us\tp95_us\treal_poll_hz\tbattery");
    }
    let mut last_err = String::new();
    while !STOP_FLAG.load(Ordering::SeqCst) {
        let started = Instant::now();
        let (running, live, err) = ipc::probe_status();
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let mut write_failed = false;
        let wr = |out: &mut std::io::StdoutLock, s: &str| -> bool {
            out.write_all(s.as_bytes()).is_ok() && out.write_all(b"\n").is_ok()
        };
        if !running {
            if tty {
                write_failed |= !wr(&mut out, &format!("\x1b[2J\x1b[HDaemon unreachable: {err}"));
            } else if last_err != err {
                eprintln!("daemon unreachable: {err}");
                last_err = err;
            }
        } else {
            last_err.clear();
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let devs = live
                .as_ref()
                .and_then(|v| v.get("devices"))
                .and_then(|d| d.as_array())
                .cloned()
                .unwrap_or_default();
            if tty {
                write_failed |= !wr(
                    &mut out,
                    &format!("\x1b[2J\x1b[Hrawaccel monitor — {} device(s) — Ctrl-C to quit", devs.len()),
                );
                write_failed |= !wr(
                    &mut out,
                    &format!(
                        "{:<24} {:<12} {:>9} {:>9} {:>7} {:>8} {:>8} {:>6} {:>5}",
                        "device", "profile", "in_ips", "out_ips", "gain", "p50_us", "p95_us", "poll", "batt"
                    ),
                );
            }
            for d in &devs {
                let name = d.get("name").and_then(|x| x.as_str()).unwrap_or("?");
                let prof = d.get("profile").and_then(|x| x.as_str()).unwrap_or("");
                let in_ips = d.get("telem_in_ips").and_then(|x| x.as_f64());
                let out_ips = d.get("telem_out_ips").and_then(|x| x.as_f64());
                let gain = d.get("telem_gain").and_then(|x| x.as_f64());
                let p50 = d.get("lat_p50_us").and_then(|x| x.as_f64());
                let p95 = d.get("lat_p95_us").and_then(|x| x.as_f64());
                let poll = d.get("real_polling_rate").and_then(|x| x.as_u64()).unwrap_or(0);
                let batt = d.get("detected_battery").and_then(|x| x.as_i64()).unwrap_or(-1);
                let fmt_opt = |v: Option<f64>| v.map(|x| format!("{x:.1}")).unwrap_or_else(|| "-".into());
                let batt_s = if (0..=100).contains(&batt) {
                    format!("{batt}%")
                } else {
                    "-".into()
                };
                let raw_mark = if d.get("raw_passthrough").and_then(|x| x.as_bool()).unwrap_or(false) {
                    "raw"
                } else {
                    prof
                };
                if tty {
                    write_failed |= !wr(
                        &mut out,
                        &format!(
                            "{:<24} {:<12} {:>9} {:>9} {:>7} {:>8} {:>8} {:>6} {:>5}",
                            name, raw_mark, fmt_opt(in_ips), fmt_opt(out_ips), fmt_opt(gain), fmt_opt(p50), fmt_opt(p95), poll, batt_s
                        ),
                    );
                } else {
                    write_failed |= !wr(
                        &mut out,
                        &format!(
                            "{ts}\t{name}\t{raw_mark}\t{}\t{}\t{}\t{}\t{}\t{poll}\t{batt_s}",
                            fmt_opt(in_ips), fmt_opt(out_ips), fmt_opt(gain), fmt_opt(p50), fmt_opt(p95)
                        ),
                    );
                }
            }
            if devs.is_empty() && tty {
                write_failed |= !wr(&mut out, "(no devices grabbed)");
            }
        }
        let _ = out.flush();
        if write_failed {
            return 0; // broken pipe / consumer closed (e.g. `monitor | head`)
        }
        // Deadline-loop sleep (EINTR-safe) so a signal never truncates the interval.
        let deadline = started + Duration::from_millis(interval_ms);
        while !STOP_FLAG.load(Ordering::SeqCst) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let rem = deadline - now;
            std::thread::sleep(rem.min(Duration::from_millis(50)));
        }
    }
    0
}

// ── HID++ / receivers ─────────────────────────────────────────────────────

fn local_hidraw_scan() -> Vec<Value> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/hidraw") else {
        return out;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(|s| s.to_string()))
        .collect();
    names.sort();
    for name in names {
        let uevent = std::fs::read_to_string(format!("/sys/class/hidraw/{name}/device/uevent"))
            .unwrap_or_default();
        let mut vid: u16 = 0;
        let mut pid: u16 = 0;
        for line in uevent.lines() {
            if let Some(rest) = line.strip_prefix("HID_ID=") {
                let parts: Vec<&str> = rest.split(':').collect();
                if parts.len() == 3 {
                    vid = u16::from_str_radix(parts[1], 16).unwrap_or(0);
                    pid = u16::from_str_radix(parts[2], 16).unwrap_or(0);
                }
            }
        }
        if vid != 0x046d {
            continue;
        }
        out.push(serde_json::json!({
            "path": format!("/dev/{name}"),
            "sysfs_name": name,
            "vendor": vid,
            "product": pid,
            "connected": false,
        }));
    }
    out
}

fn cmd_hidpp(json: bool) -> i32 {
    let (arr, from_daemon) = match ipc::query("hidpp-info") {
        Ok(resp) => match serde_json::from_str::<Value>(&resp) {
            Ok(v) => (v.as_array().cloned().unwrap_or_default(), true),
            Err(e) => {
                eprintln!("invalid hidpp-info response: {e}");
                return 1;
            }
        },
        Err(_) => {
            eprintln!("warning: daemon unreachable — showing basic local hidraw scan only");
            (local_hidraw_scan(), false)
        }
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&Value::Array(arr)).unwrap_or_default());
        return 0;
    }
    if arr.is_empty() {
        println!("No Logitech HID++ devices found.");
        return 0;
    }
    for d in &arr {
        let path = d.get("path").and_then(|x| x.as_str()).unwrap_or("?");
        if let Some(err) = d.get("error").and_then(|x| x.as_str()) {
            println!("{path}: error: {err}");
            continue;
        }
        let vid = d.get("vendor").and_then(|x| x.as_u64()).unwrap_or(0);
        let pid = d.get("product").and_then(|x| x.as_u64()).unwrap_or(0);
        println!("{path} ({vid:04x}:{pid:04x})");
        if from_daemon && d.get("connected").and_then(|x| x.as_bool()).unwrap_or(false) {
            let name = d.get("friendly_name").and_then(|x| x.as_str()).filter(|s| !s.is_empty())
                .or_else(|| d.get("name").and_then(|x| x.as_str()))
                .unwrap_or("(unknown)");
            println!("  Name: {name}");
            if let Some(serial) = d.get("serial").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
                println!("  Serial: {serial}");
            }
            if let Some(fw) = d.get("firmware_name").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
                let maj = d.get("firmware_major").and_then(|x| x.as_u64()).unwrap_or(0);
                let min = d.get("firmware_minor").and_then(|x| x.as_u64()).unwrap_or(0);
                let build = d.get("firmware_build").and_then(|x| x.as_u64()).unwrap_or(0);
                println!("  Firmware: {fw} {maj}.{min}.{build}");
            }
            if let Some(dpi) = d.get("dpi").and_then(|x| x.get("current")).and_then(|x| x.as_u64()) {
                println!("  DPI: {dpi}");
            }
            if let Some(lod) = d.get("dpi").and_then(|x| x.get("lift_off_distance_name")).and_then(|x| x.as_str()) {
                println!("  Lift-off distance: {lod}");
            }
            if let Some(hz) = d.get("report_rate").and_then(|x| x.get("hz")).and_then(|x| x.as_u64()) {
                println!("  Report rate: {hz} Hz");
            }
            if let Some(level) = d.get("battery").and_then(|x| x.get("level")).and_then(|x| x.as_u64()) {
                let status = d.get("battery").and_then(|x| x.get("status")).and_then(|x| x.as_str()).unwrap_or("");
                println!("  Battery: {level}% {status}");
            }
            if let Some(feats) = d.get("features").and_then(|x| x.as_array()) {
                println!("  Features: {}", feats.len());
            }
            if let Some(slots) = d.get("pairing_slots").and_then(|x| x.as_array()) {
                for s in slots {
                    if s.get("occupied").and_then(|x| x.as_bool()).unwrap_or(false) {
                        println!(
                            "  Slot {}: pid={:04x} serial={} name={}",
                            s.get("slot").and_then(|x| x.as_u64()).unwrap_or(0),
                            s.get("pid").and_then(|x| x.as_u64()).unwrap_or(0),
                            s.get("serial").and_then(|x| x.as_str()).unwrap_or(""),
                            s.get("name").and_then(|x| x.as_str()).unwrap_or("")
                        );
                    }
                }
            }
        }
    }
    0
}

fn cmd_receivers(json: bool) -> i32 {
    if let Ok(resp) = ipc::query("receivers") {
        if let Ok(v) = serde_json::from_str::<Value>(&resp) {
            if json {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                return 0;
            }
            let arr = v.as_array().cloned().unwrap_or_default();
            if arr.is_empty() {
                println!("No Logitech USB receivers found.");
                return 0;
            }
            for r in &arr {
                println!(
                    "{} ({:04x}:{:04x})",
                    r.get("name").and_then(|x| x.as_str()).unwrap_or(""),
                    r.get("vendor").and_then(|x| x.as_u64()).unwrap_or(0),
                    r.get("product").and_then(|x| x.as_u64()).unwrap_or(0)
                );
                println!(
                    "  Slots: {} | Path: {}",
                    r.get("max_paired_devices").and_then(|x| x.as_i64()).unwrap_or(0),
                    r.get("path").and_then(|x| x.as_str()).unwrap_or("")
                );
                if let Some(slots) = r.get("slots").and_then(|x| x.as_array()) {
                    for s in slots {
                        if s.get("occupied").and_then(|x| x.as_bool()).unwrap_or(false) {
                            println!(
                                "    Slot {}: pid={:04x} serial={} name={}",
                                s.get("slot").and_then(|x| x.as_u64()).unwrap_or(0),
                                s.get("pid").and_then(|x| x.as_u64()).unwrap_or(0),
                                s.get("serial").and_then(|x| x.as_str()).unwrap_or(""),
                                s.get("name").and_then(|x| x.as_str()).unwrap_or("")
                            );
                        }
                    }
                }
            }
            return 0;
        }
    }
    // Local fallback (no daemon): sysfs discovery only.
    let receivers = logitech::discover_logitech_receivers("/sys/class/hidraw");
    if json {
        let arr: Vec<Value> = receivers
            .iter()
            .map(|r| {
                serde_json::json!({
                    "sysfs_path": r.sysfs_path,
                    "product": r.product,
                    "vendor_id": r.vendor_id,
                    "product_id": r.product_id,
                    "kind": logitech::logitech_receiver_kind_name(r.kind),
                    "max_paired_devices": r.max_paired_devices,
                    "hidpp_supported": r.hidpp_supported,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&Value::Array(arr)).unwrap_or_default());
        return 0;
    }
    if receivers.is_empty() {
        println!("No Logitech USB receivers found.");
        return 0;
    }
    for r in &receivers {
        println!(
            "{} ({:04x}:{:04x})",
            r.product, r.vendor_id, r.product_id
        );
        println!(
            "  Type: {} | Pairing slots: {} | HID++: {}",
            logitech::logitech_receiver_kind_name(r.kind),
            r.max_paired_devices,
            if r.hidpp_supported { "supported" } else { "not supported" }
        );
        println!("  Path: {}", r.sysfs_path);
    }
    0
}

fn parse_target_arg(args: &[String], idx: usize) -> Result<Option<u8>, String> {
    if args.len() <= idx {
        return Ok(None);
    }
    let v: u32 = args[idx]
        .parse()
        .map_err(|_| "Device index must be an integer from 0 to 255.".to_string())?;
    if v > 255 {
        return Err("Device index must be an integer from 0 to 255.".into());
    }
    Ok(Some(v as u8))
}

fn hidpp_ipc_result(resp: &str, ok_json: Value, ok_msg: &str, fail_msg: &str, json: bool) -> i32 {
    if resp.trim() == "ok" || ipc::response_ok(resp) {
        if json {
            println!("{}", ok_json);
        } else {
            println!("{ok_msg}");
        }
        0
    } else {
        if json {
            println!("{}", serde_json::json!({"ok": false, "error": resp.trim()}));
        } else if resp.trim() == "error: not supported" {
            eprintln!("{fail_msg}");
        } else {
            eprintln!("{}", resp.trim());
        }
        1
    }
}

fn cmd_hidpp_set_dpi(args: &[String], json: bool) -> i32 {
    let Ok(dpi) = args[2].parse::<u32>() else {
        eprintln!("DPI must be an integer from 100 to 32000.");
        return 1;
    };
    if !(100..=32000).contains(&dpi) {
        eprintln!("DPI must be an integer from 100 to 32000.");
        return 1;
    }
    let target = match parse_target_arg(args, 3) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut cmd = format!("hidpp-set-dpi {} {}", args[1], dpi);
    if let Some(t) = target {
        cmd.push_str(&format!(" {t}"));
    }
    match ipc::query(&cmd) {
        Ok(resp) => hidpp_ipc_result(
            &resp,
            serde_json::json!({"ok": true, "dpi": dpi}),
            &format!("DPI set to {dpi}."),
            "DPI was rejected by the device.",
            json,
        ),
        Err(e) => {
            eprintln!("Unable to reach the daemon to set HID++ DPI: {e}");
            1
        }
    }
}

fn cmd_hidpp_set_rate(args: &[String], json: bool) -> i32 {
    let Ok(hz) = args[2].parse::<u32>() else {
        eprintln!("Polling rate must be one of: 125, 250, 500, 1000, 2000, 4000, 8000 Hz.");
        return 1;
    };
    if !matches!(hz, 125 | 250 | 500 | 1000 | 2000 | 4000 | 8000) {
        eprintln!("Polling rate must be one of: 125, 250, 500, 1000, 2000, 4000, 8000 Hz.");
        return 1;
    }
    let target = match parse_target_arg(args, 3) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut cmd = format!("hidpp-set-rate {} {}", args[1], hz);
    if let Some(t) = target {
        cmd.push_str(&format!(" {t}"));
    }
    match ipc::query(&cmd) {
        Ok(resp) => hidpp_ipc_result(
            &resp,
            serde_json::json!({"ok": true, "polling_rate_hz": hz}),
            &format!("Polling rate set to {hz} Hz."),
            "Polling rate is not supported by this device.",
            json,
        ),
        Err(e) => {
            eprintln!("Unable to reach the daemon to set HID++ polling rate: {e}");
            1
        }
    }
}

fn cmd_hidpp_set_lod(args: &[String], json: bool) -> i32 {
    let Some(dist) = logitech::HidppLiftOffDistance::parse(&args[2]) else {
        eprintln!("Lift-off distance must be low, medium, or high.");
        return 1;
    };
    let target = match parse_target_arg(args, 3) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut cmd = format!("hidpp-set-lod {} {}", args[1], dist.as_str());
    if let Some(t) = target {
        cmd.push_str(&format!(" {t}"));
    }
    match ipc::query(&cmd) {
        Ok(resp) => hidpp_ipc_result(
            &resp,
            serde_json::json!({"ok": true, "lift_off_distance": dist.as_str()}),
            &format!("Lift-off distance set to {}.", dist.as_str()),
            "Lift-off distance is not supported by this device.",
            json,
        ),
        Err(e) => {
            eprintln!("Unable to reach the daemon to set HID++ lift-off distance: {e}");
            1
        }
    }
}

fn cmd_set_config(file: &str, json: bool) -> i32 {
    let content = if file == "-" {
        use std::io::Read;
        let mut s = String::new();
        match std::io::stdin().read_to_string(&mut s) {
            Ok(_) => s,
            Err(e) => {
                eprintln!("failed to read stdin: {e}");
                return 1;
            }
        }
    } else {
        use std::io::Read;
        let mut f = match std::fs::File::open(file) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("Cannot open: {file}: {e}");
                return 1;
            }
        };
        let mut s = String::new();
        if let Err(e) = f.read_to_string(&mut s) {
            eprintln!("Cannot read {file}: {e}");
            return 1;
        }
        s
    };
    if content.len() > 1024 * 1024 {
        eprintln!("Config payload is larger than 1MB");
        return 1;
    }
    let errors = match validate_config_json(&content) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("Invalid config JSON: {e}");
            return 1;
        }
    };
    if !errors.is_empty() {
        for e in &errors {
            eprintln!("  ERROR: {e}");
        }
        return 1;
    }
    match ipc::push_config(&content) {
        Ok(resp) => {
            if ipc::response_ok(&resp) {
                if json {
                    println!("{}", serde_json::json!({"ok": true, "message": "config saved and applied"}));
                } else {
                    println!("Config applied to the daemon.");
                }
                0
            } else {
                if json {
                    println!("{}", serde_json::json!({"ok": false, "error": resp.trim()}));
                } else {
                    eprintln!("Daemon rejected config: {}", resp.trim());
                }
                1
            }
        }
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({"ok": false, "error": e.to_string()}));
            } else {
                eprintln!("Daemon unreachable: {e}");
            }
            1
        }
    }
}

fn cmd_set_active_app(app: &str, json: bool) -> i32 {
    let arg = if app.trim().is_empty() || app == "none" {
        "none"
    } else {
        app
    };
    match ipc::query(&format!("set_active_app {arg}")) {
        Ok(resp) => {
            if ipc::response_ok(&resp) {
                if json {
                    println!("{}", serde_json::json!({"ok": true, "app": arg}));
                } else {
                    println!("Active app set to: {arg}");
                }
                0
            } else {
                if json {
                    println!("{}", serde_json::json!({"ok": false, "error": resp.trim()}));
                } else {
                    eprintln!("{}", resp.trim());
                }
                1
            }
        }
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({"ok": false, "error": e.to_string()}));
            } else {
                eprintln!("Daemon unreachable: {e}");
            }
            1
        }
    }
}

fn cmd_set_active_profile(name: &str, json: bool) -> i32 {
    match ipc::query(&format!("set_active_profile {name}")) {
        Ok(resp) => {
            if ipc::response_ok(&resp) {
                if json {
                    println!("{}", serde_json::json!({"ok": true, "profile": name}));
                } else {
                    println!("Active profile set to: {name}");
                }
                0
            } else {
                if json {
                    println!("{}", serde_json::json!({"ok": false, "error": resp.trim()}));
                } else {
                    eprintln!("{}", resp.trim());
                }
                1
            }
        }
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({"ok": false, "error": e.to_string()}));
            } else {
                eprintln!("Daemon unreachable: {e}");
            }
            1
        }
    }
}

// ── Legacy daemon-* aliases ────────────────────────────────────────────────

fn legacy_simple_ipc(cmd: &str, json: bool) -> i32 {
    match ipc::query(cmd) {
        Ok(resp) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"ok": true, "response": resp.trim()})
                );
            } else {
                println!("{}", resp.trim());
            }
            0
        }
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({"ok": false, "error": e.to_string()}));
            } else {
                eprintln!("failed to connect daemon socket ({e})");
            }
            1
        }
    }
}

fn legacy_ipc(cmd: &str) -> i32 {
    match ipc::query(cmd) {
        Ok(resp) => {
            println!("{}", resp.trim());
            if resp.trim().starts_with("error") {
                1
            } else {
                0
            }
        }
        Err(e) => {
            eprintln!("failed to connect daemon socket ({e})");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_file(name: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("rawaccel-cli-rust-test-{}-{stamp}-{name}", std::process::id()))
    }

    #[test]
    fn split_payload_accepts_all_four_import_formats() {
        let single = r#"{"name":"solo","prof":{"name":"solo"}}"#;
        let (frags, wrapper) = split_profile_payload(single, "").unwrap();
        assert_eq!(frags.len(), 1);
        assert!(wrapper.is_none());

        let wrapped = r#"{"version":"1.0.0","use_raw_input":true,"profiles":[{"name":"a"},{"name":"b"}]}"#;
        let (frags, wrapper) = split_profile_payload(wrapped, "").unwrap();
        assert_eq!(frags.len(), 2);
        assert!(wrapper.is_some());

        let arr = r#"[{"name":"a"},{"name":"b"}]"#;
        let (frags, wrapper) = split_profile_payload(arr, "").unwrap();
        assert_eq!(frags.len(), 2);
        assert!(wrapper.is_none());

        let stream = "{\"name\":\"a\"}\n\n{\"name\":\"b\"}\n";
        let (frags, _) = split_profile_payload(stream, "").unwrap();
        assert_eq!(frags.len(), 2);
        assert!(frags[0].contains("\"a\""));
        assert!(frags[1].contains("\"b\""));

        assert!(split_profile_payload("[1,2]", "").is_err());
        assert!(split_profile_payload("{\"profiles\":{}}", "").is_err());
        assert!(split_profile_payload("not json", "").is_err());
    }

    #[test]
    fn parse_fragment_rejects_empty_name_and_oversized_lut() {
        let ok = r#"{"name":"p1","prof":{"name":"p1"}}"#;
        assert_eq!(parse_profile_fragment(ok).unwrap().name, "p1");

        // Empty top-level name falls back to prof.name; only when both are
        // empty is the import rejected.
        assert_eq!(parse_profile_fragment(r#"{"prof":{"name":"p"}}"#).unwrap().name, "p");
        let no_name = r#"{"name":"","prof":{"name":""}}"#;
        assert!(parse_profile_fragment(no_name).is_err());

        let long_name = format!(
            "{{\"name\":\"{}\",\"prof\":{{\"name\":\"x\"}}}}",
            "a".repeat(MAX_NAME_LEN + 1)
        );
        assert!(parse_profile_fragment(&long_name).is_err());

        let mut data = vec![0.0f64; (LUT_POINTS_CAPACITY + 1) * 2];
        data[0] = 0.0;
        let lut = serde_json::json!({
            "name": "lut",
            "prof": {"name": "lut", "accel_x": {"data": data}, "accel_y": {"data": []}}
        });
        let err = parse_profile_fragment(&lut.to_string()).unwrap_err();
        assert!(err.contains("LUT"), "unexpected error: {err}");
    }

    #[test]
    fn import_gate_adds_profiles_once_and_preserves_existing() {
        let path = tmp_file("import.json");
        let mut cfg = AppConfig::default();
        cfg.profiles = vec![DeviceProfile { name: "keep".into(), ..DeviceProfile::default() }];
        cfg.active_profile = "keep".into();
        save_config(&cfg, &path).unwrap();

        let mut cfg = load_config(&path).unwrap();
        let import_path = tmp_file("incoming.jsonl");
        let p1 = serde_json::json!({"name": "imp1", "prof": {"name": "imp1"}, "match_app": "cs2", "device_id": "usb:1:2:x"});
        let p2 = serde_json::json!({"name": "imp2", "prof": {"name": "imp2"}});
        let payload = format!("{}\n{}\n", p1, p2);
        std::fs::write(&import_path, &payload).unwrap();

        // Apply the same gates cmd_import uses without touching daemon IPC.
        let (frags, _) = split_profile_payload(&payload, "").unwrap();
        assert_eq!(frags.len(), 2);
        for fr in &frags {
            let dp = parse_profile_fragment(fr).unwrap();
            assert!(!cfg.profiles.iter().any(|p| p.name == dp.name));
            cfg.profiles.push(dp);
        }
        save_config(&cfg, &path).unwrap();

        let reloaded = load_config(&path).unwrap();
        assert_eq!(reloaded.profiles.len(), 3);
        assert_eq!(reloaded.profiles[0].name, "keep");
        assert_eq!(reloaded.profiles[1].name, "imp1");
        assert_eq!(reloaded.profiles[1].match_app, "cs2");
        assert_eq!(reloaded.profiles[1].device_id, "usb:1:2:x");
        assert_eq!(reloaded.profiles[2].name, "imp2");

        std::fs::remove_file(&path).ok();
        std::fs::remove_file(&import_path).ok();
    }

    #[test]
    fn import_rejects_duplicate_names() {
        let mut cfg = AppConfig::default();
        cfg.profiles = vec![DeviceProfile { name: "same".into(), ..DeviceProfile::default() }];
        let payload = r#"[{"name":"same","prof":{"name":"same"}}]"#;
        let (frags, _) = split_profile_payload(payload, "").unwrap();
        let dp = parse_profile_fragment(&frags[0]).unwrap();
        assert!(cfg.profiles.iter().any(|p| p.name == dp.name));
    }

    #[test]
    fn status_json_forwards_loop_stall_diagnostics() {
        let live = serde_json::json!({
            "loop_stall_last_us": 37,
            "loop_stall_max_us": 912,
            "devices": []
        });
        let mut out = serde_json::Map::new();
        copy_loop_stall_fields(&live, &mut out);
        assert_eq!(out.get("loop_stall_last_us").and_then(Value::as_u64), Some(37));
        assert_eq!(out.get("loop_stall_max_us").and_then(Value::as_u64), Some(912));

        // Missing, negative or non-numeric diagnostics are ignored.
        let bad = serde_json::json!({
            "loop_stall_last_us": "37",
            "loop_stall_max_us": -1
        });
        let mut out = serde_json::Map::new();
        copy_loop_stall_fields(&bad, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn runtime_probe_helpers_recognize_ok_and_rejected() {
        assert!(ipc::response_ok("ok\n"));
        assert!(ipc::response_ok("{\"ok\":true}"));
        assert!(!ipc::response_ok("{\"ok\":false,\"error\":\"bad\"}"));
        assert!(ipc::response_rejected("{\"ok\":false,\"error\":\"bad\"}"));
        assert!(ipc::response_rejected("error: nope"));
        assert!(!ipc::response_rejected("ok"));
    }
}
