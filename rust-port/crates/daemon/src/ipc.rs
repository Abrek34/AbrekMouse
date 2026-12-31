//! Hardened Unix-domain IPC server.
//!
//! - socket path: `$RAWACCEL_SOCKET` -> `$XDG_RUNTIME_DIR/rawaccel-rust.sock` ->
//!   `/run/rawaccel-rust.sock`
//! - single-instance `flock` lock next to the socket
//! - refuses to replace a non-socket path or a live daemon's socket
//! - `root:input` 0660 (0600 fallback) on the socket file
//! - `SO_PEERCRED` check: root, daemon owner or a member of `input`
//! - bounded command line (256 B), body (1 MiB), per-read (2 s) and total
//!   (10 s / 5 s body) deadlines
//! - legacy line commands kept response-compatible; JSON commands added for
//!   `status`, `latency`, `set_active_app`, `set_active_profile`, `set_config`

use crate::state::{sanitize_app_class, Shared};
use anyhow::{bail, Context, Result};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const MAX_LINE: usize = 256;
const MAX_CONFIG_PUSH_BYTES: usize = 1024 * 1024;
const MAX_CLIENTS: usize = 16;
const REQUEST_DEADLINE: Duration = Duration::from_secs(10);
const BODY_DEADLINE: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(2);

pub fn default_socket_path() -> PathBuf {
    if let Ok(p) = std::env::var("RAWACCEL_SOCKET") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            return PathBuf::from(rt).join("rawaccel-rust.sock");
        }
    }
    PathBuf::from("/run/rawaccel-rust.sock")
}

fn group_gid(name: &str) -> Option<libc::gid_t> {
    let cname = std::ffi::CString::new(name).ok()?;
    let mut gbuf: libc::group = unsafe { std::mem::zeroed() };
    let mut buf = vec![0u8; 4096];
    let mut result: *mut libc::group = std::ptr::null_mut();
    let rc = unsafe {
        libc::getgrnam_r(
            cname.as_ptr(),
            &mut gbuf,
            buf.as_mut_ptr() as *mut libc::c_char,
            buf.len(),
            &mut result,
        )
    };
    if rc == 0 && !result.is_null() {
        Some(gbuf.gr_gid)
    } else {
        None
    }
}

fn lock_instance(path: &Path) -> Result<File> {
    let lock_path = {
        let mut os = path.as_os_str().to_os_string();
        os.push(".lock");
        PathBuf::from(os)
    };
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(&lock_path)
        .with_context(|| format!("cannot open instance lock {}", lock_path.display()))?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::EWOULDBLOCK) {
            bail!(
                "another rawaccel-daemon-rust instance is already running (lock: {})",
                lock_path.display()
            );
        }
        bail!("cannot lock {}: {e}", lock_path.display());
    }
    let _ = file.set_len(0);
    let mut f = &file;
    let _ = writeln!(f, "{}", std::process::id());
    Ok(file)
}

fn prepare_socket_path(path: &Path) -> Result<()> {
    if path.as_os_str().len() >= 107 {
        bail!("IPC socket path too long: {}", path.display());
    }
    match std::fs::symlink_metadata(path) {
        Ok(md) => {
            if !md.file_type().is_socket() {
                bail!(
                    "IPC: refusing to replace non-socket path: {}",
                    path.display()
                );
            }
            match UnixStream::connect(path) {
                Ok(_) => {
                    bail!(
                        "IPC: socket is already owned by a running daemon: {}",
                        path.display()
                    );
                }
                Err(e) => {
                    let code = e.raw_os_error();
                    if code != Some(libc::ECONNREFUSED) && code != Some(libc::ENOENT) {
                        bail!(
                            "IPC: cannot verify existing socket {}: {e}",
                            path.display()
                        );
                    }
                }
            }
            std::fs::remove_file(path)
                .with_context(|| format!("cannot remove stale IPC socket {}", path.display()))?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(e).with_context(|| format!("cannot inspect IPC socket {}", path.display()));
        }
    }
    Ok(())
}

fn peer_cred(stream: &UnixStream) -> Option<libc::ucred> {
    let fd = stream.as_raw_fd();
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    if rc == 0 && len as usize == std::mem::size_of::<libc::ucred>() {
        Some(cred)
    } else {
        None
    }
}

/// Supplementary groups for `uid` via NSS (`getpwuid_r` + `getgrouplist`),
/// mirroring the C++ daemon.  Using NSS instead of `/proc/<pid>/status` keeps
/// the check working under the hardened unit's `ProtectProc=invisible` (which
/// hides other users' `/proc` entries from a daemon without CAP_SYS_PTRACE).
fn nss_user_groups(uid: libc::uid_t) -> Option<Vec<libc::gid_t>> {
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0i8; 16384];
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return None;
    }
    // Copy the name/gid out before touching `pwd` pointers again.
    let name = unsafe { std::ffi::CStr::from_ptr(pwd.pw_name) }
        .to_string_lossy()
        .into_owned();
    let primary = pwd.pw_gid;
    let cname = std::ffi::CString::new(name).ok()?;
    let mut ngroups: libc::c_int = 0;
    unsafe {
        libc::getgrouplist(cname.as_ptr(), primary, std::ptr::null_mut(), &mut ngroups);
    }
    if ngroups <= 0 {
        ngroups = 16;
    }
    for _ in 0..4 {
        if ngroups > 4096 {
            break;
        }
        let mut groups = vec![0 as libc::gid_t; ngroups as usize];
        let mut n = ngroups;
        let rc = unsafe {
            libc::getgrouplist(cname.as_ptr(), primary, groups.as_mut_ptr(), &mut n)
        };
        if rc >= 0 {
            groups.truncate(n.max(0) as usize);
            return Some(groups);
        }
        if n > 4096 {
            break;
        }
        ngroups = if n > ngroups { n } else { ngroups.saturating_mul(2) };
    }
    None
}

/// True when the connecting process belongs to the input group (or root /
/// the daemon's own euid).  SO_PEERCRED gives the primary gid; supplementary
/// memberships are resolved through NSS, with `/proc/<pid>/status` as a
/// best-effort fallback when NSS leaves the group list empty.
fn peer_allowed(cred: &libc::ucred, input_gid: Option<libc::gid_t>) -> bool {
    let euid = unsafe { libc::geteuid() };
    if cred.uid == 0 || cred.uid == euid {
        return true;
    }
    let Some(want) = input_gid else {
        return false;
    };
    if cred.gid == want {
        return true;
    }
    if let Some(groups) = nss_user_groups(cred.uid) {
        if groups.contains(&want) {
            return true;
        }
        if !groups.is_empty() {
            // NSS answered authoritatively; don't fall through to /proc.
            return false;
        }
    }
    if cred.pid > 0 {
        let path = format!("/proc/{}/status", cred.pid);
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("Groups:") {
                    if rest
                        .split_whitespace()
                        .filter_map(|s| s.parse::<u32>().ok())
                        .any(|g| g == want)
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

struct ClientGuard(Arc<AtomicUsize>);
impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct IpcServer {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    path: PathBuf,
    dev: u64,
    ino: u64,
    _lock: File,
    _input_gid: Option<libc::gid_t>,
}

impl IpcServer {
    pub fn start(shared: Arc<Mutex<Shared>>, path: Option<PathBuf>) -> Result<Self> {
        let path = path.unwrap_or_else(default_socket_path);
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("cannot create IPC socket directory {}", parent.display())
                })?;
            }
        }
        let input_gid = group_gid("input");
        let lock = lock_instance(&path)?;
        prepare_socket_path(&path)?;
        // Bind with a restrictive umask so the socket is never world-accessible
        // even briefly between bind() and chmod().
        let old_umask = unsafe { libc::umask(0o177) };
        let bind_res = UnixListener::bind(&path);
        unsafe {
            libc::umask(old_umask);
        }
        let listener = bind_res.with_context(|| format!("IPC bind failed: {}", path.display()))?;
        // Tighten ownership/mode.  Root + input group gets 0660; otherwise 0600.
        let cpath = std::ffi::CString::new(path.as_os_str().as_bytes())
            .context("socket path contains NUL")?;
        let chowned_to_input = if let Some(gid) = input_gid {
            if unsafe { libc::geteuid() } == 0 {
                unsafe { libc::chown(cpath.as_ptr(), 0, gid) == 0 }
            } else {
                std::fs::symlink_metadata(&path)
                    .map(|md| md.gid() == gid)
                    .unwrap_or(false)
            }
        } else {
            false
        };
        let mode = if chowned_to_input { 0o660 } else { 0o600 };
        if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)) {
            drop(listener);
            let _ = std::fs::remove_file(&path);
            return Err(e).with_context(|| format!("IPC chmod({mode:o}) failed"))?;
        }
        let md = std::fs::symlink_metadata(&path)?;
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let active = Arc::new(AtomicUsize::new(0));
        let sock_path = path.clone();
        let join = std::thread::Builder::new()
            .name("rawaccel-ipc".into())
            .spawn(move || {
                if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    accept_loop(listener, shared, input_gid, stop2, active, &sock_path);
                })) {
                    eprintln!("[rawaccel] ipc thread aborted: {e:?}");
                }
            })
            .context("cannot spawn IPC thread")?;

        Ok(Self {
            stop,
            join: Some(join),
            path,
            dev: md.dev(),
            ino: md.ino(),
            _lock: lock,
            _input_gid: input_gid,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if let Ok(md) = std::fs::symlink_metadata(&self.path) {
            if md.dev() == self.dev && md.ino() == self.ino && md.file_type().is_socket() {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

fn accept_loop(
    listener: UnixListener,
    shared: Arc<Mutex<Shared>>,
    input_gid: Option<libc::gid_t>,
    stop: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    sock_path: &Path,
) {
    let lfd = listener.as_raw_fd();
    let mut last_err_log = Instant::now() - Duration::from_secs(10);
    while !stop.load(Ordering::Relaxed) {
        let mut pfd = libc::pollfd {
            fd: lfd,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, 200) };
        if rc < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if last_err_log.elapsed() >= Duration::from_secs(5) {
                eprintln!("[rawaccel] IPC poll error: {e}");
                last_err_log = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        if rc == 0 {
            continue;
        }
        if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            break;
        }
        loop {
            match listener.accept() {
                Ok((stream, _addr)) => {
                    let allowed = peer_cred(&stream)
                        .map(|c| peer_allowed(&c, input_gid))
                        .unwrap_or(false);
                    if !allowed {
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                        continue;
                    }
                    let prev = active.fetch_add(1, Ordering::Relaxed);
                    if prev >= MAX_CLIENTS {
                        active.fetch_sub(1, Ordering::Relaxed);
                        let mut s = stream;
                        let _ = s.set_write_timeout(Some(Duration::from_millis(200)));
                        let _ = s.write_all(b"{\"ok\":false,\"error\":\"server busy\"}\n");
                        continue;
                    }
                    let guard = ClientGuard(active.clone());
                    let shared2 = shared.clone();
                    let spawn = std::thread::Builder::new().name("rawaccel-ipc-client".into()).spawn(move || {
                        let _guard = guard;
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            handle_client(stream, shared2);
                        }));
                    });
                    if spawn.is_err() {
                        // guard dropped here, slot released
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if last_err_log.elapsed() >= Duration::from_secs(5) {
                        eprintln!(
                            "[rawaccel] IPC accept error on {}: {e}",
                            sock_path.display()
                        );
                        last_err_log = Instant::now();
                    }
                    std::thread::sleep(Duration::from_millis(100));
                    break;
                }
            }
        }
    }
}

fn write_resp(stream: &mut UnixStream, text: &str) {
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.flush();
}

fn json_err(stream: &mut UnixStream, msg: &str) {
    let v = serde_json::json!({ "ok": false, "error": msg });
    write_resp(stream, &(v.to_string() + "\n"));
}

fn json_ok(stream: &mut UnixStream, msg: &str) {
    let v = serde_json::json!({ "ok": true, "message": msg });
    write_resp(stream, &(v.to_string() + "\n"));
}

fn handle_client(mut stream: UnixStream, shared: Arc<Mutex<Shared>>) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let deadline = Instant::now() + REQUEST_DEADLINE;

    let mut line: Vec<u8> = Vec::with_capacity(64);
    let mut byte = [0u8; 1];
    let mut complete = false;
    while line.len() < MAX_LINE {
        if Instant::now() >= deadline {
            json_err(&mut stream, "request timeout");
            return;
        }
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                if byte[0] == b'\n' {
                    complete = true;
                    break;
                }
                line.push(byte[0]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                json_err(&mut stream, "request timeout");
                return;
            }
            Err(_) => return,
        }
    }
    if !complete {
        if line.len() >= MAX_LINE {
            json_err(&mut stream, "command too long");
        } else if !line.is_empty() {
            json_err(&mut stream, "incomplete command");
        }
        return;
    }
    if line.ends_with(b"\r") {
        line.pop();
    }
    let cmd = String::from_utf8_lossy(&line).into_owned();

    match cmd.as_str() {
        "ping" => {
            write_resp(&mut stream, "pong\n");
            return;
        }
        "status" => {
            let s = shared.lock().unwrap_or_else(|e| e.into_inner());
            write_resp(&mut stream, &(s.status_json() + "\n"));
            return;
        }
        "latency" => {
            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
            let snap = s.latency_json();
            s.latency_reset_generation = s.latency_reset_generation.wrapping_add(1);
            write_resp(&mut stream, &(snap + "\n"));
            return;
        }
        "reload" => {
            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
            match s.reload_from_disk() {
                Ok(()) => {
                    drop(s);
                    println!("[rawaccel] config reloaded via IPC");
                    write_resp(&mut stream, "ok\n");
                }
                Err(e) => {
                    drop(s);
                    write_resp(&mut stream, &format!("error: {e}\n"));
                }
            }
            return;
        }
        "active" => {
            let s = shared.lock().unwrap_or_else(|e| e.into_inner());
            write_resp(&mut stream, &(s.cfg.active_profile.clone() + "\n"));
            return;
        }
        "get" => {
            let s = shared.lock().unwrap_or_else(|e| e.into_inner());
            match s.cfg.active_profile() {
                Some(p) => match serde_json::to_string(&p.prof) {
                    Ok(j) => write_resp(&mut stream, &(j + "\n")),
                    Err(e) => write_resp(&mut stream, &format!("error: {e}\n")),
                },
                None => write_resp(&mut stream, "error: no active profile\n"),
            }
            return;
        }
        "devices" => {
            let s = shared.lock().unwrap_or_else(|e| e.into_inner());
            if s.devices.is_empty() {
                write_resp(&mut stream, "none\n");
            } else {
                let mut out = String::new();
                for d in &s.devices {
                    out.push_str(&format!("{} ({}) [{}]\n", d.name, d.path, d.device_id));
                }
                write_resp(&mut stream, &out);
            }
            return;
        }
        _ => {}
    }

    if let Some(rest) = cmd
        .strip_prefix("set_active_app")
        .and_then(|r| if r.is_empty() { Some("") } else { r.strip_prefix(' ') })
    {
        let mut app = sanitize_app_class(rest);
        if app == "none" {
            app.clear();
        }
        {
            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
            s.set_active_app(app);
        }
        json_ok(&mut stream, "active app updated");
        return;
    }
    if let Some(rest) = cmd.strip_prefix("set_active_profile ") {
        let name = rest.trim();
        if name.is_empty() {
            json_err(&mut stream, "usage: set_active_profile <name>");
            return;
        }
        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
        match s.set_active_profile(name) {
            Ok(()) => json_ok(&mut stream, "active profile updated"),
            Err(e) => json_err(&mut stream, &e.to_string()),
        }
        return;
    }
    if let Some(rest) = cmd.strip_prefix("set_config ") {
        let sz = rest.trim();
        let body_len = match sz.parse::<usize>() {
            Ok(n) if n > 0 && n <= MAX_CONFIG_PUSH_BYTES => n,
            _ => {
                json_err(&mut stream, "invalid config payload size");
                return;
            }
        };
        let body_deadline = Instant::now() + BODY_DEADLINE;
        let mut body = Vec::with_capacity(body_len.min(65536));
        let mut buf = [0u8; 8192];
        while body.len() < body_len {
            let now = Instant::now();
            if now >= deadline || now >= body_deadline {
                json_err(&mut stream, "config body timeout");
                return;
            }
            let want = buf.len().min(body_len - body.len());
            match stream.read(&mut buf[..want]) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        if body.len() != body_len {
            json_err(&mut stream, "incomplete config payload");
            return;
        }
        let text = match String::from_utf8(body) {
            Ok(t) => t,
            Err(_) => {
                json_err(&mut stream, "config payload is not UTF-8");
                return;
            }
        };
        let result: Result<()> = (|| {
            let errors = rawaccel_core::config::validate_config_json(&text)?;
            if !errors.is_empty() {
                bail!("invalid config: {}", errors.join("; "));
            }
            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
            s.push_config_json(&text)
        })();
        match result {
            Ok(()) => {
                println!("[rawaccel] config pushed via IPC");
                json_ok(&mut stream, "config saved and applied");
            }
            Err(e) => json_err(&mut stream, &e.to_string()),
        }
        return;
    }

    if let Some(resp) = hidpp_command(&cmd) {
        write_resp(&mut stream, &resp);
        return;
    }

    json_err(&mut stream, "unknown command");
}

#[cfg(target_os = "linux")]
fn hidpp_command(cmd: &str) -> Option<String> {
    use crate::hidpp_transport as h;
    if cmd == "hidraw" {
        let devs = h::scan_logitech_hidraw();
        if devs.is_empty() {
            return Some("none\n".to_string());
        }
        let mut out = String::new();
        for (p, info) in devs {
            out.push_str(&format!(
                "{} vendor={:04x} product={:04x} name={}\n",
                p,
                info.vendor as u16,
                info.product as u16,
                h::hidraw_name(&p)
            ));
        }
        return Some(out);
    }
    if cmd == "hidpp-status" {
        let devs = h::scan_logitech_hidraw();
        if devs.is_empty() {
            return Some("none\n".to_string());
        }
        let mut out = String::new();
        for (p, _) in devs {
            match h::query_basic_status(&p) {
                Ok(st) => {
                    out.push_str(&format!(
                        "path={} name={} dev_index={} dpi={:?} rate_ms={:?} rate_hz={:?} rate_supported_hz={:?} dpi_list={:?}\n",
                        st.path,
                        h::hidraw_name(&st.path),
                        st.device_index,
                        st.dpi,
                        st.report_rate_ms,
                        st.report_rate_hz,
                        st.report_rate_supported_hz,
                        st.dpi_list
                    ));
                }
                Err(e) => out.push_str(&format!("path={} error={}\n", p, e)),
            }
        }
        return Some(out);
    }
    if cmd == "hidpp-info" {
        use rawaccel_core::logitech::{feature_name, HidppLiftOffDistance};
        let mut arr = Vec::new();
        for (p, info) in h::scan_logitech_hidraw() {
            match h::query_basic_status(&p) {
                Ok(st) => {
                    let battery = if st.connected {
                        h::query_battery(&p).ok().flatten()
                    } else {
                        None
                    };
                    let features: Vec<serde_json::Value> = st
                        .features
                        .iter()
                        .map(|f| {
                            serde_json::json!({
                                "id": f.feature_id,
                                "name": feature_name(f.feature_id).to_ascii_lowercase(),
                                "index": f.index,
                                "flags": f.flags,
                                "version": f.version,
                            })
                        })
                        .collect();
                    let records: Vec<serde_json::Value> = st
                        .firmware_records
                        .iter()
                        .map(|r| {
                            serde_json::json!({
                                "level": r.level,
                                "name": r.name,
                                "major": r.major,
                                "minor": r.minor,
                                "build": r.build,
                                "transport_flags": r.transport_flags,
                                "model_id": r.model_id,
                                "extras_hex": r.extras_hex,
                            })
                        })
                        .collect();
                    let slots: Vec<serde_json::Value> = st
                        .pairing_slots
                        .iter()
                        .map(|s| {
                            serde_json::json!({
                                "slot": s.slot,
                                "occupied": s.occupied,
                                "pid": s.pid,
                                "connection_type": s.connection_type,
                                "name": s.name,
                                "serial": s.serial,
                            })
                        })
                        .collect();
                    let lod_name = st
                        .lift_off_distance
                        .and_then(HidppLiftOffDistance::from_code)
                        .map(|d| d.as_str());
                    arr.push(serde_json::json!({
                        "path": p,
                        "sysfs_name": h::hidraw_name(&p),
                        "vendor": info.vendor as u16,
                        "product": info.product as u16,
                        "connected": st.connected,
                        "protocol_version": st.protocol_version,
                        "device_index": st.device_index,
                        "name": st.name,
                        "friendly_name": st.friendly_name,
                        "serial": st.serial,
                        "unit_id": st.unit_id,
                        "model_id": st.model_id,
                        "firmware_version": st.firmware_version,
                        "firmware_name": st.firmware_name,
                        "firmware_major": st.firmware_major,
                        "firmware_minor": st.firmware_minor,
                        "firmware_build": st.firmware_build,
                        "transport_flags": st.transport_flags,
                        "device_kind": st.device_kind,
                        "firmware_records": records,
                        "features": features,
                        "dpi": {
                            "current": st.dpi,
                            "list": st.dpi_list,
                            "min": st.dpi_min,
                            "max": st.dpi_max,
                            "supports_lift_off_distance": st.supports_lift_off_distance,
                            "lift_off_distance": st.lift_off_distance,
                            "lift_off_distance_name": lod_name,
                        },
                        "report_rate": {
                            "hz": st.report_rate_hz,
                            "ms": st.report_rate_ms,
                            "supported_hz": st.report_rate_supported_hz,
                        },
                        "pairing_slots": slots,
                        "battery": battery.map(|(level, status)| serde_json::json!({
                            "level": level, "status": status
                        })),
                    }));
                }
                Err(e) => arr.push(serde_json::json!({
                    "path": p, "error": e.to_string()
                })),
            }
        }
        return Some(
            serde_json::to_string(&arr).unwrap_or_else(|_| "[]".into()) + "\n",
        );
    }
    if cmd == "receivers" {
        use rawaccel_core::logitech::is_logitech_receiver_product;
        let mut arr = Vec::new();
        for (p, info) in h::scan_logitech_hidraw() {
            if !is_logitech_receiver_product(info.product as u16) {
                continue;
            }
            let slots = h::query_receiver_slots(&p).unwrap_or_default();
            let slots_json: Vec<serde_json::Value> = slots
                .iter()
                .map(|s| {
                    serde_json::json!({
                        "slot": s.slot,
                        "occupied": s.occupied,
                        "pid": s.pid,
                        "connection_type": s.connection_type,
                        "name": s.name,
                        "serial": s.serial,
                    })
                })
                .collect();
            arr.push(serde_json::json!({
                "path": p,
                "name": h::hidraw_name(&p),
                "vendor": info.vendor as u16,
                "product": info.product as u16,
                "max_paired_devices": rawaccel_core::logitech::logitech_receiver_max_paired_devices(info.product as u16),
                "slots": slots_json,
            }));
        }
        return Some(
            serde_json::to_string(&arr).unwrap_or_else(|_| "[]".into()) + "\n",
        );
    }
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    if parts.is_empty() {
        return None;
    }
    let parse_target = |parts: &[&str], at: usize| -> Result<Option<u8>, String> {
        if parts.len() <= at {
            return Ok(None);
        }
        parts[at]
            .parse::<u8>()
            .map(Some)
            .map_err(|_| "error: invalid device index\n".to_string())
    };
    match parts[0] {
        "set-dpi" | "hidpp-set-dpi" => {
            if parts.len() != 3 && parts.len() != 4 {
                return Some(
                    "error: usage hidpp-set-dpi <hidraw_path> <dpi> [device-index]\n".into(),
                );
            }
            let Ok(dpi) = parts[2].parse::<u16>() else {
                return Some("error: invalid dpi\n".into());
            };
            if dpi == 0 || dpi > 32000 {
                return Some("error: dpi out of range (1-32000)\n".into());
            }
            let target = match parse_target(&parts, 3) {
                Ok(t) => t,
                Err(e) => return Some(e),
            };
            Some(match h::set_dpi_at(parts[1], dpi, target) {
                Ok(true) => "ok\n".into(),
                Ok(false) => "error: not supported\n".into(),
                Err(e) => format!("error: {e}\n"),
            })
        }
        "set-rate-hz" | "hidpp-set-rate" | "hidpp-set-polling-rate"
        | "hidpp-set-report-rate" => {
            if parts.len() != 3 && parts.len() != 4 {
                return Some(
                    "error: usage hidpp-set-rate <hidraw_path> <hz> [device-index]\n".into(),
                );
            }
            let Ok(hz) = parts[2].parse::<u32>() else {
                return Some("error: invalid hz\n".into());
            };
            if !matches!(hz, 125 | 250 | 500 | 1000 | 2000 | 4000 | 8000) {
                return Some(
                    "error: polling rate must be one of 125, 250, 500, 1000, 2000, 4000, 8000 Hz\n"
                        .into(),
                );
            }
            let target = match parse_target(&parts, 3) {
                Ok(t) => t,
                Err(e) => return Some(e),
            };
            Some(match h::set_report_rate_hz_at(parts[1], hz, target) {
                Ok(true) => "ok\n".into(),
                Ok(false) => "error: not supported\n".into(),
                Err(e) => format!("error: {e}\n"),
            })
        }
        "set-rate" => {
            if parts.len() != 3 && parts.len() != 4 {
                return Some("error: usage set-rate <hidraw_path> <ms>\n".into());
            }
            let Ok(ms) = parts[2].parse::<u8>() else {
                return Some("error: invalid ms\n".into());
            };
            if !(1..=8).contains(&ms) {
                return Some("error: ms must be in 1..8\n".into());
            }
            let target = match parse_target(&parts, 3) {
                Ok(t) => t,
                Err(e) => return Some(e),
            };
            Some(match h::set_report_rate_ms_at(parts[1], ms, target) {
                Ok(true) => "ok\n".into(),
                Ok(false) => "error: not supported\n".into(),
                Err(e) => format!("error: {e}\n"),
            })
        }
        "hidpp-set-lod" | "set-lod" => {
            if parts.len() != 3 && parts.len() != 4 {
                return Some(
                    "error: usage hidpp-set-lod <hidraw_path> <low|medium|high> [device-index]\n"
                        .into(),
                );
            }
            let Some(distance) =
                rawaccel_core::logitech::HidppLiftOffDistance::parse(parts[2])
            else {
                return Some("error: lift-off distance must be low, medium, or high\n".into());
            };
            let target = match parse_target(&parts, 3) {
                Ok(t) => t,
                Err(e) => return Some(e),
            };
            Some(match h::set_lift_off_distance_at(parts[1], distance, target) {
                Ok(true) => "ok\n".into(),
                Ok(false) => "error: not supported\n".into(),
                Err(e) => format!("error: {e}\n"),
            })
        }
        "battery" => {
            if parts.len() != 2 {
                return Some("error: usage battery <hidraw_path>\n".into());
            }
            Some(match h::query_battery(parts[1]) {
                Ok(Some((level, status))) => format!("level={level} status={status}\n"),
                Ok(None) => "none\n".into(),
                Err(e) => format!("error: {e}\n"),
            })
        }
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
fn hidpp_command(_cmd: &str) -> Option<String> {
    None
}
