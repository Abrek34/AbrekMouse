use anyhow::{bail, Context, Result};
use rawaccel_core::config::{
    find_config_path, load_config, validate_config_file, AppConfig,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

mod ipc;
mod latency;
mod state;

#[cfg(target_os = "linux")]
mod device;
#[cfg(target_os = "linux")]
mod hidpp_transport;

use ipc::IpcServer;
use state::DaemonState;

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

    let state = DaemonState::new(config_path.clone(), cfg, mtime)?;
    {
        let mut s = state.lock();
        s.running = true;
    }
    log_msg("rawaccel-daemon (Rust port) starting");
    log_msg(format!("config: {}", config_path.display()));

    #[cfg(target_os = "linux")]
    {
        let ipc = IpcServer::start(state.clone(), socket_opt)?;
        log_msg(format!("ipc socket: {}", ipc.path().display()));
        let result = run_linux(state.clone());
        {
            let mut s = state.lock();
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
    use super::{
        log_err, log_msg,
        state::{DaemonState, Waker},
    };
    use crate::device::{
        open_sets, scan_mouse_candidates_skipping, Candidate, DeviceState, ProcessResult,
    };
    use crate::state::{find_profile, neutral_profile};
    use crate::APP_DEBOUNCE;
    use anyhow::{bail, Context, Result};
    use rawaccel_core::config::{AppConfig, DeviceProfile};
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
    use std::sync::Arc;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    pub static SHUTDOWN: AtomicBool = AtomicBool::new(false);
    pub static RELOAD: AtomicBool = AtomicBool::new(false);
    pub static DUMP_LATENCY: AtomicBool = AtomicBool::new(false);

    const NOTIFY_TOKEN: u64 = u64::MAX;
    const INOTIFY_TOKEN: u64 = u64::MAX - 1;
    const PUBLISH_INTERVAL: Duration = Duration::from_millis(100);
    const HOTPLUG_DEBOUNCE: Duration = Duration::from_millis(80);
    const EMPTY_RESCAN_PERIOD: Duration = Duration::from_secs(1);
    const ATTACHED_RESCAN_PERIOD: Duration = Duration::from_secs(2);
    const REOPEN_DENY: Duration = Duration::from_secs(5);
    const DISCONNECT_DENY: Duration = Duration::from_secs(3);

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

    struct ScanRequest {
        token: u64,
        skip_open_paths: HashSet<String>,
    }

    struct ScanResult {
        token: u64,
        candidates: Vec<Candidate>,
    }

    /// Device enumeration request channel (bounded to one queued request;
    /// the motion loop remembers a pending token and never blocks on it).
    type ScanTx = SyncSender<ScanRequest>;

    fn spawn_scanner(
        waker: Arc<Waker>,
    ) -> Result<(ScanTx, Receiver<ScanResult>, JoinHandle<()>)> {
        let (req_tx, req_rx) = mpsc::sync_channel::<ScanRequest>(1);
        let (res_tx, res_rx) = mpsc::channel::<ScanResult>();
        let handle = std::thread::Builder::new()
            .name("rawaccel-scan".into())
            .spawn(move || {
                while let Ok(req) = req_rx.recv() {
                    let candidates = scan_mouse_candidates_skipping(&req.skip_open_paths);
                    if res_tx
                        .send(ScanResult {
                            token: req.token,
                            candidates,
                        })
                        .is_err()
                    {
                        break;
                    }
                    // Wake the motion loop so it can attach accepted candidates
                    // without ever polling the scanner channel from the hot path.
                    waker.wake();
                }
            })
            .context("spawn device scanner thread")?;
        Ok((req_tx, res_rx, handle))
    }

    /// SIGHUP disk reload runs on its own worker thread.  The motion loop only
    /// does a non-blocking `try_send`, so a slow/blocked fsync can never stall
    /// input handling.
    fn spawn_reload_worker(
        state: Arc<DaemonState>,
    ) -> (SyncSender<()>, Option<JoinHandle<()>>) {
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        match std::thread::Builder::new()
            .name("rawaccel-reload".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    match state.reload_from_disk() {
                        Ok(()) => log_msg("config reloaded (SIGHUP)"),
                        Err(e) => log_err(format!("config reload failed: {e}")),
                    }
                }
            }) {
            Ok(handle) => (tx, Some(handle)),
            Err(e) => {
                log_err(format!("failed to spawn reload worker: {e}"));
                (tx, None)
            }
        }
    }

    /// Parallel offload for device teardown.
    ///
    /// Both `EVIOCGRAB(0)` (an RCU-synchronized ioctl measured at ~8–13 ms per
    /// device) and closing a uinput fd (kernel virtual-device destruction,
    /// ~20–45 ms per device) are too slow for the motion loop.  A small
    /// pre-spawned pool ungrabs and destroys released devices concurrently, so
    /// the motion loop only enqueues.  Ungrabbing first in each worker also
    /// returns physical input to the desktop as early as possible instead of
    /// waiting behind another device's virtual-device teardown.
    struct Reaper {
        tx: Option<std::sync::mpsc::Sender<DeviceState>>,
        workers: Vec<JoinHandle<()>>,
    }

    impl Reaper {
        const WORKERS: usize = 4;

        fn spawn() -> Result<Self> {
            let (tx, rx) = mpsc::channel::<DeviceState>();
            let rx = Arc::new(std::sync::Mutex::new(rx));
            let mut workers = Vec::with_capacity(Self::WORKERS);
            for idx in 0..Self::WORKERS {
                let rx = rx.clone();
                let spawned = std::thread::Builder::new()
                    .name(format!("rawaccel-reap-{idx}"))
                    .spawn(move || loop {
                        // Only one worker blocks on recv at a time; once a
                        // state arrives it is handed off and the next worker
                        // can immediately take the following release.
                        let next = {
                            let guard = rx.lock().unwrap_or_else(|p| p.into_inner());
                            guard.recv()
                        };
                        match next {
                            Ok(mut state) => {
                                let _ = state.dev.ungrab();
                                drop(state);
                            }
                            Err(_) => break,
                        }
                    });
                match spawned {
                    Ok(handle) => workers.push(handle),
                    Err(e) => {
                        if workers.is_empty() {
                            return Err(e).context("spawn device reaper worker");
                        }
                        log_err(format!("failed to spawn reaper worker {idx}: {e}"));
                        break;
                    }
                }
            }
            Ok(Self {
                tx: Some(tx),
                workers,
            })
        }

        fn release(&self, state: DeviceState) {
            if let Some(tx) = &self.tx {
                if let Err(e) = tx.send(state) {
                    // All workers exited unexpectedly: fall back to local drop.
                    drop(e.0);
                }
            } else {
                drop(state);
            }
        }

        fn shutdown(&mut self) {
            self.tx.take();
            for handle in self.workers.drain(..) {
                let _ = handle.join();
            }
        }
    }

    fn remove_device(
        devices: &mut HashMap<i32, DeviceState>,
        epfd: i32,
        fd: i32,
        reason: &str,
        reaper: &Reaper,
    ) {
        epoll_del(epfd, fd);
        if let Some(state) = devices.remove(&fd) {
            log_msg(format!(
                "released {} ({}) [{}]: {}",
                state.name, state.path, state.device_id, reason
            ));
            reaper.release(state);
        }
    }

    /// Handle a disconnected/broken device fd: remember a short reopen deny
    /// window and release the grab / virtual device.
    fn release_disconnected(
        devices: &mut HashMap<i32, DeviceState>,
        epfd: i32,
        fd: i32,
        deny_path: &mut HashMap<String, Instant>,
        deny_id: &mut HashMap<String, Instant>,
        now: Instant,
        reaper: &Reaper,
    ) -> bool {
        epoll_del(epfd, fd);
        let Some(state) = devices.remove(&fd) else {
            return false;
        };
        let until = now + DISCONNECT_DENY;
        deny_path.insert(state.open_path.clone(), until);
        deny_path.insert(state.path.clone(), until);
        if !state.device_id.is_empty() {
            deny_id.insert(state.device_id.clone(), until);
        }
        log_msg(format!(
            "released {} ({}) [{}]: disconnected",
            state.name, state.path, state.device_id
        ));
        reaper.release(state);
        true
    }

    fn neutral_for(dev: &DeviceState) -> DeviceProfile {
        neutral_profile(&dev.profile.dev_cfg)
    }

    /// Attach newly discovered candidates returned by the scanner thread.
    /// Runs on the motion loop only for the rare attach event; duplicate and
    /// deny checks are repeated here against the latest live state because a
    /// scan result may have raced with config/hotplug changes.
    fn attach_candidates(
        epfd: i32,
        devices: &mut HashMap<i32, DeviceState>,
        cfg: &AppConfig,
        app: &str,
        deny_path: &mut HashMap<String, Instant>,
        deny_id: &mut HashMap<String, Instant>,
        candidates: Vec<Candidate>,
        reaper: &Reaper,
    ) -> usize {
        let now = Instant::now();
        deny_path.retain(|_, until| *until > now);
        deny_id.retain(|_, until| *until > now);
        if !cfg.use_raw_input {
            return 0;
        }
        let (mut existing_paths, mut existing_ids) = open_sets(devices);
        let mut added = 0usize;
        for cand in candidates {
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
                            let until = Instant::now() + REOPEN_DENY;
                            deny_path.insert(cand.open_path.clone(), until);
                            if !cand.device_id.is_empty() {
                                deny_id.insert(cand.device_id.clone(), until);
                            }
                            reaper.release(state);
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    log_err(format!(
                        "device setup failed for {} ({}): {e}",
                        cand.display_path, cand.device_id
                    ));
                    let until = Instant::now() + REOPEN_DENY;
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
        reaper: &Reaper,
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
            remove_device(devices, epfd, fd, reason, reaper);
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
                let s = dev.latency.summary();
                log_msg(format!(
                    "latency {} [{}]: samples={} avg={:.2}us p50={:.2}us p95={:.2}us p99={:.2}us max={:.2}us",
                    dev.name,
                    dev.device_id,
                    s.count,
                    s.avg_us(),
                    s.p50_us,
                    s.p95_us,
                    s.p99_us,
                    s.max_us
                ));
            }
        }
    }

    fn scan_skip_paths(
        devices: &HashMap<i32, DeviceState>,
        deny_path: &HashMap<String, Instant>,
        now: Instant,
    ) -> HashSet<String> {
        let mut skip = HashSet::with_capacity(devices.len() * 2 + deny_path.len());
        for d in devices.values() {
            skip.insert(d.open_path.clone());
            skip.insert(d.path.clone());
        }
        for (path, until) in deny_path {
            if *until > now {
                skip.insert(path.clone());
            }
        }
        skip
    }

    pub fn run(state: Arc<DaemonState>) -> Result<()> {
        let epfd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if epfd < 0 {
            bail!("epoll_create1 failed: {}", std::io::Error::last_os_error());
        }
        let _epfd_guard = FdGuard(epfd);

        let waker = state.waker().clone();
        epoll_add(epfd, waker.fd(), NOTIFY_TOKEN).context("epoll add notify eventfd")?;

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
            let s = state.lock();
            (
                s.cfg.clone(),
                s.current_app.clone(),
                s.config_generation,
                s.app_generation,
                s.latency_reset_generation,
            )
        };

        let (scan_tx, scan_rx, scan_handle) = spawn_scanner(waker.clone())?;
        let (reload_tx, mut reload_handle) = spawn_reload_worker(state.clone());
        let mut reaper = Reaper::spawn()?;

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
        // (first change time, latest app_generation, config at that time, app)
        let mut pending_app_change: Option<(Instant, u64, AppConfig, String)> = None;
        let mut scan_token: u64 = 0;
        let mut pending_scan: Option<u64> = None;
        let mut stall_last_us: u64 = 0;
        let mut stall_max_us: u64 = 0;

        loop {
            if SHUTDOWN.load(Ordering::Relaxed) {
                break;
            }

            // Wait for device events / notify eventfd / inotify.  The timeout
            // drives the 10 Hz publish, hotplug debounce and periodic rescan.
            let mut events_buf = [libc::epoll_event { events: 0, u64: 0 }; 64];
            let n = unsafe {
                libc::epoll_wait(epfd, events_buf.as_mut_ptr(), events_buf.len() as i32, 100)
            };
            let slice_start = Instant::now();
            let mut notify_woken = false;

            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() != std::io::ErrorKind::Interrupted {
                    log_err(format!("epoll_wait: {e}"));
                    std::thread::sleep(Duration::from_millis(20));
                }
            } else {
                let mut dead: Vec<i32> = Vec::new();
                for ev in events_buf.iter().take(n as usize) {
                    if ev.u64 == NOTIFY_TOKEN {
                        notify_woken = true;
                        continue;
                    }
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
                if !dead.is_empty() {
                    let now = Instant::now();
                    let mut released = false;
                    for fd in dead {
                        released |= release_disconnected(
                            &mut devices,
                            epfd,
                            fd,
                            &mut deny_path,
                            &mut deny_id,
                            now,
                            &reaper,
                        );
                    }
                    if released {
                        publish_now = true;
                    }
                }

                // Retry deferred uinput reports even if no new epoll event
                // arrived (e.g. the last write hit transient EAGAIN).
                let retry_now = Instant::now();
                let mut retry_dead: Vec<i32> = Vec::new();
                for (&fd, dev) in devices.iter_mut() {
                    if dev.has_pending_emit()
                        && matches!(
                            dev.retry_pending_emit(retry_now),
                            ProcessResult::Disconnected
                        )
                    {
                        retry_dead.push(fd);
                    }
                }
                if !retry_dead.is_empty() {
                    let now = Instant::now();
                    let mut released = false;
                    for fd in retry_dead {
                        released |= release_disconnected(
                            &mut devices,
                            epfd,
                            fd,
                            &mut deny_path,
                            &mut deny_id,
                            now,
                            &reaper,
                        );
                    }
                    if released {
                        publish_now = true;
                    }
                }
            }

            // Config/state notifications (IPC mutations, SIGHUP worker, scan
            // results) are the ONLY place the motion loop touches Shared's
            // generation counters; ordinary device wakeups never lock it.
            if notify_woken {
                waker.drain();

                let update = {
                    let s = state.lock();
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
                        stall_last_us = 0;
                        stall_max_us = 0;
                        publish_now = true;
                    }
                    if cfg_gen != last_cfg_gen {
                        let removed = apply_live(epfd, &mut devices, &cfg, &app, &reaper);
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
                        // Debounce focus flapping: remember the first change
                        // time but keep the latest app/config snapshot so the
                        // debounce expiry on the motion loop needs no lock.
                        if let Some(pending) = pending_app_change.as_mut() {
                            pending.1 = app_gen;
                            pending.2 = cfg;
                            pending.3 = app;
                        } else {
                            pending_app_change =
                                Some((Instant::now(), app_gen, cfg, app));
                        }
                    }
                }

                // Drain scan results; attach only the latest token's result.
                let mut results = Vec::new();
                while let Ok(res) = scan_rx.try_recv() {
                    results.push(res);
                }
                for res in results {
                    if pending_scan == Some(res.token) {
                        pending_scan = None;
                        let added = attach_candidates(
                            epfd,
                            &mut devices,
                            &current_cfg,
                            &current_app,
                            &mut deny_path,
                            &mut deny_id,
                            res.candidates,
                            &reaper,
                        );
                        if added > 0 {
                            publish_now = true;
                        }
                    }
                }
            }

            // Async-signal-safe signal flags.
            if RELOAD.swap(false, Ordering::Relaxed) {
                match reload_tx.try_send(()) {
                    Ok(()) => {}
                    Err(TrySendError::Full(())) => {
                        // A reload is already queued/running; it will read the
                        // latest on-disk config, so coalescing is safe.
                    }
                    Err(TrySendError::Disconnected(())) => {
                        log_err("config reload worker unavailable");
                    }
                }
            }
            if DUMP_LATENCY.swap(false, Ordering::Relaxed) {
                dump_latency(&devices);
            }

            // Delayed focus application using the last notification's
            // cached snapshot (no Shared lock needed on ordinary wakeups).
            let app_pending_due = pending_app_change
                .as_ref()
                .map(|p| p.0.elapsed() >= APP_DEBOUNCE)
                .unwrap_or(false);
            if app_pending_due {
                if let Some((_, app_gen, cfg, app)) = pending_app_change.take() {
                    if app_gen != last_app_gen {
                        let removed = apply_live(epfd, &mut devices, &cfg, &app, &reaper);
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
                }
            }

            // Hot-plug / self-heal rescan: request work from the scanner
            // thread and return immediately.  A request already in flight is
            // never rescanned on the motion thread; hotplug/config flags stay
            // set and trigger one follow-up scan when the result arrives.
            let now = Instant::now();
            let inotify_due = pending_hotplug
                .map(|t| now.duration_since(t) >= HOTPLUG_DEBOUNCE)
                .unwrap_or(false);
            let periodic_due = now.duration_since(last_scan)
                >= if devices.is_empty() {
                    EMPTY_RESCAN_PERIOD
                } else {
                    ATTACHED_RESCAN_PERIOD
                };
            if !current_cfg.use_raw_input {
                // Leave devices untouched while raw input is disabled; no
                // scanner hardware access is needed until it is re-enabled.
                rescan_now = false;
                pending_hotplug = None;
                last_scan = now;
            } else if (rescan_now || inotify_due || periodic_due) && pending_scan.is_none() {
                deny_path.retain(|_, until| *until > now);
                deny_id.retain(|_, until| *until > now);
                let skip = scan_skip_paths(&devices, &deny_path, now);
                let next_token = scan_token.wrapping_add(1);
                match scan_tx.try_send(ScanRequest {
                    token: next_token,
                    skip_open_paths: skip,
                }) {
                    Ok(()) => {
                        scan_token = next_token;
                        pending_scan = Some(next_token);
                        rescan_now = false;
                        pending_hotplug = None;
                        last_scan = Instant::now();
                    }
                    Err(TrySendError::Full(_)) => {
                        // Scanner request slot is busy; retry next wakeup.
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        bail!("device scanner thread stopped unexpectedly");
                    }
                }
            }

            // Publish lightweight precomputed summaries for IPC at 10 Hz, or
            // immediately after topology/config/latency-reset changes.
            if publish_now || last_publish.elapsed() >= PUBLISH_INTERVAL {
                let mut snaps: Vec<_> = devices.values().map(|d| d.snapshot()).collect();
                snaps.sort_by(|a, b| {
                    a.path
                        .cmp(&b.path)
                        .then_with(|| a.device_id.cmp(&b.device_id))
                });
                {
                    let mut s = state.lock();
                    s.devices = snaps;
                    s.running = true;
                    s.loop_stall_last_us = stall_last_us;
                    s.loop_stall_max_us = stall_max_us;
                }
                last_publish = Instant::now();
                publish_now = false;
            }

            // Visibility into busy slices on the motion thread (includes
            // device processing, notify handling, scans/attach and publish).
            let slice_us = slice_start.elapsed().as_micros().min(u64::MAX as u128) as u64;
            stall_last_us = slice_us;
            if slice_us > stall_max_us {
                stall_max_us = slice_us;
            }
        }

        // Shutdown: release grabs and destroy virtual devices first, then
        // stop helper threads.
        let fds: Vec<i32> = devices.keys().copied().collect();
        for fd in fds {
            epoll_del(epfd, fd);
            if let Some(state) = devices.remove(&fd) {
                log_msg(format!("releasing {} on shutdown", state.name));
                reaper.release(state);
            }
        }
        drop(scan_tx);
        let _ = scan_handle.join();
        drop(reload_tx);
        if let Some(handle) = reload_handle.take() {
            let _ = handle.join();
        }
        // Wait for deferred uinput teardown before the process exits.
        reaper.shutdown();
        // Return Logitech mice whose onboard profile mode we disabled to
        // their normal onboard mode on shutdown (matches G HUB / C++ port).
        crate::hidpp_transport::restore_tracked_onboard_profiles();
        log_msg("daemon stopped");
        Ok(())
    }
}

#[cfg(target_os = "linux")]
use linux_loop::install_signal_handlers;

#[cfg(target_os = "linux")]
fn run_linux(state: Arc<DaemonState>) -> Result<()> {
    linux_loop::run(state)
}
