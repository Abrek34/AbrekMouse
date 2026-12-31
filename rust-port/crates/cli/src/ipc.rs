use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// IPC socket search order: explicit override, the new secure daemon path,
/// then the legacy Rust daemon paths during the transition.
pub fn socket_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    if let Ok(p) = std::env::var("RAWACCEL_SOCKET") {
        if !p.is_empty() {
            push(PathBuf::from(p));
        }
    }
    let rt = std::env::var("XDG_RUNTIME_DIR").ok().filter(|s| !s.is_empty());
    if let Some(rt) = &rt {
        push(PathBuf::from(rt).join("rawaccel-rust.sock"));
    }
    push(PathBuf::from("/run/rawaccel-rust.sock"));
    // Transitional compatibility with older Rust daemons and the C++ port.
    if let Some(rt) = &rt {
        push(PathBuf::from(rt).join("rawaccel.sock"));
    }
    push(PathBuf::from("/run/rawaccel.sock"));
    out
}

fn connect_error(path: &std::path::Path, err: &std::io::Error) -> String {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        format!(
            "{}: {err} — 'input' grubu üyeliği için oturumu kapatıp açın (veya sudo kullanın)",
            path.display()
        )
    } else {
        format!("{}: {err}", path.display())
    }
}

#[derive(Debug)]
pub enum IpcError {
    /// No socket answered (none exist or connect refused).
    Unreachable(String),
    /// Connected, but the request/response failed.
    Io(String),
}

impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IpcError::Unreachable(s) | IpcError::Io(s) => write!(f, "{s}"),
        }
    }
}

fn connect_with_timeout(path: &std::path::Path, timeout: Duration) -> std::io::Result<UnixStream> {
    // UnixStream::connect has no timeout knob; a UNIX socket connect is
    // effectively immediate on Linux unless the backlog is full.  The read and
    // write timeouts below bound the rest of the exchange.
    let stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    Ok(stream)
}

pub fn send_raw(request: &[u8], timeout: Duration) -> Result<String, IpcError> {
    let mut last = String::from("no socket candidates");
    let mut permission_denied: Option<String> = None;
    for p in socket_candidates() {
        match connect_with_timeout(&p, timeout) {
            Ok(mut stream) => {
                if let Err(e) = stream.write_all(request) {
                    return Err(IpcError::Io(format!("{}: write failed: {e}", p.display())));
                }
                let _ = stream.shutdown(std::net::Shutdown::Write);
                let mut out = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    match stream.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            out.extend_from_slice(&buf[..n]);
                            if out.len() > 16 * 1024 * 1024 {
                                return Err(IpcError::Io("daemon response exceeds 16 MB".into()));
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            return Err(IpcError::Io(format!("{}: read failed: {e}", p.display())))
                        }
                    }
                }
                return Ok(String::from_utf8_lossy(&out).into_owned());
            }
            Err(e) => {
                let msg = connect_error(&p, &e);
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    // Do not let a later stale/missing fallback (e.g. ECONNREFUSED
                    // on a lower-priority path) hide the real permission error.
                    permission_denied.get_or_insert(msg);
                } else {
                    last = msg;
                }
            }
        }
    }
    Err(IpcError::Unreachable(permission_denied.unwrap_or(last)))
}

pub fn query(cmd: &str) -> Result<String, IpcError> {
    query_timeout(cmd, Duration::from_secs(20))
}

pub fn query_timeout(cmd: &str, timeout: Duration) -> Result<String, IpcError> {
    let mut req = String::with_capacity(cmd.len() + 1);
    req.push_str(cmd);
    req.push('\n');
    let resp = send_raw(req.as_bytes(), timeout)?;
    Ok(resp.trim_end().to_string())
}

pub fn push_config(json: &str) -> Result<String, IpcError> {
    let head = format!("set_config {}\n", json.len());
    let mut req = Vec::with_capacity(head.len() + json.len());
    req.extend_from_slice(head.as_bytes());
    req.extend_from_slice(json.as_bytes());
    let resp = send_raw(&req, Duration::from_secs(20))?;
    Ok(resp.trim_end().to_string())
}

pub fn response_ok(resp: &str) -> bool {
    resp.trim() == "ok" || resp.contains("\"ok\":true") || resp.contains("\"ok\": true")
}

pub fn response_rejected(resp: &str) -> bool {
    resp.contains("\"ok\":false")
        || resp.contains("\"ok\": false")
        || resp.starts_with("error")
        || resp.contains("\"error\"")
}

/// True when any candidate socket path exists on disk (even if dead).
pub fn any_socket_exists() -> bool {
    socket_candidates().iter().any(|p| p.exists())
}

/// Probe the daemon liveness through the IPC `status` command.
/// Returns `(running, status_json, last_error)`.
pub fn probe_status() -> (bool, Option<serde_json::Value>, String) {
    match query_timeout("status", Duration::from_secs(2)) {
        Ok(resp) => match serde_json::from_str::<serde_json::Value>(&resp) {
            Ok(v) => (true, Some(v), String::new()),
            Err(e) => (false, None, format!("invalid status JSON: {e}")),
        },
        Err(e) => (false, None, e.to_string()),
    }
}
