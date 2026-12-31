use anyhow::{bail, Context, Result};
use rawaccel_core::config::{
    find_config_path, load_config, validate_config_file, AppConfig,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod ipc;
mod latency;
mod state;

#[cfg(target_os = "linux")]
mod device;
#[cfg(target_os = "linux")]
mod hidpp_transport;

use ipc::IpcServer;
use state::Shared;

/// C++ `kActiveAppDebounceNs`: coalesce focus flapping before re-applying profiles.
const APP_DEBOUNCE: Duration = Duration::from_millis(200);

pub fn log_msg(msg: impl AsRef<str>) {
    println!("[rawaccel] {}", msg.as_ref());
}

pub fn log_err(msg: impl AsRef<str>) {
    eprintln!("[rawaccel] {}", msg.as_ref());
}

fn print_usage() {
    println!(
        "Usage: rawaccel-daemon-rust [OPTIONS] [CONFIG]\n\
         \n\
         Options:\n\
           -c, --config <PATH>   Config file (default: {})\n\
               --socket <PATH>   IPC socket path (default: $RAWACCEL_SOCKET, $XDG_RUNTIME_DIR/rawaccel-rust.sock, /run/rawaccel-rust.sock)\n\
           -v, --verbose         Accepted for compatibility\n\
           -h, --help            Show this help\n\
           -V, --version         Show version\n\
         \n\
         Signals:\n\
           SIGHUP   Reload config from disk\n\
           SIGUSR1  Dump per-device latency stats\n\
           SIGINT/SIGTERM  Release devices and stop",
        find_config_path().display()
    );
}

fn parse_args() -> Result<(PathBuf, Option<PathBuf>)> {
    let mut args = std::env::args().skip(1);
    let mut config: Option<PathBuf> = None;
    let mut socket: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("rawaccel-daemon-rust {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-v" | "--verbose" => {}
            "-c" | "--config" => {
                let v = args.next().context("option requires a path argument")?;
                if v.starts_with('-') {
                    bail!("option requires a path argument (got '{v}')");
                }
                config = Some(PathBuf::from(v));
            }
            "--socket" => {
                let v = args.next().context("--socket requires a path argument")?;
                if v.starts_with('-') {
                    bail!("--socket requires a path argument (got '{v}')");
                }
                socket = Some(PathBuf::from(v));
            }
            s if s.starts_with("--config=") => {
                let v = &s["--config=".len()..];
                if v.is_empty() {
                    bail!("--config requires a path argument");
                }
                config = Some(PathBuf::from(v));
            }
            s if s.starts_with("--socket=") => {
                let v = &s["--socket=".len()..];
                if v.is_empty() {
                    bail!("--socket requires a path argument");
                }
                socket = Some(PathBuf::from(v));
            }
            s if s.starts_with('-') => bail!("unknown option: {s}"),
            s => {
                if config.is_none() {
                    config = Some(PathBuf::from(s));
                } else {
                    bail!("unexpected argument: {s}");
                }
            }
        }
    }
    Ok((config.unwrap_or_else(find_config_path), socket))
}

fn main() -> Result<()> {
    let (config_path, socket_opt) = parse_args()?;

    #[cfg(target_os = "linux")]
    install_signal_handlers();

    let (cfg, mtime) = match load_config(&config_path) {
        Ok(c) => {
            if let Ok(errors) = validate_config_file(&config_path) {
                if !errors.is_empty() {
                    log_err(format!(
                        "config validation found {} issue(s); loading sanitized values ({} ...)",
                        errors.len(),
                        errors[0]
                    ));
                }
            }
            let mtime = std::fs::metadata(&config_path).and_then(|m| m.modified()).ok();
            (c, mtime)
        }
        Err(e) => {
            log_err(format!(
                "failed to load config {}: {e}; using in-memory defaults",
                config_path.display()
            ));
            (AppConfig::default(), None)
        }
    };

    let shared = Arc::new(Mutex::new(Shared::new(config_path.clone(), cfg, mtime)));
    {
        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
        s.running = true;
    }
    log_msg("rawaccel-daemon (Rust port) starting");
    log_msg(format!("config: {}", config_path.display()));

    #[cfg(target_os = "linux")]
    {
        let ipc = IpcServer::start(shared.clone(), socket_opt)?;
        log_msg(format!("ipc socket: {}", ipc.path().display()));
        let result = run_linux(shared.clone(), &config_path);
        {
            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
            s.running = false;
            s.devices.clear();
        }
        drop(ipc);
        result
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = socket_opt;
        log_msg("Linux evdev/uinput daemon is only supported on Linux");
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod linux_loop {
    use super::{log_err, log_msg, state::Shared};
    use crate::device::{open_sets, scan_mouse_candidates, DeviceState, ProcessResult};
    use crate::state::{find_profile, neutral_profile};
    use crate::APP_DEBOUNCE;
    use anyhow::{bail, Result};
    use rawaccel_core::config::{load_config, AppConfig, DeviceProfile};
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    pub static SHUTDOWN: AtomicBool = AtomicBool::new(false);
    pub static RELOAD: AtomicBool = AtomicBool::new(false);
    pub static DUMP_LATENCY: AtomicBool = AtomicBool::new(false);

    extern "C" fn signal_handler(sig: libc::c_int) {
        match sig {
            libc::SIGINT | libc::SIGTERM => SHUTDOWN.store(true, Ordering::Relaxed),
            libc::SIGHUP => RELOAD.store(true, Ordering::Relaxed),
            libc::SIGUSR1 => DUMP_LATENCY.store(true, Ordering::Relaxed),
            _ => {}
        }
    }

    pub fn install_signal_handlers() {
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = signal_handler as *const () as usize;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = libc::SA_RESTART;
            for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGUSR1] {
                libc::sigaction(sig, &sa, std::ptr::null_mut());
            }
        }
    }

    struct FdGuard(i32);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            if self.0 >= 0 {
                unsafe {
                    libc::close(self.0);
                }
            }
        }
    }

    fn epoll_add(epfd: i32, fd: i32, token: u64) -> std::io::Result<()> {
        let mut ev = libc::epoll_event {
            events: libc::EPOLLIN as u32,
            u64: token,
        };
        let rc = unsafe { libc::epoll_ctl(epfd, libc::EPOLL_CTL_ADD, fd, &mut ev) };
        if rc < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn epoll_del(epfd: i32, fd: i32) {
        unsafe {
            let _ = libc::epoll_ctl(epfd, libc::EPOLL_CTL_DEL, fd, std::ptr::null_mut());
        }
    }

    fn drain_inotify(fd: i32) {
        if fd < 0 {
            return;
        }
        let mut buf = [0u8; 4096];
        loop {
            let n = unsafe {
                libc::read(
                    fd,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            if n <= 0 {
                break;
            }
        }
    }

    fn remove_device(
        devices: &mut HashMap<i32, DeviceState>,
        epfd: i32,
        fd: i32,
        reason: &str,
    ) {
        epoll_del(epfd, fd);
        if let Some(state) = devices.remove(&fd) {
            log_msg(format!(
                "released {} ({}) [{}]: {}",
                state.name, state.path, state.device_id, reason
            ));
            drop(state);
        }
    }

    fn neutral_for(dev: &DeviceState) -> DeviceProfile {
        neutral_profile(&dev.profile.dev_cfg)
    }

    /// Attach any newly eligible mouse candidates.  Honours `use_raw_input`,
    /// `disable`, duplicate device_id/path guard and the reopen deny backoff.
    fn scan_and_attach(
        epfd: i32,
        devices: &mut HashMap<i32, DeviceState>,
        cfg: &AppConfig,
        app: &str,
        deny_path: &mut HashMap<String, Instant>,
        deny_id: &mut HashMap<String, Instant>,
    ) -> usize {
        let now = Instant::now();
        deny_path.retain(|_, until| *until > now);
        deny_id.retain(|_, until| *until > now);
        if !cfg.use_raw_input {
            return 0;
        }
        let (mut existing_paths, mut existing_ids) = open_sets(devices);
        let mut added = 0usize;
        for cand in scan_mouse_candidates() {
            if existing_paths.contains(&cand.open_path)
                || existing_paths.contains(&cand.display_path)
                || (!cand.device_id.is_empty() && existing_ids.contains(&cand.device_id))
            {
                continue;
            }
            if deny_path.contains_key(&cand.open_path)
                || deny_path.contains_key(&cand.display_path)
                || (!cand.device_id.is_empty() && deny_id.contains_key(&cand.device_id))
            {
                continue;
            }
            match DeviceState::attach(&cand, cfg, app) {
                Ok(Some(state)) => {
                    let fd = state.fd();
                    match epoll_add(epfd, fd, fd as u64) {
                        Ok(()) => {
                            log_msg(format!(
                                "grabbed {} ({}) [{}] profile={} dpi_factor={:.4}",
                                state.name,
                                state.path,
                                state.device_id,
                                state.profile_name,
                                state.profile.dev_cfg.dpi_factor()
                            ));
                            existing_paths.insert(state.open_path.clone());
                            existing_paths.insert(state.path.clone());
                            existing_ids.insert(state.device_id.clone());
                            devices.insert(fd, state);
                            added += 1;
                        }
                        Err(e) => {
                            log_err(format!(
                                "epoll_ctl(add) failed for {}: {e}",
                                cand.open_path
                            ));
                            let until = Instant::now() + Duration::from_secs(5);
                            deny_path.insert(cand.open_path.clone(), until);
                            if !cand.device_id.is_empty() {
                                deny_id.insert(cand.device_id.clone(), until);
                            }
                            drop(state);
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    log_err(format!(
                        "device setup failed for {} ({}): {e}",
                        cand.display_path, cand.device_id
                    ));
                    let until = Instant::now() + Duration::from_secs(5);
                    deny_path.insert(cand.open_path.clone(), until);
                    deny_path.insert(cand.display_path.clone(), until);
                    if !cand.device_id.is_empty() {
                        deny_id.insert(cand.device_id.clone(), until);
                    }
                }
            }
        }
        added
    }

    /// Apply a new config / focused app to all open devices in place.
    /// Disabled devices (or all devices when raw input is off) are released
    /// immediately; no grab is dropped for plain profile edits.
    fn apply_live(
        epfd: i32,
        devices: &mut HashMap<i32, DeviceState>,
        cfg: &AppConfig,
        app: &str,
    ) -> usize {
        let mut to_release: Vec<(i32, &'static str)> = Vec::new();
        for (&fd, dev) in devices.iter_mut() {
            if !cfg.use_raw_input {
                to_release.push((fd, "raw input disabled"));
                continue;
            }
            match find_profile(cfg, &dev.device_id, app) {
                Some(prof) if prof.dev_cfg.disable => {
                    to_release.push((fd, "profile disabled"));
                }
                Some(prof) => {
                    dev.apply_profile(prof);
                }
                None => {
                    let np = neutral_for(dev);
                    dev.apply_profile(&np);
                }
            }
        }
        let mut removed = 0usize;
        for (fd, reason) in to_release {
            remove_device(devices, epfd, fd, reason);
            removed += 1;
        }
        removed
    }

    fn dump_latency(devices: &HashMap<i32, DeviceState>) {
        if devices.is_empty() {
            log_msg("latency: no devices");
            return;
        }
        let mut fds: Vec<i32> = devices.keys().copied().collect();
        fds.sort_unstable();
        for fd in fds {
            if let Some(dev) = devices.get(&fd) {
                let s = dev.latency.snapshot();
                log_msg(format!(
                    "latency {} [{}]: samples={} avg={:.2}us p50={:.2}us p95={:.2}us p99={:.2}us max={:.2}us",
                    dev.name,
                    dev.device_id,
                    s.count,
                    s.avg_us(),
                    s.percentile(50.0),
                    s.percentile(95.0),
                    s.percentile(99.0),
                    s.max_us
                ));
            }
        }
    }

    pub fn run(shared: Arc<Mutex<Shared>>, config_path: &Path) -> Result<()> {
        let epfd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if epfd < 0 {
            bail!("epoll_create1 failed: {}", std::io::Error::last_os_error());
        }
        let _epfd_guard = FdGuard(epfd);

        const INOTIFY_TOKEN: u64 = u64::MAX - 1;
        let inotify_fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        let _inotify_guard = FdGuard(inotify_fd);
        if inotify_fd >= 0 {
            let cpath = std::ffi::CString::new("/dev/input").unwrap();
            let wd = unsafe {
                libc::inotify_add_watch(
                    inotify_fd,
                    cpath.as_ptr(),
                    libc::IN_CREATE
                        | libc::IN_DELETE
                        | libc::IN_ATTRIB
                        | libc::IN_MOVED_TO
                        | libc::IN_MOVED_FROM,
                )
            };
            if wd >= 0 {
                if let Err(e) = epoll_add(epfd, inotify_fd, INOTIFY_TOKEN) {
                    log_err(format!("epoll add inotify failed: {e}"));
                }
            } else {
                log_err(format!(
                    "inotify_add_watch(/dev/input) failed: {} — using periodic rescan only",
                    std::io::Error::last_os_error()
                ));
            }
        } else {
            log_err("inotify_init1 failed — using periodic rescan only");
        }

        let (mut current_cfg, mut current_app, mut last_cfg_gen, mut last_app_gen, mut last_lat_reset) = {
            let s = shared.lock().unwrap_or_else(|e| e.into_inner());
            (
                s.cfg.clone(),
                s.current_app.clone(),
                s.config_generation,
                s.app_generation,
                s.latency_reset_generation,
            )
        };

        let mut devices: HashMap<i32, DeviceState> = HashMap::new();
        let mut deny_path: HashMap<String, Instant> = HashMap::new();
        let mut deny_id: HashMap<String, Instant> = HashMap::new();
        let mut scratch_in = Vec::with_capacity(256);
        let mut scratch_out = Vec::with_capacity(64);

        let mut publish_now = true;
        let mut last_publish = Instant::now() - Duration::from_secs(1);
        let mut last_scan = Instant::now() - Duration::from_secs(10);
        let mut rescan_now = true;
        let mut pending_hotplug: Option<Instant> = None;
        let mut pending_app_change: Option<Instant> = None;

        loop {
            if SHUTDOWN.load(Ordering::Relaxed) {
                break;
            }

            // Wait for device events / inotify with a short timeout that also
            // drives config checks, publishing and periodic rescans.
            let mut events_buf = [libc::epoll_event { events: 0, u64: 0 }; 64];
            let n = unsafe {
                libc::epoll_wait(epfd, events_buf.as_mut_ptr(), events_buf.len() as i32, 100)
            };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() != std::io::ErrorKind::Interrupted {
                    log_err(format!("epoll_wait: {e}"));
                    std::thread::sleep(Duration::from_millis(20));
                }
            } else {
                let mut dead: Vec<i32> = Vec::new();
                for ev in events_buf.iter().take(n as usize) {
                    if ev.u64 == INOTIFY_TOKEN {
                        drain_inotify(inotify_fd);
                        if pending_hotplug.is_none() {
                            pending_hotplug = Some(Instant::now());
                        }
                        continue;
                    }
                    let fd = ev.u64 as i32;
                    let mut hup = (ev.events & (libc::EPOLLHUP | libc::EPOLLERR) as u32) != 0;
                    if let Some(dev) = devices.get_mut(&fd) {
                        match dev.process_events(&mut scratch_in, &mut scratch_out) {
                            ProcessResult::Ok => {}
                            ProcessResult::Disconnected => hup = true,
                        }
                    }
                    if hup {
                        dead.push(fd);
                    }
                }
                for fd in dead {
                    if let Some(state) = devices.get(&fd) {
                        let until = Instant::now() + Duration::from_secs(3);
                        deny_path.insert(state.open_path.clone(), until);
                        deny_path.insert(state.path.clone(), until);
                        if !state.device_id.is_empty() {
                            deny_id.insert(state.device_id.clone(), until);
                        }
                    }
                    remove_device(&mut devices, epfd, fd, "disconnected");
                    publish_now = true;
                }
                if n > 0 {
                    // Device processing is done; refresh periodically below.
                }
            }

            // Async-signal-safe signal flags.
            if RELOAD.swap(false, Ordering::Relaxed) {
                match load_config(config_path) {
                    Ok(cfg) => {
                        let mtime = std::fs::metadata(config_path)
                            .and_then(|m| m.modified())
                            .ok();
                        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                        s.install_config(cfg, mtime);
                        log_msg("config reloaded (SIGHUP)");
                    }
                    Err(e) => {
                        log_err(format!("config reload failed: {e}"));
                    }
                }
            }
            if DUMP_LATENCY.swap(false, Ordering::Relaxed) {
                dump_latency(&devices);
            }

            // Snapshot generation counters and (if changed) the new config/app.
            let update = {
                let s = shared.lock().unwrap_or_else(|e| e.into_inner());
                if s.config_generation != last_cfg_gen
                    || s.app_generation != last_app_gen
                    || s.latency_reset_generation != last_lat_reset
                {
                    Some((
                        s.config_generation,
                        s.app_generation,
                        s.latency_reset_generation,
                        s.cfg.clone(),
                        s.current_app.clone(),
                    ))
                } else {
                    None
                }
            };
            if let Some((cfg_gen, app_gen, lat_gen, cfg, app)) = update {
                if lat_gen != last_lat_reset {
                    for dev in devices.values_mut() {
                        dev.latency.reset();
                    }
                    last_lat_reset = lat_gen;
                    publish_now = true;
                }
                if cfg_gen != last_cfg_gen {
                    // Config change (reload/push/active profile): apply live.
                    let removed = apply_live(epfd, &mut devices, &cfg, &app);
                    log_msg(format!(
                        "config applied (profile={}, raw_input={}, devices={}, released={})",
                        cfg.active_profile,
                        cfg.use_raw_input,
                        devices.len(),
                        removed
                    ));
                    current_cfg = cfg;
                    current_app = app;
                    last_cfg_gen = cfg_gen;
                    last_app_gen = app_gen;
                    pending_app_change = None;
                    rescan_now = true;
                    publish_now = true;
                } else if app_gen != last_app_gen {
                    // Debounce focus flapping: remember first change, apply the
                    // latest focused app after a 200 ms window (C++
                    // kActiveAppDebounceNs).
                    pending_app_change.get_or_insert_with(Instant::now);
                }
            }

            // Delayed focus application.
            let app_pending_due = pending_app_change
                .map(|t| t.elapsed() >= APP_DEBOUNCE)
                .unwrap_or(false);
            if app_pending_due {
                let (app_gen, cfg, app) = {
                    let s = shared.lock().unwrap_or_else(|e| e.into_inner());
                    (s.app_generation, s.cfg.clone(), s.current_app.clone())
                };
                if app_gen != last_app_gen {
                    let removed = apply_live(epfd, &mut devices, &cfg, &app);
                    log_msg(format!(
                        "active app applied: {:?} (profile={}, released={})",
                        app, cfg.active_profile, removed
                    ));
                    current_cfg = cfg;
                    current_app = app;
                    last_app_gen = app_gen;
                    rescan_now = true;
                    publish_now = true;
                }
                pending_app_change = None;
            }

            // Hot-plug / self-heal rescan.
            let now = Instant::now();
            let inotify_due = pending_hotplug
                .map(|t| now.duration_since(t) >= Duration::from_millis(80))
                .unwrap_or(false);
            let periodic_due = now.duration_since(last_scan)
                >= if devices.is_empty() {
                    Duration::from_secs(1)
                } else {
                    Duration::from_secs(2)
                };
            if rescan_now || inotify_due || periodic_due {
                let added = scan_and_attach(
                    epfd,
                    &mut devices,
                    &current_cfg,
                    &current_app,
                    &mut deny_path,
                    &mut deny_id,
                );
                if added > 0 {
                    publish_now = true;
                }
                pending_hotplug = None;
                rescan_now = false;
                last_scan = Instant::now();
            }

            // Publish snapshots for IPC status/telemetry at most 10 Hz, or
            // immediately after topology/config/latency-reset changes.
            if publish_now || last_publish.elapsed() >= Duration::from_millis(100) {
                let mut snaps: Vec<_> = devices.values().map(|d| d.snapshot()).collect();
                snaps.sort_by(|a, b| {
                    a.path
                        .cmp(&b.path)
                        .then_with(|| a.device_id.cmp(&b.device_id))
                });
                let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                s.devices = snaps;
                s.running = true;
                last_publish = Instant::now();
                publish_now = false;
            }
        }

        // Shutdown: release grabs and destroy virtual devices.
        let fds: Vec<i32> = devices.keys().copied().collect();
        for fd in fds {
            epoll_del(epfd, fd);
            if let Some(state) = devices.remove(&fd) {
                log_msg(format!("releasing {} on shutdown", state.name));
                drop(state);
            }
        }
        log_msg("daemon stopped");
        Ok(())
    }
}

#[cfg(target_os = "linux")]
use std::path::Path;

#[cfg(target_os = "linux")]
use linux_loop::install_signal_handlers;

#[cfg(target_os = "linux")]
fn run_linux(shared: Arc<Mutex<Shared>>, config_path: &Path) -> Result<()> {
    linux_loop::run(shared, config_path)
}
