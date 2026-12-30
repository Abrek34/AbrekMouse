use anyhow::{Context, Result};
use rawaccel_core::accel::Modifier;
use rawaccel_core::config::{find_config_path, load_config, AppConfig, DeviceProfile};
use rawaccel_core::math::Vec2d;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[cfg(target_os = "linux")]
mod hidpp_transport;

#[derive(Clone)]
struct Shared {
    config_path: PathBuf,
    cfg: AppConfig,
    active: DeviceProfile,
    mtime: Option<std::time::SystemTime>,
    dirty: bool,
    grabbed_devices: Vec<String>,
}

fn load_shared(config_path: PathBuf) -> Result<Shared> {
    let mtime = std::fs::metadata(&config_path).and_then(|m| m.modified()).ok();
    let cfg = load_config(&config_path).with_context(|| format!("failed to load config: {}", config_path.display()))?;
    let active = cfg.active_profile().cloned().context("no active profile")?;
    Ok(Shared { config_path, cfg, active, mtime, dirty: false, grabbed_devices: Vec::new() })
}

fn main() -> Result<()> {
    let config_path = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(find_config_path);
    let shared = Arc::new(Mutex::new(load_shared(config_path.clone())?));
    {
        let s = shared.lock().unwrap();
        println!("rawaccel-daemon (rust port) starting");
        println!("config: {}", s.config_path.display());
        println!("active profile: {}", s.active.name);
    }

    #[cfg(target_os = "linux")]
    {
        start_ipc_server(shared.clone())?;
        return run_linux(shared);
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _s = shared.lock().unwrap();
        println!("Linux evdev/uinput daemon is only supported on Linux.");
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn socket_path() -> PathBuf {
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
        PathBuf::from(rt).join("rawaccel-rust.sock")
    } else {
        PathBuf::from("/tmp/rawaccel-rust.sock")
    }
}

#[cfg(target_os = "linux")]
fn start_ipc_server(shared: Arc<Mutex<Shared>>) -> Result<()> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666));
    println!("ipc socket: {}", path.display());
    std::thread::spawn(move || {
        let mut last_err_log = std::time::Instant::now() - std::time::Duration::from_secs(60);
        loop {
            let (mut stream, _) = match listener.accept() {
                Ok(v) => v,
                Err(e) => {
                    if last_err_log.elapsed() >= std::time::Duration::from_secs(5) {
                        eprintln!("ipc accept error: {e}");
                        last_err_log = std::time::Instant::now();
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    continue;
                }
            };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
            let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(500)));
            let shared2 = shared.clone();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let mut reader = BufReader::new(match stream.try_clone() { Ok(s) => s, Err(_) => return });
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() { return; }
            let cmd = line.trim().to_string();
            let resp = match cmd.as_str() {
                "ping" => "pong\n".to_string(),
                "reload" => {
                    let mut s = shared2.lock().unwrap();
                    let p = s.config_path.clone();
                    match load_shared(p) {
                        Ok(mut ns) => {
                            ns.grabbed_devices = s.grabbed_devices.clone();
                            ns.dirty = true;
                            *s = ns;
                            "ok\n".to_string()
                        }
                        Err(e) => format!("error: {e}\n"),
                    }
                }
                "get" => {
                    let s = shared2.lock().unwrap();
                    match serde_json::to_string(&s.active.prof) {
                        Ok(j) => j + "\n",
                        Err(e) => format!("error: {e}\n"),
                    }
                }
                "active" => {
                    let s = shared2.lock().unwrap();
                    format!("{}\n", s.active.name)
                }
                "devices" => {
                    let s = shared2.lock().unwrap();
                    if s.grabbed_devices.is_empty() { "none\n".to_string() }
                    else { s.grabbed_devices.join("\n") + "\n" }
                }
                "hidraw" => {
                    let devs = crate::hidpp_transport::scan_logitech_hidraw();
                    if devs.is_empty() { "none\n".to_string() }
                    else {
                        let mut out = String::new();
                        for (p, info) in devs {
                            out.push_str(&format!(
                                "{} vendor={:04x} product={:04x} name={}\n",
                                p,
                                info.vendor as u16,
                                info.product as u16,
                                crate::hidpp_transport::hidraw_name(&p)
                            ));
                        }
                        out
                    }
                }
                "hidpp-status" => {
                    let devs = crate::hidpp_transport::scan_logitech_hidraw();
                    if devs.is_empty() { "none\n".to_string() }
                    else {
                        let mut out = String::new();
                        for (p, _) in devs {
                            match crate::hidpp_transport::query_basic_status(&p) {
                                Ok(st) => {
                                    out.push_str(&format!(
                                        "path={} name={} dev_index={} dpi={:?} rate_ms={:?} rate_hz={:?} rate_supported_hz={:?} dpi_list={:?}\n",
                                        st.path,
                                        crate::hidpp_transport::hidraw_name(&st.path),
                                        st.device_index,
                                        st.dpi,
                                        st.report_rate_ms,
                                        st.report_rate_hz,
                                        st.report_rate_supported_hz,
                                        st.dpi_list
                                    ));
                                }
                                Err(e) => { out.push_str(&format!("path={} error={}\n", p, e)); }
                            }
                        }
                        out
                    }
                }
                c if c.starts_with("set-dpi ") => {
                    let parts: Vec<&str> = c.split_whitespace().collect();
                    if parts.len() != 3 { "error: usage set-dpi <hidraw_path> <dpi>\n".to_string() }
                    else if let Ok(dpi) = parts[2].parse::<u16>() {
                        match crate::hidpp_transport::set_dpi_any(parts[1], dpi) { Ok(true)=>"ok\n".to_string(), Ok(false)=>"error: not supported\n".to_string(), Err(e)=>format!("error: {e}\n") }
                    } else { "error: invalid dpi\n".to_string() }
                }
                c if c.starts_with("set-rate-hz ") => {
                    let parts: Vec<&str> = c.split_whitespace().collect();
                    if parts.len() != 3 { "error: usage set-rate-hz <hidraw_path> <hz>\n".to_string() }
                    else if let Ok(hz) = parts[2].parse::<u32>() {
                        match crate::hidpp_transport::set_report_rate_hz_any(parts[1], hz) { Ok(true)=>"ok\n".to_string(), Ok(false)=>"error: not supported\n".to_string(), Err(e)=>format!("error: {e}\n") }
                    } else { "error: invalid hz\n".to_string() }
                }
                c if c.starts_with("set-rate ") => {
                    let parts: Vec<&str> = c.split_whitespace().collect();
                    if parts.len() != 3 { "error: usage set-rate <hidraw_path> <ms>\n".to_string() }
                    else if let Ok(ms) = parts[2].parse::<u8>() {
                        match crate::hidpp_transport::set_report_rate_ms_any(parts[1], ms) { Ok(true)=>"ok\n".to_string(), Ok(false)=>"error: not supported\n".to_string(), Err(e)=>format!("error: {e}\n") }
                    } else { "error: invalid ms\n".to_string() }
                }
                c if c.starts_with("battery ") => {
                    let parts: Vec<&str> = c.split_whitespace().collect();
                    if parts.len() != 2 { "error: usage battery <hidraw_path>\n".to_string() }
                    else {
                        match crate::hidpp_transport::query_battery_any(parts[1]) {
                            Ok(Some((level,status))) => format!("level={} status={}\n", level, status),
                            Ok(None) => "none\n".to_string(),
                            Err(e) => format!("error: {e}\n"),
                        }
                    }
                }
                _ => "error: unknown command\n".to_string(),
            };
            let _ = stream.write_all(resp.as_bytes());
            }));
        }
    });
    Ok(())
}

#[cfg(target_os = "linux")]
fn sysfs_input_attr(event_path: &std::path::Path, attr: &str) -> Option<String> {
    let name = event_path.file_name()?.to_str()?;
    let p = std::path::PathBuf::from(format!("/sys/class/input/{}/device/{}", name, attr));
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(target_os = "linux")]
fn scan_mouse_devices() -> Vec<(String, evdev::Device)> {
    scan_mouse_devices_filtered(&std::collections::HashSet::new())
}

#[cfg(target_os = "linux")]
fn scan_mouse_devices_filtered(skip_paths: &std::collections::HashSet<String>) -> Vec<(String, evdev::Device)> {
    use evdev::{Device, RelativeAxisType, Key};
    struct Cand { label: String, key: String, name: String, score: i32, dev: Device }
    let mut cands: Vec<Cand> = Vec::new();
    let Ok(rd) = std::fs::read_dir("/dev/input") else { return Vec::new(); };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.file_name().and_then(|s| s.to_str()).map(|s| s.starts_with("event")).unwrap_or(false) {
            continue;
        }
        if skip_paths.contains(&path.display().to_string()) { continue; }
        if let Ok(dev) = Device::open(&path) {
            let supported = dev.supported_relative_axes();
            let has_rel = supported.map(|a| a.contains(RelativeAxisType::REL_X) && a.contains(RelativeAxisType::REL_Y)).unwrap_or(false);
            if !has_rel { continue; }
            let name = dev.name().unwrap_or("?").to_string();
            if name.contains("RawAccel Virtual Mouse") { continue; }
            let keys = dev.supported_keys();
            let has_btn_left = keys.map(|k| k.contains(Key::BTN_LEFT)).unwrap_or(false);
            let has_mouse_btn = keys.map(|k| k.contains(Key::BTN_LEFT) || k.contains(Key::BTN_RIGHT) || k.contains(Key::BTN_MIDDLE)).unwrap_or(false);
            let key_count = keys.map(|k| k.iter().count()).unwrap_or(0);
            // Skip keyboard-like devices that also expose relative axes unexpectedly
            if !has_mouse_btn && key_count > 20 { continue; }
            let phys = sysfs_input_attr(&path, "phys").unwrap_or_else(|| format!("nophys:{}", path.display()));
            let uniq = sysfs_input_attr(&path, "uniq").unwrap_or_default();
            let key = if uniq.is_empty() { phys.clone() } else { format!("{}|{}", phys, uniq) };
            let mut score = 0i32;
            if has_btn_left { score += 100; }
            if has_mouse_btn { score += 20; }
            let lname = name.to_lowercase();
            if lname.contains("mouse") { score += 50; }
            if lname.contains("keyboard") { score -= 50; }
            if lname.contains("touchpad") { score -= 20; }
            let label = format!("{} ({}) [{}]", path.display(), name, key);
            cands.push(Cand { label, key, name, score, dev });
        }
    }

    // Dedupe by phys/uniq: keep highest-score candidate per physical device.
    cands.sort_by(|a,b| b.score.cmp(&a.score).then(a.label.cmp(&b.label)));
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut devices: Vec<(String, Device)> = Vec::new();
    for mut c in cands {
        if !seen.insert(c.key.clone()) {
            eprintln!("skipping duplicate mouse node (same phys/uniq): {} [{}]", c.label, c.key);
            continue;
        }
        println!("grabbing mouse: {} score={} key={}", c.label, c.score, c.key);
        if c.dev.grab().is_ok() {
            devices.push((c.label, c.dev));
        } else {
            eprintln!("grab failed, skipping: {} ({})", c.label, c.name);
        }
    }
    devices
}

fn select_profile_for_device<'a>(cfg: &'a AppConfig, device_name: &str) -> &'a DeviceProfile {
    if let Some(p) = cfg.profiles.iter().find(|p| !p.device_id.is_empty() && device_name.contains(&p.device_id)) {
        return p;
    }
    if let Some(p) = cfg.profiles.iter().find(|p| !p.name.is_empty() && p.name != "default" && device_name.to_lowercase().contains(&p.name.to_lowercase())) {
        return p;
    }
    cfg.active_profile().unwrap_or(&cfg.profiles[0])
}

#[cfg(target_os = "linux")]
fn run_linux(shared: Arc<Mutex<Shared>>) -> Result<()> {
    use evdev::{InputEventKind, RelativeAxisType, Synchronization};
    use std::os::fd::AsRawFd;
    use std::time::Instant;

    unsafe {
        // Ensure clean exit on SIGINT/SIGTERM so grabbed devices are released.
        unsafe extern "C" fn handler(_: libc::c_int) { std::process::exit(0); }
        libc::signal(libc::SIGINT, handler as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handler as libc::sighandler_t);
    }

    let mut devices = scan_mouse_devices();
    while devices.is_empty() {
        eprintln!("no mouse devices found, waiting for device...");
        std::thread::sleep(std::time::Duration::from_secs(2));
        devices = scan_mouse_devices();
    }
    {
        let mut s = shared.lock().unwrap();
        s.grabbed_devices = devices.iter().map(|(n,_)| n.clone()).collect();
    }

    let mut builder = evdev::uinput::VirtualDeviceBuilder::new()?.name("RawAccel Virtual Mouse");
    if let Some(keys) = devices[0].1.supported_keys() { builder = builder.with_keys(keys)?; }
    if let Some(rel) = devices[0].1.supported_relative_axes() { builder = builder.with_relative_axes(rel)?; }
    let mut vdev = builder.build()?;

    println!("virtual device created, processing events...");

    let initial_profile = {
        let s = shared.lock().unwrap();
        let dev_name = devices.first().map(|(n, _)| n.as_str()).unwrap_or("");
        select_profile_for_device(&s.cfg, dev_name).clone()
    };
    let mut current_profile_name = initial_profile.name.clone();
    let mut raw_passthrough = initial_profile.prof.raw_passthrough;
    let mut current_dev_cfg = initial_profile.dev_cfg.clone();
    let mut modifier = Modifier::new_with_dpi(&initial_profile.prof, current_dev_cfg.dpi_factor());

    let mut dx: f64 = 0.0;
    let mut dy: f64 = 0.0;
    let mut rem_x: f64 = 0.0;
    let mut rem_y: f64 = 0.0;
    let mut last_ts_ms: Option<f64> = None;
    let mut last_inst = Instant::now();

    let mut last_reload_check = Instant::now();
    let mut last_hotplug_check = Instant::now();
    let debug_latency = std::env::var("RAWACCEL_DEBUG_LATENCY").ok().as_deref() == Some("1");
    let mut stat_reports: u64 = 0;
    let mut stat_proc_ns: u128 = 0;
    let mut stat_last = Instant::now();

    // epoll for low-latency multi-device reads + periodic reload without mouse movement
    let epfd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
    if epfd < 0 { anyhow::bail!("epoll_create1 failed"); }

    fn rebuild_epoll(epfd: i32, devices: &mut [(String, evdev::Device)]) {
        // best effort: remove not tracked; easiest is to re-add all current fds
        for (_name, dev) in devices.iter_mut() {
            let fd = dev.as_raw_fd();
            // nonblocking so fetch_events drains without blocking
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags >= 0 { let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK); }
            }
            let mut ev = libc::epoll_event { events: (libc::EPOLLIN as u32), u64: fd as u64 };
            let _ = unsafe { libc::epoll_ctl(epfd, libc::EPOLL_CTL_ADD, fd, &mut ev) };
        }
    }
    rebuild_epoll(epfd, &mut devices);
    {
        let mut s = shared.lock().unwrap();
        s.grabbed_devices = devices.iter().map(|(n,_)| n.clone()).collect();
    }

    loop {
        let mut events_buf: [libc::epoll_event; 32] = unsafe { std::mem::zeroed() };
        let n = unsafe { libc::epoll_wait(epfd, events_buf.as_mut_ptr(), events_buf.len() as i32, 250) };
        let _ = n; // we read from all ready devices below; timeout also drives reload/hotplug

        // periodic config reload (mtime) + profile switch
        if last_reload_check.elapsed() >= std::time::Duration::from_millis(500) {
            last_reload_check = Instant::now();
            let mut s = shared.lock().unwrap();
            // Keep the status view in sync with the devices currently grabbed by this loop.
            // (load_shared / the IPC "reload" handler start with an empty list.)
            s.grabbed_devices = devices.iter().map(|(n, _)| n.clone()).collect();
            let mut needs_rebuild = s.dirty;
            if s.dirty { s.dirty = false; }
            let new_mtime = std::fs::metadata(&s.config_path).and_then(|m| m.modified()).ok();
            if new_mtime != s.mtime {
                let p = s.config_path.clone();
                if let Ok(ns) = load_shared(p) {
                    *s = ns;
                    s.grabbed_devices = devices.iter().map(|(n, _)| n.clone()).collect();
                    needs_rebuild = true;
                    println!("config reloaded");
                }
            }
            let dev_name = devices.first().map(|(n, _)| n.as_str()).unwrap_or("");
            if !s.cfg.profiles.is_empty() {
                let prof = select_profile_for_device(&s.cfg, dev_name);
                if needs_rebuild || prof.name != current_profile_name {
                    let same_profile = prof.name == current_profile_name;
                    current_dev_cfg = prof.dev_cfg.clone();
                    if same_profile {
                        // Live edits to the active profile keep EMA/smoother
                        // history, matching original `Modifier::reconfigure`.
                        modifier.reconfigure(&prof.prof);
                        modifier.set_dpi_factor(current_dev_cfg.dpi_factor());
                    } else {
                        modifier = Modifier::new_with_dpi(&prof.prof, current_dev_cfg.dpi_factor());
                    }
                    raw_passthrough = prof.prof.raw_passthrough;
                    current_profile_name = prof.name.clone();
                    rem_x = 0.0; rem_y = 0.0;
                    println!(
                        "profile applied: {} (dpi_factor={:.4}, time={}..{}ms)",
                        current_profile_name,
                        current_dev_cfg.dpi_factor(),
                        current_dev_cfg.time_policy().min_time,
                        current_dev_cfg.time_policy().max_time
                    );
                }
            }
        }

        // hotplug rescan (empty or new device appeared)
        if last_hotplug_check.elapsed() >= std::time::Duration::from_secs(2) {
            last_hotplug_check = Instant::now();
            let existing_paths: std::collections::HashSet<String> = devices.iter()
                .map(|(l,_)| l.split(" (").next().unwrap_or("").to_string())
                .collect();
            let found = scan_mouse_devices_filtered(&existing_paths);
            if !found.is_empty() {
                for (label, mut dev) in found {
                    let fd = dev.as_raw_fd();
                    unsafe {
                        let flags = libc::fcntl(fd, libc::F_GETFL);
                        if flags >= 0 { let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK); }
                        let mut ev = libc::epoll_event { events: (libc::EPOLLIN as u32), u64: fd as u64 };
                        let _ = libc::epoll_ctl(epfd, libc::EPOLL_CTL_ADD, fd, &mut ev);
                    }
                    devices.push((label, dev));
                }
                let mut s = shared.lock().unwrap();
                s.grabbed_devices = devices.iter().map(|(n,_)| n.clone()).collect();
                let dev_name = devices.first().map(|(n, _)| n.as_str()).unwrap_or("");
                let prof = select_profile_for_device(&s.cfg, dev_name);
                let same_profile = prof.name == current_profile_name;
                current_dev_cfg = prof.dev_cfg.clone();
                if same_profile {
                    modifier.reconfigure(&prof.prof);
                    modifier.set_dpi_factor(current_dev_cfg.dpi_factor());
                } else {
                    modifier = Modifier::new_with_dpi(&prof.prof, current_dev_cfg.dpi_factor());
                }
                raw_passthrough = prof.prof.raw_passthrough;
                current_profile_name = prof.name.clone();
                rem_x = 0.0; rem_y = 0.0;
                println!("hotplug: devices updated, profile {}", current_profile_name);
            } else if devices.is_empty() {
                // nothing found, keep waiting
            }
        }

        let mut dead_indices: Vec<usize> = Vec::new();
        for (idx, (_name, dev)) in devices.iter_mut().enumerate() {
            // Drain all pending events (nonblocking, no heap allocation)
            loop {
                let mut got_any = false;
                let fetched = match dev.fetch_events() {
                    Ok(ev) => ev,
                    Err(e) => {
                        let code = e.raw_os_error();
                        if code == Some(19) { dead_indices.push(idx); }
                        // EAGAIN/EWOULDBLOCK = no more events now
                        break;
                    }
                };
                for ev in fetched {
                    got_any = true;
                    match ev.kind() {
                        InputEventKind::RelAxis(RelativeAxisType::REL_X) => { dx += ev.value() as f64; }
                        InputEventKind::RelAxis(RelativeAxisType::REL_Y) => { dy += ev.value() as f64; }
                        InputEventKind::RelAxis(axis) => {
                            let _ = vdev.emit(&[evdev::InputEvent::new(ev.event_type(), axis.0, ev.value())]);
                        }
                        InputEventKind::Key(key) => {
                            let _ = vdev.emit(&[evdev::InputEvent::new(ev.event_type(), key.code(), ev.value())]);
                        }
                        InputEventKind::Synchronization(Synchronization::SYN_REPORT) => {
                            let t0 = if debug_latency { Some(Instant::now()) } else { None };
                            // Prefer evdev timestamp for accuracy; fallback to Instant.
                            let ev_ts_ms = ev.timestamp().duration_since(std::time::SystemTime::UNIX_EPOCH).ok().map(|d| d.as_secs_f64() * 1000.0);
                            let dt_ms_raw = if let Some(ts) = ev_ts_ms {
                                let dt = if let Some(prev) = last_ts_ms { ts - prev } else { 1.0 };
                                last_ts_ms = Some(ts);
                                dt
                            } else {
                                let now = Instant::now();
                                let v = (now - last_inst).as_secs_f64() * 1000.0;
                                v
                            };
                            last_inst = Instant::now();
                            // DeviceConfig mirrors original DeviceSetup: time is
                            // clamped to the configured/rate-derived window, or
                            // fixed to 1000/polling_rate when poll_time_lock is set.
                            let dt_ms = current_dev_cfg.effective_time_ms(dt_ms_raw);
                            let passthrough = raw_passthrough || current_dev_cfg.disable;
                            if dx != 0.0 || dy != 0.0 {
                                let mut out = if passthrough {
                                    Vec2d::new(dx, dy)
                                } else {
                                    modifier.modify_with_dpi(
                                        Vec2d::new(dx, dy),
                                        dt_ms,
                                        current_dev_cfg.dpi_factor(),
                                    )
                                };
                                if !out.x.is_finite() || !out.y.is_finite() { out = Vec2d::new(dx, dy); }
                                let (oxf, oyf) = if passthrough { (out.x, out.y) } else { (out.x + rem_x, out.y + rem_y) };
                                let ox = oxf.trunc() as i32;
                                let oy = oyf.trunc() as i32;
                                rem_x = oxf - ox as f64;
                                rem_y = oyf - oy as f64;
                                // Safety clamp to avoid integer overflow / absurd jumps
                                let ox = ox.clamp(-32767, 32767);
                                let oy = oy.clamp(-32767, 32767);
                                if ox != 0 {
                                    let _ = vdev.emit(&[evdev::InputEvent::new(evdev::EventType::RELATIVE, RelativeAxisType::REL_X.0, ox)]);
                                }
                                if oy != 0 {
                                    let _ = vdev.emit(&[evdev::InputEvent::new(evdev::EventType::RELATIVE, RelativeAxisType::REL_Y.0, oy)]);
                                }
                                dx = 0.0; dy = 0.0;
                            }
                            let _ = vdev.emit(&[evdev::InputEvent::new(evdev::EventType::SYNCHRONIZATION, 0, 0)]);
                            if let Some(t0) = t0 {
                                stat_reports += 1;
                                stat_proc_ns += t0.elapsed().as_nanos();
                                if stat_last.elapsed() >= std::time::Duration::from_secs(5) {
                                    let avg_us = if stat_reports > 0 { (stat_proc_ns / stat_reports as u128) as f64 / 1000.0 } else { 0.0 };
                                    eprintln!("[latency] reports={} avg_processing={:.2}us", stat_reports, avg_us);
                                    stat_reports = 0; stat_proc_ns = 0; stat_last = Instant::now();
                                }
                            }
                        }
                        _ => {
                            let _ = vdev.emit(&[evdev::InputEvent::new(ev.event_type(), ev.code(), ev.value())]);
                        }
                    }
                }
                if !got_any { break; }
            }
        }
        if !dead_indices.is_empty() {
            for idx in dead_indices.into_iter().rev() {
                if idx < devices.len() {
                    let fd = devices[idx].1.as_raw_fd();
                    let mut ev = libc::epoll_event { events: 0, u64: 0 };
                    let _ = unsafe { libc::epoll_ctl(epfd, libc::EPOLL_CTL_DEL, fd, &mut ev) };
                    devices.remove(idx);
                }
            }
            {
                let mut s = shared.lock().unwrap();
                s.grabbed_devices = devices.iter().map(|(n,_)| n.clone()).collect();
            }
            if devices.is_empty() {
                println!("mouse device disconnected, waiting for hotplug...");
            }
        }
    }
}
