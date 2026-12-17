// ── Daemon communication: PID lookup, status display, signal sending ──────────
#include <sys/socket.h>
#include <sys/un.h>
#include <grp.h>
#include <unistd.h>
#include <cerrno>
#include <climits>
#include <charconv>
#include <cstring>

/// True when the running process lacks the `input` group even if the account
/// is a member in /etc/group — the state right after installation when the
/// desktop session has not been re-logged yet.  Daemon socket and hidraw
/// nodes are group input (0660), so IPC fails with EACCES in that state.
static bool process_missing_input_group() {
    struct group* g = getgrnam("input");
    if (!g) return false;
    if (getegid() == g->gr_gid) return false;
    const int count = getgroups(0, nullptr);
    if (count <= 0) return true;
    std::vector<gid_t> groups(static_cast<size_t>(count));
    if (getgroups(count, groups.data()) < 0) return false;
    return std::find(groups.begin(), groups.end(), g->gr_gid) == groups.end();
}

// ── KDE / libinput acceleration detection ────────────────────────────────────

/// Returns true if the current desktop session is KDE Plasma.
static bool is_kde_session() {
    const char* desktop = std::getenv("XDG_CURRENT_DESKTOP");
    if (desktop && (strstr(desktop, "KDE") || strstr(desktop, "plasma")))
        return true;
    const char* session = std::getenv("DESKTOP_SESSION");
    if (session && (strstr(session, "plasma") || strstr(session, "kde")))
        return true;
    return false;
}

/// Returns true if the current session is Wayland.
static bool is_wayland_session() {
    const char* wt = std::getenv("WAYLAND_DISPLAY");
    if (wt && wt[0] != '\0') return true;
    const char* xdg_st = std::getenv("XDG_SESSION_TYPE");
    if (xdg_st && strcmp(xdg_st, "wayland") == 0) return true;
    return false;
}

/// Check KDE's kwinrc to see if pointer acceleration is set to flat/none.
/// Returns:
///   0 = acceleration is disabled (flat) — OK
///   1 = acceleration is enabled / not flat — WARNING
///  -1 = cannot determine (kwinrc not found or key missing)
static int kde_libinput_accel_state() {
    // kwinrc location: $XDG_CONFIG_HOME/kwinrc  or  ~/.config/kwinrc
    std::string kwinrc_path;
    const char* xdg_cfg = std::getenv("XDG_CONFIG_HOME");
    if (xdg_cfg && xdg_cfg[0] != '\0') {
        kwinrc_path = std::string(xdg_cfg) + "/kwinrc";
    } else {
        const char* home = std::getenv("HOME");
        if (!home || home[0] == '\0') return -1;
        kwinrc_path = std::string(home) + "/.config/kwinrc";
    }

    FILE* f = fopen(kwinrc_path.c_str(), "r");
    if (!f) return -1;

    // Scan for [Libinput] section and PointerAcceleration key
    bool in_libinput = false;
    // M-BUG-6: real kwinrc lines are short, but a long nested device section
    // header (e.g. "[Libinput][3][1133][50498][Logitech ... (RawAccel)]") plus a
    // long key=value can exceed 512 bytes; fgets would truncate mid-pair and the
    // key would be mis-read.  Generous limit that still bounds hostile files.
    char line[8192];
    int result = -1;
    while (fgets(line, sizeof(line), f)) {
        // Strip newline
        size_t len = strlen(line);
        while (len > 0 && (line[len-1] == '\n' || line[len-1] == '\r'))
            line[--len] = '\0';

        if (line[0] == '[') {
            // L15-C1 (CRIT): the section test used to be
            //   strncmp(line, "[Libinput]", 10) == 0 && line[10] == ']'
            // which can NEVER be true: "[Libinput]" is exactly 10 bytes, so
            // line[10] is the NUL terminator, not ']'.  The warning bar was
            // dead code — a user running KDE with adaptive libinput
            // acceleration never saw the double-acceleration warning.
            // Correct: the prefix match IS the whole test.
            in_libinput = (strncmp(line, "[Libinput]", 10) == 0);
            continue;
        }
        if (!in_libinput) continue;

        // PointerAccelerationProfile=1  (1=flat/none, 2=adaptive)
        if (strncmp(line, "PointerAccelerationProfile=", 27) == 0) {
            // BUG-6: atoi() invokes UB on out-of-range input (a malicious
            // kwinrc with "1e26" would propagate UB through the GUI).
            // strtol with explicit range/errno handling is safe.
            errno = 0;
            char* end = nullptr;
            long val = strtol(line + 27, &end, 10);
            int v = (end != line + 27 && errno == 0 &&
                     val >= INT_MIN && val <= INT_MAX) ? (int)val : 0;
            // 1 = flat (disabled) — good; 2 = adaptive (enabled) — bad
            result = (v == 1) ? 0 : 1;
        }
        // PointerAcceleration=0  (0 = no extra gain on top of flat)
        if (strncmp(line, "PointerAcceleration=", 20) == 0) {
            // BUG-16: atof() invokes UB on out-of-range input (C99 7.20.1.1).
            // A malicious kwinrc with "PointerAcceleration=1e1000" would
            // propagate UB through the GUI.  Use strtod + errno check; treat
            // unparseable / non-finite values as "non-zero" (i.e. accel on).
            errno = 0;
            char* end = nullptr;
            double val = std::strtod(line + 20, &end);
            bool parsed = (end != line + 20 && errno == 0 && std::isfinite(val));
            // A near-zero PointerAcceleration with flat profile is fine
            if (result == 0 && (!parsed || std::fabs(val) > 0.05)) result = 1;
        }
    }
    fclose(f);
    return result;
}

/// Candidate IPC socket paths.  Same rationale as in cli/main.cpp:
/// when the daemon is a *system* service it doesn't have XDG_RUNTIME_DIR
/// set so it lands on /run/rawaccel.sock, while the GUI is started from a
/// user session that *does* have XDG_RUNTIME_DIR — without walking both,
/// the GUI's IPC reload silently failed and fell back to SIGHUP (which
/// itself fails with EPERM against a root daemon).
static std::vector<std::string> daemon_sock_candidates() {
    std::vector<std::string> v;
    const char* xdg = std::getenv("XDG_RUNTIME_DIR");
    if (xdg && xdg[0] != '\0') v.push_back(std::string(xdg) + "/rawaccel.sock");
    v.push_back("/run/rawaccel.sock");
    return v;
}

/// CLOCK_MONOTONIC_RAW milliseconds — the same clock the daemon uses for
/// telem_wall_ms (P121/BUG-06).  Defined once here so the mouse-test popup and
/// the main-window live poll cannot drift onto different clock sources.
double gui_now_mono_raw_ms() {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC_RAW, &ts);
    return static_cast<double>(ts.tv_sec) * 1000.0 +
           static_cast<double>(ts.tv_nsec) / 1e6;
}

/// True if any candidate IPC socket file exists on disk.  Cheap (stat-only):
/// lets tick-driven callers skip the IPC entirely — and its socket timeouts —
/// when the daemon is down (BUG-05 / BUG-10).
static bool daemon_socket_exists() {
    for (const auto& s : daemon_sock_candidates())
        if (access(s.c_str(), F_OK) == 0) return true;
    return false;
}

/// Raw IPC send: connect, write the full request bytes, read the response.
/// `timeout_ms` bounds BOTH the send and receive timeouts (default 150 ms —
/// deliberately smaller than the GUI's 250 ms telemetry tick, so a dead-but-
/// listening daemon can never wedge the main thread for 2×1 s, BUG-05).
/// The config-push RPC uses a much longer timeout because the daemon serves
/// set_config only after fsync'ing a root-owned file.
///
/// Response-end detection (BUG-06): the daemon terminates every reply with a
/// single '\n' (one JSON line per response), so the reader stops at the
/// newline or at a clean peer close — NOT when the socket timeout fires.  A
/// positive read that times out mid-line is treated as "incomplete" and
/// discarded, so a truncated JSON is never parsed (each call also builds a
/// fresh local buffer, so nothing carries over to the next tick).
/// Returns an empty string on failure.
static std::string daemon_ipc_send_raw(const std::string& req, int timeout_ms = 150) {
    for (const auto& sock : daemon_sock_candidates()) {
        int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
        if (fd < 0) continue;

        struct timeval tv;
        tv.tv_sec  = timeout_ms / 1000;
        tv.tv_usec = (timeout_ms % 1000) * 1000;
        // P-SOCK: a failed setsockopt (invalid fd/socket type) leaves the
        // socket with unbounded timeouts — a wedged daemon could then block
        // the GUI's main thread indefinitely.  Fail the candidate loudly.
        if (setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv)) != 0 ||
            setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv)) != 0) {
            close(fd);
            continue;
        }

        sockaddr_un addr{};
        addr.sun_family = AF_UNIX;
        if (sock.size() >= sizeof(addr.sun_path)) { close(fd); continue; }
        strncpy(addr.sun_path, sock.c_str(), sizeof(addr.sun_path) - 1);
        if (connect(fd, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) != 0) {
            close(fd); continue; // try the next candidate
        }

        // Send the full request, tolerating partial sends and EINTR (loop until done or real error).
        // An incomplete payload would otherwise be rejected by the daemon's
        // "incomplete config payload" guard even though retrying here is trivial.
        const char* p = req.data();
        size_t left = req.size();
        while (left > 0) {
            ssize_t w = send(fd, p, left, MSG_NOSIGNAL);
            if (w < 0) {
                if (errno == EINTR) continue; // interrupted — retry
                break; // real error / timeout / peer closed
            }
            if (w == 0) break; // peer closed
            p += w;
            left -= (size_t)w;
        }
        if (left > 0) { close(fd); continue; } // could not send fully — next candidate

        // Read until the newline-terminated response.  The 4 MiB cap is far
        // beyond any real payload (status + many devices + LUT) but keeps
        // memory bounded on a misbehaving peer.
        constexpr size_t MAX_IPC_RESPONSE_BYTES = 4 * 1024 * 1024;
        std::string resp;
        resp.reserve(8192);
        char buf[4096];
        bool complete = false;
        while (resp.size() < MAX_IPC_RESPONSE_BYTES) {
            ssize_t n = recv(fd, buf, sizeof(buf), 0);
            if (n == 0) { complete = true; break; } // peer closed — clean EOF
            // R12-EINTR: mirror the send loop — a signal (e.g. SIGCHLD reaping
            // a pkexec child) must not discard a perfectly good response.
            if (n < 0 && errno == EINTR) continue;
            if (n < 0)  break;                      // timeout / error — incomplete
            resp.append(buf, (size_t)n);
            if (resp.find('\n') != std::string::npos) { complete = true; break; }
        }
        close(fd);
        // T47-B1: an incomplete/timeout response must NOT end the failover —
        // a dead-but-listening XDG shadow socket would otherwise mask the
        // real daemon on /run (daemon_running/status false negatives).
        if (!complete) continue; // try the next candidate
        return resp;
    }
    return {};
}

/// Send a one-line command to the daemon socket and return the response.
/// Returns an empty string on failure.
static std::string daemon_ipc_query(const std::string& cmd, int timeout_ms = 150) {
    return daemon_ipc_send_raw(cmd + "\n", timeout_ms);
}

/// P-APP: report the currently focused application's WM_CLASS (lowercased) to
/// the daemon so app-scoped profiles (`match_app`) can be live-applied.  The
/// daemon stashes the value on the loop thread and re-applies profiles only
/// when the app actually changed.  Empty string = "no app focused".
/// Returns true only if the daemon acknowledged the report ("ok":true).
/// false = the one-shot 150 ms report timed out (busy serial IPC server) or the
/// daemon is down — the caller may schedule a bounded retry.
static bool daemon_ipc_set_active_app(const std::string& wm_class) {
    std::string norm;
    norm.reserve(wm_class.size());
    for (char c : wm_class) {
        // Keep it to safe ASCII: WM_CLASS class is lowercase ASCII already, but
        // guard against hostile/spread values from the compositor.  R8-DIGIT:
        // digits MUST survive (e.g. WM_CLASS "1password") — dropping them made
        // digit-containing classes unmatchable by the daemon's match_app.
        if (c >= 'a' && c <= 'z') norm.push_back(c);
        else if (c >= 'A' && c <= 'Z') norm.push_back(static_cast<char>(c + ('a' - 'A')));
        else if (c >= '0' && c <= '9') norm.push_back(c);
        else if (c == '.' || c == '_' || c == '-' || c == '/' || c == '@')
            norm.push_back(c);
        // anything else dropped — substring matching in the daemon only ever
        // sees a trimmed, URL-safe-ish class token.
    }
    return daemon_ipc_query("set_active_app " + (norm.empty() ? std::string("none") : norm),
                             /*timeout_ms=*/150)
               .find("\"ok\":true") != std::string::npos;
}

/// Push the full config to the daemon over IPC (the daemon's "set_config" RPC).
/// The daemon persists it to ITS OWN config path — a root systemd daemon writes
/// /etc/rawaccel/settings.json even though the GUI's working copy lives in the
/// user's ~/.config — and live-applies it.  Uses a 5 s timeout: the daemon
/// blocks only until it has fsync'd its root-owned config file (that path was
/// tighter than 100 ms in the original design).  Works for any input-group user.
/// Returns 1 = acknowledged ("ok":true), 0 = responded but REJECTED
/// ("ok":false — the running daemon kept its old config), -1 = no usable
/// response (daemon down, pre-RPC daemon binary, or 5 s timeout).  The caller
/// must NOT treat 0 like "no response": a SIGHUP fallback on 0 would make a
/// root systemd daemon re-read its own STALE config file and fake success.
int daemon_ipc_push_config(const std::string& json, std::string* resp_out) {
    std::string req = "set_config " + std::to_string(json.size()) + "\n" + json;
    std::string resp = daemon_ipc_send_raw(req, 5000);
    if (resp_out) *resp_out = resp;
    if (resp.find("\"ok\":true") != std::string::npos) return 1;
    if (resp.find("\"ok\":false") != std::string::npos) return 0;
    return -1;
}

bool daemon_send_signal(int sig, std::string* err_out);  // fwd (defined below)

// ── Async push (main-thread offload) ─────────────────────────────────────────
// The set_config RPC can block for seconds (root daemon fsync).  Running it
// on the GTK main thread freezes the whole window, so it is moved to a helper
// thread; the status-line feedback (applied / rejected / daemon down) is
// posted back via g_idle_add and the UI degrades gracefully instead of
// blocking.  A monotonically increasing AppState::push_gen drops stale
// results when the user saves again before a previous push finished.
struct DaemonPushTask {
    AppState*   S = nullptr;
    int         gen = 0;
    std::string json;
    std::string config_path;
    std::string dup_warn;
    int         push_rc = -1;
    std::string push_resp;
    bool        applied = false;
    bool        sighup_fallback = false;
};

static gpointer daemon_push_thread(gpointer data) {
    auto* t = static_cast<DaemonPushTask*>(data);
    std::string resp;
    t->push_rc = daemon_ipc_push_config(t->json, &resp);
    t->push_resp = resp;
    t->applied = (t->push_rc == 1);
    t->sighup_fallback = false;
    // SIGHUP fallback ONLY for "no response" (pre-RPC daemon binary /
    // daemon busy / daemon down).  On an explicit REJECTION a SIGHUP would
    // make a root systemd daemon re-read its own STALE config file and
    // fake success — keep the honest error instead.
    if (t->push_rc < 0) {
        std::string sig_err;
        t->applied = daemon_send_signal(SIGHUP, &sig_err);
        t->sighup_fallback = t->applied;
    }
    auto* t2 = new DaemonPushTask();
    *t2 = std::move(*t);
    delete t;
    g_idle_add(+[](gpointer p) -> gboolean {
        auto* r = static_cast<DaemonPushTask*>(p);
        AppState* S = r->S;
        // A newer save supersedes this one — never overwrite its result.
        if (r->gen != S->push_gen || S->window_destroyed) {
            delete r;
            return G_SOURCE_REMOVE;
        }
        const bool rejected = (r->push_rc == 0);
        std::string status_msg;
        if (r->applied && !r->sighup_fallback) {
            status_msg = trf("Applied & reloaded: %s", r->config_path.c_str());
        } else if (r->applied && r->sighup_fallback) {
            // SIGHUP only makes the daemon re-read its OWN config at
            // /etc/rawaccel/settings.json — not the GUI's config file.
            status_msg = trf("Saved locally & signaled daemon (reload only): %s", r->config_path.c_str());
        } else if (rejected) {
            // Daemon is up and explicitly refused the new config — the running
            // daemon still has the OLD config.  Surface the daemon's reason.
            std::string daemon_err;
            const std::string pat = "\"error\":\"";
            size_t e0 = r->push_resp.find(pat);
            if (e0 != std::string::npos) {
                size_t b = e0 + pat.size();
                size_t e1 = r->push_resp.find('"', b);
                if (e1 != std::string::npos)
                    daemon_err = r->push_resp.substr(b, e1 - b);
            }
            status_msg = trf("Saved locally, but the daemon REJECTED the new config (old config kept): %s",
                             r->config_path.c_str());
            if (!daemon_err.empty())
                status_msg += std::string(" — ") + daemon_err;
        } else {
            // Distinguish "daemon is down" from "daemon is up but unresponsive"
            // — both mean the running daemon still has the OLD config.
            status_msg = daemon_running()
                ? trf("Saved locally, but the daemon was not updated: %s", r->config_path.c_str())
                : trf("Saved locally, but the daemon is not running: %s", r->config_path.c_str());
        }
        if (!r->dup_warn.empty())
            status_msg = r->dup_warn + " | " + status_msg;
        set_status(S, status_msg);
        delete r;
        return G_SOURCE_REMOVE;
    }, t2);
    return nullptr;
}

void daemon_ipc_push_config_async(const std::string& json, AppState* S,
                                  std::string dup_warn) {
    ++S->push_gen;
    auto* t = new DaemonPushTask();
    t->S = S;
    t->gen = S->push_gen;
    t->json = json;
    t->config_path = S->config_path;
    t->dup_warn = std::move(dup_warn);
    GThread* th = g_thread_new("rawaccel-push-config", daemon_push_thread, t);
    // Fire-and-forget: the thread posts its result to the main context.  If
    // the app shuts down mid-push the posted idle is dropped via
    // S->window_destroyed/push_gen and the GThread handle self-frees.
    g_thread_unref(th);
}

/// 1 = the process at /proc/<pid> is genuinely the rawaccel daemon,
/// 0 = definitely NOT the daemon (a different readable binary, or the process
///     is gone),
/// -1 = unverifiable (the kernel hid the identity — restricted /proc).
/// Guards against stale PID files whose PID was recycled by an unrelated
/// process (BUG-07) AND against the R5-S-1 comm-spoofing vector: /proc/<pid>/comm
/// can be faked by any process with prctl(PR_SET_NAME), but /proc/<pid>/exe is a
/// kernel-maintained symlink to the actual executable — it cannot be redirected.
///
/// The /proc/<pid>/exe readlink check is best-effort: on a per-user daemon (or
/// hidepid=0 setups) it reads fine; against a root daemon on a restricted /proc
/// it can return EACCES.  In that case we fall back to the comm check alone so a
/// permission restriction never silently kills daemon detection — the attack
/// surface is still reduced wherever the kernel lets us verify the real binary.
/// R12-PIDUNL: callers must treat -1 conservatively — NEVER unlink a PID file
/// whose owner could not be identified, because a hardened /proc makes a LIVE
/// root daemon look exactly like a stale file.  This mirrors the daemon's own
/// PID-3 rule (daemon/main.cpp) which refuses to clear possibly-live entries.
static int pid_probe_rawaccel_daemon(pid_t pid) {
    char proc_root[64];
    snprintf(proc_root, sizeof(proc_root), "/proc/%d", (int)pid);

    // 1) Kernel-maintained binary link — strongest identity check.
    {
        char link[96];
        snprintf(link, sizeof(link), "%s/exe", proc_root);
        char exe[4096];
        ssize_t n = readlink(link, exe, sizeof(exe) - 1);
        if (n > 0) {
            exe[n] = '\0';
            // T47-B2: after an upgrade the live daemon binary is unlinked, and
            // /proc/<pid>/exe reads "/path/rawaccel-daemon (deleted)".  Strip
            // the suffix so a LIVE daemon is still recognised instead of being
            // judged stale (PID file unlinked, daemon shown "stopped",
            // R12-PIDUNL's -1 conservatism never engaged).
            char* deleted = strstr(exe, " (deleted)");
            if (deleted) *deleted = '\0';
            const char* base = strrchr(exe, '/');
            base = base ? base + 1 : exe;
            if (strcmp(base, "rawaccel-daemon") == 0) return 1;
            return 0; // readable binary that is NOT our daemon — definitively stale
        }
        if (errno == ENOENT || errno == ESRCH) return 0; // process gone
        // else EACCES/EPERM (restricted /proc): fall through to the comm check.
    }

    // 2) /proc/<pid>/comm must also name the daemon.
    char comm_path[96];
    snprintf(comm_path, sizeof(comm_path), "%s/comm", proc_root);
    FILE* cf = fopen(comm_path, "r");
    if (!cf) {
        // Preserve 0-vs--1: a gone process is definitive, an unreadable comm
        // without ENOENT/ESRCH means the identity could not be verified.
        if (errno == ENOENT || errno == ESRCH) return 0;
        return -1;
    }
    char comm[64] = {};
    // Zero-init guarantees a NUL terminator even if fgets yields nothing.
    (void)!fgets(comm, sizeof(comm), cf);
    fclose(cf);
    size_t len = strlen(comm);
    if (len > 0 && comm[len-1] == '\n') comm[len-1] = '\0';
    if (strcmp(comm, "rawaccel-daemon") == 0) return 1;
    return 0;
}

pid_t read_daemon_pid() {
    // 1. Try PID files first (fastest)
    // N1: daemon prefers $XDG_RUNTIME_DIR/rawaccel.pid — must check it here too.
    std::vector<std::string> pid_paths;
    const char* xdg = std::getenv("XDG_RUNTIME_DIR");
    if (xdg && xdg[0] != '\0') pid_paths.push_back(std::string(xdg) + "/rawaccel.pid");
    pid_paths.push_back("/run/rawaccel.pid");
    pid_paths.push_back("/tmp/rawaccel.pid");

    for (auto& path : pid_paths) {
        FILE* fp = fopen(path.c_str(), "r");
        if (!fp) continue;
        pid_t pid = 0;
        // BUG-1 fix: strtol + range check instead of fscanf("%d") to avoid
        // UB when the PID value exceeds INT_MAX (C11 §7.21.6.2).
        char buf[32] = {};
        if (fgets(buf, sizeof(buf), fp)) {
            errno = 0;
            char* end = nullptr;
            long v = strtol(buf, &end, 10);
            if (end != buf && errno == 0 && v > 0 && v <= INT_MAX) {
                // T47-B7: only accept whitespace/NUL after the number.  The
                // old check accepted "1234abc" as PID 1234 and could signal
                // an unrelated process.
                bool clean = true;
                for (const char* p = end; *p; ++p) {
                    if (*p != ' ' && *p != '\t' && *p != '\r' && *p != '\n') {
                        clean = false;
                        break;
                    }
                }
                if (clean) pid = static_cast<pid_t>(v);
            }
        }
        fclose(fp);
        if (pid > 0) {
            // Cache the identity probe: the old code called it twice (once
            // for the success check, once for the stale-file check), doubling
            // readlink/open work and leaving a PID-recycle window between the
            // two checks (T47-B7).
            const int probe = pid_probe_rawaccel_daemon(pid);
            if (probe == 1) return pid;
            // BUG-07: stale PID file (PID recycled, or a dead daemon left it
            // behind) — remove it so future lookups never signal the wrong
            // process and the /proc fallback below gets a clean slate.
            // R12-PIDUNL: remove ONLY a DEFINITIVELY stale file (probe == 0 — a
            // readable process that is NOT the daemon, or a PID that is gone).
            // A probe of -1 (unverifiable identity, restricted /proc) must
            // NEVER be unlinked: hidepid makes a LIVE root daemon
            // indistinguishable from a stale file, and the GUI would otherwise
            // destroy the daemon's own lock file it copied into
            // $XDG_RUNTIME_DIR.  Mirrors the daemon's PID-3 conservatism
            // (daemon/main.cpp pid_file_is_live).
            if (probe == 0) unlink(path.c_str());
        }
    }

    // 2. Fallback: scan /proc for rawaccel-daemon process name
    //    Handles the case where daemon runs but PID file write failed (e.g. /run not writable).
    DIR* proc = opendir("/proc");
    if (proc) {
        struct dirent* ent;
        while ((ent = readdir(proc)) != nullptr) {
            // Only numeric entries are PIDs
            bool is_num = true;
            for (const char* p = ent->d_name; *p; p++)
                if (*p < '0' || *p > '9') { is_num = false; break; }
            if (!is_num) continue;

            // BUG-6: atoi(d_name) is UB if the directory name doesn't fit in
            // `int`.  /proc only exposes numeric PIDs (pid_t, typically
            // 4194304 max) but be defensive — strtol + range check first, then
            // delegate to pid_probe_rawaccel_daemon() (identical identity
            // logic to the PID-file path, including the /proc/<pid>/exe
            // anti-spoof check).
            errno = 0;
            char* end = nullptr;
            long v = strtol(ent->d_name, &end, 10);
            if (end != ent->d_name && errno == 0 && v > 0 && v <= INT_MAX) {
                pid_t pid = static_cast<pid_t>(v);
                if (pid_probe_rawaccel_daemon(pid) == 1) {
                    closedir(proc);
                    return pid;
                }
            }
        }
        closedir(proc);
    }
    return 0;
}

/// True if the daemon appears alive.  `ipc_ok` (optional out-param) receives
/// whether liveness was CONFIRMED through the IPC ping (reachable) or only
/// inferred from the PID file / /proc scan (alive but unresponsive — e.g. a
/// frozen loop thread that accepts the socket but never replies).
/// L15-C2 (HIGH): callers that gate the Apply button on daemon availability
/// need that distinction; the old bool-only API could not express it, so a
/// frozen daemon showed a green "running" badge with a fully enabled GUI.
bool daemon_running(bool* ipc_ok) {
    if (ipc_ok) *ipc_ok = false;
    // Fast path: try IPC ping first (socket exists only while daemon is running).
    // Skip the ping entirely when no socket file is present (BUG-10 — no query).
    // R23-FIX: use 10 ms timeout — the default 150 ms (×2 socket candidates)
    // blocked the GTK main thread for up to 300 ms on every 3 s poll tick,
    // causing periodic freezes.  A healthy daemon replies in < 1 ms over a
    // local Unix socket; 10 ms is ample.
    if (daemon_socket_exists()) {
        std::string pong = daemon_ipc_query("ping", /*timeout_ms=*/10);
        if (!pong.empty() && pong.find("pong") != std::string::npos) {
            if (ipc_ok) *ipc_ok = true;
            return true;
        }
    }
    // Fallback: check PID file / /proc scan
    return read_daemon_pid() > 0;
}

// ── Per-device status JSON selection (BUG-02) ────────────────────────────────
// The daemon's status_json() emits one object per opened mouse under
// "devices":[...].  The GUI previously read the FIRST occurrence of a given
// key in the whole response, which silently bound every readout to the first
// (arbitrarily opened) device — wrong DPI/battery/telemetry whenever the active
// profile targets a different mouse.  These helpers slice out the device whose
// "device_id" matches the active profile, falling back to the first device in
// the array, so all per-device readouts agree with what the active profile
// actually drives.

/// Skip one JSON string literal at text[pos] == '"' (handles \" and passes
/// back pos past the closing quote). Returns std::string::npos on malformed.
static size_t json_skip_string(const std::string& text, size_t pos) {
    if (pos >= text.size() || text[pos] != '"') return std::string::npos;
    for (size_t i = pos + 1; i < text.size(); i++) {
        if (text[i] == '\\') { i++; continue; }
        if (text[i] == '"')  return i + 1;
    }
    return std::string::npos;
}

/// Given an opening '{' at text[start], return the offset one past the matching
/// '}' — tolerating nested objects and quoted strings. std::string::npos on
/// unbalanced input.
static size_t json_object_end(const std::string& text, size_t start) {
    if (start >= text.size() || text[start] != '{') return std::string::npos;
    int depth = 0;
    for (size_t i = start; i < text.size(); i++) {
        char c = text[i];
        if (c == '"') { i = json_skip_string(text, i); if (i == std::string::npos) return std::string::npos; i--; continue; }
        if (c == '{') depth++;
        else if (c == '}') {
            depth--;
            if (depth == 0) return i + 1;
            if (depth < 0)  return std::string::npos;
        }
    }
    return std::string::npos;
}

/// String value of the "key" field inside a single JSON object {…} fragment.
/// Returns empty string if absent/malformed.
static std::string json_string_field(const std::string& obj, const char* key) {
    std::string needle = "\"" + std::string(key) + "\"";
    size_t pos = obj.find(needle);
    if (pos == std::string::npos) return {};
    pos = obj.find(':', pos + needle.size());
    if (pos == std::string::npos) return {};
    pos = obj.find_first_not_of(" \t\r\n", pos + 1);
    if (pos == std::string::npos || obj[pos] != '"') return {};
    size_t e = json_skip_string(obj, pos);
    if (e == std::string::npos) return {};
    return obj.substr(pos + 1, e - pos - 2);
}

/// True if the object fragment contains a "key" member.
static bool json_has_field(const std::string& obj, const char* key) {
    return obj.find("\"" + std::string(key) + "\"") != std::string::npos;
}

/// device_id of the profile the GUI currently edits / the daemon applies.
/// config.active_profile is a profile NAME; we resolve it to the profile's
/// device_id (empty string = "all devices" catch-all).
static std::string active_profile_device_id(AppState* S) {
    for (const auto& p : S->config.profiles)
        if (p.name == S->config.active_profile) return p.device_id;
    return {};
}

/// Slice of the status response JSON for the device the active profile targets.
/// Selection order (all within "devices":[…]):
///   1. the first object whose device_id equals the active profile's;
///   2. the first object exposing telem_in_ips (a live telemetry source);
///   3. the first object in the array.
/// Returns the raw "{…}" fragment, or an empty string when there is no device
/// data.
static std::string daemon_device_slice(const std::string& resp, AppState* S) {
    std::string needle = "\"devices\"";
    size_t arr = resp.find(needle);
    if (arr == std::string::npos) return {};
    arr = resp.find('[', arr + needle.size());
    if (arr == std::string::npos) return {};

    std::string want = active_profile_device_id(S);
    std::string first, live, match;
    size_t i = arr + 1;
    while (i < resp.size()) {
        size_t obj_start = resp.find('{', i);
        if (obj_start == std::string::npos) break;
        size_t obj_end = json_object_end(resp, obj_start);
        if (obj_end == std::string::npos) break;
        std::string obj = resp.substr(obj_start, obj_end - obj_start);
        if (first.empty()) first = obj;
        if (!want.empty() && json_string_field(obj, "device_id") == want && match.empty())
            match = obj;
        if (live.empty() && json_has_field(obj, "telem_in_ips"))
            live = obj;
        if (!match.empty()) break;
        i = obj_end;
    }
    return !match.empty() ? match : !live.empty() ? live : first;
}

/// Name of the device whose slice daemon_device_slice() selects — used by the
/// mouse test window to show WHICH mouse the telemetry belongs to (L17-3: with
/// an "all devices" profile the fallback picks the first telemetry-bearing
/// device, which may be a different mouse than the user is moving).
/// Returns an empty string when unavailable.
static std::string daemon_device_name(const std::string& resp, AppState* S) {
    std::string slice = daemon_device_slice(resp, S);
    if (slice.empty()) return {};
    return json_string_field(slice, "name");
}

/// Numeric value of `key` inside the device slice the active profile targets.
/// Returns -1 when the device slice is absent, the key is missing, or the value
/// is not a finite number.
double daemon_device_field(const std::string& resp, AppState* S, const char* key) {
    std::string slice = daemon_device_slice(resp, S);
    if (slice.empty()) return -1;
    std::string needle = "\"" + std::string(key) + "\":";
    size_t pos = slice.find(needle);
    if (pos == std::string::npos) return -1;
    size_t start = slice.find_first_not_of(" \t", pos + needle.size());
    size_t end = slice.find_first_of(",}", start);
    if (end == std::string::npos || end <= start) return -1;
    std::string val = slice.substr(start, end - start);
    // R6-2: the daemon emits C-locale decimals (append_fixed style `45.703`),
    // but the GUI calls setlocale(LC_ALL,"") for i18n — std::strtod honors the
    // new LC_NUMERIC and silently truncated at a comma separator (de_DE,
    // fr_FR, …), showing whole-number telemetry/latency.  std::from_chars is
    // locale-independent; it also requires the WHOLE slice to be consumed, so
    // a stray trailing byte can't pass as a valid number.
    double v = 0;
    const char* begin = val.c_str();
    const char* endp  = begin + val.size();
    const auto res =
        std::from_chars(begin, endp, v, std::chars_format::general);
    if (res.ec != std::errc() || res.ptr != endp || !std::isfinite(v)) return -1;
    return v;
}

// ── Live operating-point cache (main window) ─────────────────────────────────
// One status query every 100 ms feeds the graph overlay and the status line
// below it.  This is intentionally a *latest-sample* read: the daemon publishes
// the last flush, not an event stream.  The 10 ms socket timeout is the
// load-bearing part — the default 150 ms would let a frozen-but-listening
// daemon block the GTK main thread on every tick.

void live_trail_clear(AppState* S) {
    S->live_trail_head = 0;
    S->live_trail_count = 0;
    S->live_last_wall_ms = -1.0;
    S->live_telem_fresh = false;
    if (S->graph_area) gtk_widget_queue_draw(S->graph_area);
}

/// Append one unique measured sample to the operating-point trail.  Repeated
/// status reads of the same telem_wall_ms are ignored; a >5 s gap starts a new
/// trail so a long idle period cannot draw a misleading straight line between
/// two unrelated movements.
static void live_trail_push(AppState* S, double in_ips, double gain,
                            double wall_ms) {
    if (!std::isfinite(in_ips) || !std::isfinite(gain) ||
        !std::isfinite(wall_ms) || in_ips < 0.0 || gain < 0.0)
        return;

    const double last = S->live_last_wall_ms;
    if (last >= 0.0) {
        const double gap = wall_ms - last;
        if (gap <= 0.5) {
            // Same sample, or a small backwards clock jitter: never append an
            // out-of-order point.  A large backwards jump is a new epoch.
            if (gap < -5000.0) live_trail_clear(S);
            else return;
        }
        if (gap > 5000.0) live_trail_clear(S);
    }

    S->live_trail[S->live_trail_head] = {in_ips, gain, wall_ms};
    S->live_trail_head = (S->live_trail_head + 1) % LIVE_TRAIL_CAP;
    if (S->live_trail_count < LIVE_TRAIL_CAP) S->live_trail_count++;
    S->live_last_wall_ms = wall_ms;
}

/// Re-render the one-line readout below the graph.  Called from the 10 Hz poll
/// and from refresh_language() so a language switch does not leave the dynamic
/// line in the old language until the next sample arrives.
void live_telem_update_label(AppState* S) {
    if (!S->live_lbl) return;

    if (cur_prof(S).prof.raw_passthrough) {
        gtk_label_set_text(GTK_LABEL(S->live_lbl),
                           tr("Live: raw passthrough (no telemetry)"));
        return;
    }
    if (!S->daemon_reachable) {
        gtk_label_set_text(GTK_LABEL(S->live_lbl),
                           tr("Live: daemon unreachable"));
        return;
    }
    if (!S->live_telem_fresh) {
        gtk_label_set_text(GTK_LABEL(S->live_lbl),
                           tr("Live (raw): awaiting motion…"));
        return;
    }

    char p99[32];
    if (S->live_p99_us >= 0.0)
        snprintf(p99, sizeof(p99), "%.0f", S->live_p99_us);
    else
        snprintf(p99, sizeof(p99), "—");

    gtk_label_set_text(GTK_LABEL(S->live_lbl),
        trf("Live (raw): %.1f ips -> %.1f ips · gain %.2f · p99 %s µs",
            S->live_in_ips, S->live_out_ips, S->live_gain, p99).c_str());
}

/// Mark the current operating point stale but keep the trail visible (faded)
/// so the user can still see the last few seconds of measured movement.
static void live_telem_mark_stale(AppState* S) {
    const bool was_fresh = S->live_telem_fresh;
    S->live_telem_fresh = false;
    live_telem_update_label(S);
    if (was_fresh && S->graph_area)
        gtk_widget_queue_draw(S->graph_area);
}

static gboolean live_telem_poll(gpointer user_data) {
    auto* S = static_cast<AppState*>(user_data);
    if (S->window_destroyed) return G_SOURCE_REMOVE;
    if (!S->graph_area) return G_SOURCE_CONTINUE;

    // A profile switch makes the old trail belong to a different curve.  Clear
    // it before the first sample of the new profile arrives.
    const std::string profile_name = cur_prof(S).name;
    if (profile_name != S->live_profile_name) {
        S->live_profile_name = profile_name;
        live_trail_clear(S);
    }

    if (!daemon_socket_exists()) {
        S->daemon_reachable = false;
        live_telem_mark_stale(S);
        return G_SOURCE_CONTINUE;
    }

    // A wedged-but-listening daemon would otherwise time out on every 100 ms
    // tick (10 ms × the socket-candidate failover).  Probe it at most twice a
    // second; the 3 s update_daemon_status() poll also refreshes this flag.
    const double probe_now = gui_now_mono_raw_ms();
    if (!S->daemon_reachable &&
        probe_now - S->live_last_probe_ms < 500.0) {
        live_telem_mark_stale(S);
        return G_SOURCE_CONTINUE;
    }
    S->live_last_probe_ms = probe_now;

    // 10 ms, not the 150 ms default: a dead-but-listening daemon must not
    // eat a double-digit percentage of every 100 ms tick.
    std::string resp = daemon_ipc_query("status", /*timeout_ms=*/10);
    if (resp.empty()) {
        S->daemon_reachable = false;
        live_telem_mark_stale(S);
        return G_SOURCE_CONTINUE;
    }
    S->daemon_reachable = true;

    const double in    = daemon_device_field(resp, S, "telem_in_ips");
    const double out   = daemon_device_field(resp, S, "telem_out_ips");
    const double gain  = daemon_device_field(resp, S, "telem_gain");
    const double dx    = daemon_device_field(resp, S, "telem_dx");
    const double dy    = daemon_device_field(resp, S, "telem_dy");
    const double wall  = daemon_device_field(resp, S, "telem_wall_ms");

    S->live_p50_us      = daemon_device_field(resp, S, "lat_p50_us");
    S->live_p95_us      = daemon_device_field(resp, S, "lat_p95_us");
    S->live_p99_us      = daemon_device_field(resp, S, "lat_p99_us");
    S->live_max_us      = daemon_device_field(resp, S, "lat_max_us");
    S->live_lat_samples = daemon_device_field(resp, S, "lat_samples");
    S->live_poll_rate   = daemon_device_field(resp, S, "real_polling_rate");

    const double age = (wall >= 0.0)
        ? std::max(0.0, gui_now_mono_raw_ms() - wall) : -1.0;
    const bool fresh = (wall >= 0.0 && age >= 0.0 && age < 2000.0);
    const bool raw   = cur_prof(S).prof.raw_passthrough;
    // Raw passthrough has no speed/gain telemetry.  Drop any accel-era trail
    // so switching back to accel cannot resurrect points from the old mode.
    if (raw && S->live_trail_count > 0) live_trail_clear(S);
    const bool valid = !raw && fresh && in >= 0.0 && out >= 0.0 &&
                       gain >= 0.0 && std::isfinite(in) &&
                       std::isfinite(out) && std::isfinite(gain);

    S->live_sample_age_ms = age;
    const bool was_fresh = S->live_telem_fresh;

    if (!valid) {
        S->live_telem_fresh = false;
        live_telem_update_label(S);
        if (was_fresh && S->graph_area)
            gtk_widget_queue_draw(S->graph_area);
        return G_SOURCE_CONTINUE;
    }

    S->live_in_ips  = in;
    S->live_out_ips = out;
    S->live_gain    = gain;
    S->live_dx      = dx;
    S->live_dy      = dy;

    const double old_last = S->live_last_wall_ms;
    live_trail_push(S, in, gain, wall);
    // live_trail_push() may clear the ring on a >5 s gap; set freshness only
    // after it, otherwise that clear would undo this valid sample.
    S->live_telem_fresh = true;
    live_telem_update_label(S);

    // Redraw only when the visible state actually changed: a new unique sample
    // (old_last moved) or a stale->fresh transition.
    if (!was_fresh || S->live_last_wall_ms != old_last)
        gtk_widget_queue_draw(S->graph_area);

    return G_SOURCE_CONTINUE;
}

void update_daemon_status(AppState* S) {
    // Audit-GUI-1: this is also reachable from one-shot g_timeout_add
    // callbacks (on_daemon_start/stop/reload) that are NOT tracked for
    // g_source_remove — a destroyed window must not touch widgets.
    if (S->window_destroyed) return;
    // L15-C2 (HIGH): distinguish "reachable" from merely "alive".  A frozen
    // daemon (PID file live, socket accepts, no reply) used to show a green
    // "running" badge with Apply/Stop/Reload all enabled — clicking Apply
    // waited out the 5 s push timeout and nothing was applied.
    bool ipc_ok = false;
    bool running = daemon_running(&ipc_ok);
    const bool unreachable = running && !ipc_ok;
    if (running && !S->daemon_prev_running) {
        // R8-RESEND: daemon (re)started since the last poll.  App focus is
        // normally pushed by the KWin relay ONLY on a focus change, so a
        // daemon down/up cycle would leave app-scoped profiles inactive until
        // the user switches windows.  Re-send the last known WM_CLASS.
        kwin_focus_resend_current(S);
    }
    S->daemon_prev_running = running;
    // The live overlay polls at 10 Hz.  Remember whether the last full status
    // poll actually got a reply, so a wedged-but-listening daemon is probed at
    // most twice a second instead of timing out on every tick.
    S->daemon_reachable = running && ipc_ok;
    if (unreachable) {
        gtk_label_set_markup(GTK_LABEL(S->daemon_status),
            process_missing_input_group()
                ? tr("<span foreground='#c08040'>● Daemon unreachable — log out and back in (input group)</span>")
                : tr("<span foreground='#c08040'>● Daemon unreachable</span>"));
    } else if (running) {
        gtk_label_set_markup(GTK_LABEL(S->daemon_status),
            tr("<span foreground='#40c040'>● Daemon running</span>"));
    } else {
        gtk_label_set_markup(GTK_LABEL(S->daemon_status),
            tr("<span foreground='#c04040'>● Daemon stopped</span>"));
    }
    // Update button sensitivity based on whether the daemon is running.
    // L15-C2: an unreachable daemon disables Apply/Reload (they would block
    // the UI for the push timeout and cannot succeed); Stop stays enabled so
    // the user can still try to terminate the stuck instance.
    if (S->apply_btn)        gtk_widget_set_sensitive(S->apply_btn,        running && !unreachable);
    if (S->daemon_start_btn) gtk_widget_set_sensitive(S->daemon_start_btn, !running);
    if (S->daemon_stop_btn)  gtk_widget_set_sensitive(S->daemon_stop_btn,  running);
    if (S->daemon_reload_btn)gtk_widget_set_sensitive(S->daemon_reload_btn,running && !unreachable);

    // Query and display battery level from daemon — but ONLY when the daemon is
    // actually reachable (BUG-10): with the daemon down this previously fired a
    // pointless status IPC every refresh and showed "Battery: unknown" as if a
    // battery were attached.  The value comes from the CURRENT PROFILE's device
    // slice, not the first device in the array (BUG-02).
    if (S->battery_detected_lbl) {
        if (running) {
            // R23-FIX: use 10 ms timeout — this runs on the GTK main thread
            // every 3 s; the old 150 ms default (×2 candidates) blocked the
            // UI for up to 300 ms per poll.  Battery data is cosmetic and can
            // tolerate a missed tick.
            std::string resp = daemon_ipc_query("status", /*timeout_ms=*/10);
            int battery = (int)daemon_device_field(resp, S, "detected_battery");
            if (battery >= 0 && battery <= 100) {
                gtk_widget_set_visible(GTK_WIDGET(S->battery_detected_lbl), TRUE);
                S->hw_daemon_battery = battery; // P169: feed the HID++ caps row
                if (battery <= 20) {
                    // Low battery warning
                    gtk_label_set_markup(GTK_LABEL(S->battery_detected_lbl),
                        trf("<b><span foreground='red'>Battery: %d%% (Low!)</span></b>", battery).c_str());
                } else {
                    gtk_label_set_markup(GTK_LABEL(S->battery_detected_lbl),
                        trf("<b>Battery: %d%%</b>", battery).c_str());
                }
            } else {
                // A batteryless/wired mouse, a transient read failure, or a
                // daemon with no device open yet must NOT advertise a phantom
                // "Battery: unknown" — that is exactly the misleading readout
                // BUG-10 was meant to kill for the daemon-down case, and it
                // leaked here for every batteryless mouse with the daemon up.
                // Hide the label; the value is re-queried on the next 3 s tick.
                gtk_widget_set_visible(GTK_WIDGET(S->battery_detected_lbl), FALSE);
                S->hw_daemon_battery = -1;
            }
        } else {
            // Daemon down: no status to show — hide the battery row (BUG-10)
            // instead of leaving a stale/misleading "unknown" (and skip the IPC).
            gtk_widget_set_visible(GTK_WIDGET(S->battery_detected_lbl), FALSE);
            S->hw_daemon_battery = -1;
        }
        // P169 — push the daemon battery feed into the HID++ capability row
        // (forward-declared in app_state.hpp; defined in hidpp_panel.inl).
        if (S->hw_dev_combo && S->hw_caps_lbl) {
            const int idx = (int)gtk_drop_down_get_selected(
                GTK_DROP_DOWN(S->hw_dev_combo));
            if (idx >= 0 && idx < (int)S->hidpp_devs.size())
                hw_render_caps(S, idx);
        }
    }
}

gboolean poll_daemon_status(gpointer user_data) {
    update_daemon_status(static_cast<AppState*>(user_data));
    return G_SOURCE_CONTINUE;
}

/// Send a signal to the daemon.  Returns true on success.
/// On EPERM (user not in input group / daemon owned by different user) returns
/// false and sets a human-readable error in *err_out if non-null.
bool daemon_send_signal(int sig, std::string* err_out) {
    pid_t pid = read_daemon_pid();
    if (pid <= 0) {
        if (err_out) *err_out = tr("Daemon is not running.");
        return false;
    }
    if (kill(pid, sig) == 0) return true;

    // kill() failed — build a useful message
    if (err_out) {
        if (errno == EPERM) {
            *err_out =
                tr("Permission denied (EPERM) — cannot signal the daemon.\n"
                   "The 'input' group only grants access to /dev/input, not\n"
                   "permission to signal a different user's process.\n"
                   "Fix: restart the daemon from the GUI using pkexec, or run\n"
                   "the daemon and GUI in the same user session.");
        } else {
            *err_out = std::string(tr(" kill() failed: ")) + strerror(errno);
        }
    }
    return false;
}
