//! Linux evdev/uinput per-device pipeline.
//!
//! Each physical mouse gets its own grabbed evdev node, its own uinput
//! virtual mouse, its own `Modifier` (DPI factor + subpixel remainder +
//! smoothing state), telemetry and latency histogram.  This mirrors the C++
//! port's per-device `mouse_device` state while fitting the original RawAccel
//! math/`DeviceConfig` time policy.

use crate::latency::LatencyStats;
use crate::state::{find_profile, neutral_profile, DeviceSnapshot, TelemetrySnapshot};
use anyhow::{Context, Result};
use evdev::uinput::{VirtualDevice, VirtualDeviceBuilder};
use evdev::{AttributeSet, Device, EventType, InputEvent, Key, RelativeAxisType};
use rawaccel_core::accel::Modifier;
use rawaccel_core::config::{AppConfig, DeviceConfig, DeviceProfile};
use rawaccel_core::math::Vec2d;
use std::collections::{HashMap, HashSet};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

const EV_SYN: u16 = 0;
const EV_REL: u16 = 2;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const EVIOCSCLOCKID: libc::c_ulong = 0x4004_45a0;
const POLL_RATE_SAMPLES: usize = 64;
const MAX_DRAIN_PER_BATCH: usize = 4096;
const MAX_PENDING_EVENTS: usize = 64;
const IDLE_GAP_MS: f64 = 100.0;

/// A discovered physical mouse node (not yet grabbed).
#[derive(Debug, Clone)]
pub struct Candidate {
    pub open_path: String,
    pub display_path: String,
    pub name: String,
    pub device_id: String,
}

fn read_trim(path: &str) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_int(path: &str) -> Option<i64> {
    read_trim(path)?.parse::<i64>().ok()
}

fn event_number(path: &str) -> Option<i32> {
    let name = Path::new(path).file_name()?.to_str()?;
    let n = name.strip_prefix("event")?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse::<i32>().ok()
}

/// Canonical event-node path -> preferred `/dev/input/by-id/...` symlink.
/// Built once per scan so resolving N devices costs one pass over by-id
/// instead of N independent directory walks + canonicalizations.
type ByIdIndex = HashMap<PathBuf, String>;

fn build_by_id_index() -> ByIdIndex {
    let mut index = ByIdIndex::new();
    let Ok(entries) = std::fs::read_dir("/dev/input/by-id") else {
        return index;
    };
    for ent in entries.flatten() {
        let link = ent.path();
        let Ok(target) = std::fs::canonicalize(&link) else {
            continue;
        };
        let link_s = link.to_string_lossy().to_string();
        let replace = match index.get(&target) {
            None => true,
            Some(current) => {
                link_s.contains("-event-mouse") && !current.contains("-event-mouse")
            }
        };
        if replace {
            index.insert(target, link_s);
        }
    }
    index
}

/// Resolve `/dev/input/eventN` to the matching `/dev/input/by-id/...`
/// symlink (preferring `-event-mouse`), falling back to the original path.
fn resolve_stable_id_with_index(event_node: &str, by_id: &ByIdIndex) -> String {
    match std::fs::canonicalize(event_node) {
        Ok(real_event) => by_id
            .get(&real_event)
            .cloned()
            .unwrap_or_else(|| event_node.to_string()),
        Err(_) => event_node.to_string(),
    }
}

fn read_usb_speed(path: &str) -> i32 {
    let Some(text) = read_trim(path) else {
        return -1;
    };
    let Ok(mbps) = text.parse::<f64>() else {
        return -1;
    };
    if !mbps.is_finite() || mbps <= 0.0 {
        return -1;
    }
    if mbps >= 480.0 {
        3
    } else if mbps >= 12.0 {
        2
    } else {
        1
    }
}

/// Detect polling rate from sysfs, clamped to [125, 8000], or 0 if unknown.
/// Mirrors the C++ port including the high-speed `bInterval` exponent rules.
pub fn detect_polling_rate(open_path: &str) -> i32 {
    let Some(n) = event_number(open_path) else {
        return 0;
    };
    let base = format!("/sys/class/input/event{n}/device");
    if let Some(rate) = read_int(&format!("{base}/polling_rate")) {
        if rate > 0 {
            return rate.clamp(125, 8000) as i32;
        }
    }
    let Some(binterval) = read_int(&format!("{base}/device/bInterval")) else {
        return 0;
    };
    if binterval <= 0 {
        return 0;
    }
    let usb_speed = read_usb_speed(&format!("{base}/device/speed"));
    let rate_hz: i32;
    if usb_speed >= 3 {
        if !(1..=16).contains(&binterval) {
            return 0;
        }
        let interval_us = 125.0 * (1u64 << (binterval - 1) as u32) as f64;
        rate_hz = (1_000_000.0 / interval_us).round() as i32;
    } else if usb_speed <= 0 {
        // Unknown speed: try high-speed interpretation first, then full-speed.
        if (1..=16).contains(&binterval) {
            let interval_us = 125.0 * (1u64 << (binterval - 1) as u32) as f64;
            let hs = (1_000_000.0 / interval_us).round() as i32;
            if (125..=8000).contains(&hs) {
                return hs;
            }
        }
        rate_hz = (1000.0 / binterval as f64).round() as i32;
    } else {
        rate_hz = (1000.0 / binterval as f64).round() as i32;
    }
    if rate_hz > 0 {
        rate_hz.clamp(125, 8000)
    } else {
        0
    }
}

/// Detect DPI from sysfs `resolution` (counts/mm), clamped to [100, 32000].
pub fn detect_dpi_sysfs(open_path: &str) -> i32 {
    let Some(n) = event_number(open_path) else {
        return 0;
    };
    let p = format!("/sys/class/input/event{n}/device/resolution");
    let Some(res) = read_int(&p) else {
        return 0;
    };
    if res <= 0 {
        return 0;
    }
    let dpi = (res as f64 * 25.4).clamp(100.0, 32000.0);
    dpi as i32
}

/// Best-effort battery percentage from the device's own power_supply subtree.
/// Never reads host/laptop batteries. Returns -1 when unknown.
pub fn detect_battery_level(open_path: &str) -> i32 {
    let Some(n) = event_number(open_path) else {
        return -1;
    };
    let dir = format!("/sys/class/input/event{n}/device/power_supply");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return -1;
    };
    for ent in entries.flatten() {
        let node = ent.path();
        let type_s = std::fs::read_to_string(node.join("type")).unwrap_or_default();
        if !type_s.contains("Battery") {
            continue;
        }
        if let Some(cap) = read_int(&node.join("capacity").to_string_lossy()) {
            if (0..=100).contains(&cap) {
                return cap as i32;
            }
        }
    }
    -1
}

/// Stable device identity: `usb:VVVV:PPPP:serial`, then
/// `usb:VVVV:PPPP:phys:<phys>`, then by-id path, then uniq/path fallback.
fn compute_device_id(dev: &Device, stable_id: &str) -> String {
    let id = dev.input_id();
    let vendor = id.vendor();
    let product = id.product();
    let uniq = dev
        .unique_name()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let phys = dev
        .physical_path()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if vendor != 0 || product != 0 {
        if let Some(s) = uniq {
            format!("usb:{vendor:04x}:{product:04x}:{s}")
        } else if let Some(p) = phys {
            format!("usb:{vendor:04x}:{product:04x}:phys:{p}")
        } else {
            format!("usb:{vendor:04x}:{product:04x}:{stable_id}")
        }
    } else if let Some(s) = uniq {
        s
    } else {
        stable_id.to_string()
    }
}

fn is_physical_mouse(dev: &Device, name: &str) -> bool {
    let has_motion = dev
        .supported_relative_axes()
        .map(|a| a.contains(RelativeAxisType::REL_X) && a.contains(RelativeAxisType::REL_Y))
        .unwrap_or(false);
    if !has_motion {
        return false;
    }
    if name.contains("(RawAccel)") || name.contains("RawAccel Virtual Mouse") {
        return false;
    }
    if dev
        .physical_path()
        .map(|p| p.contains("uinput"))
        .unwrap_or(false)
    {
        return false;
    }
    // Skip keyboard-like devices that expose REL axes as a side effect.
    let keys = dev.supported_keys();
    let has_mouse_btn = keys
        .map(|k| {
            k.contains(Key::BTN_LEFT)
                || k.contains(Key::BTN_RIGHT)
                || k.contains(Key::BTN_MIDDLE)
        })
        .unwrap_or(false);
    let key_count = keys.map(|k| k.iter().count()).unwrap_or(0);
    !(!has_mouse_btn && key_count > 20)
}

/// Enumerate physical mouse candidates under `/dev/input/event*`.
///
/// Runs on the dedicated scanner thread, never on the motion loop.  Paths in
/// `skip_open_paths` (already grabbed devices and negative-cache entries) are
/// filtered before opening; `/dev/input/by-id` is indexed once for the whole
/// scan instead of once per candidate.
pub fn scan_mouse_candidates_skipping(skip_open_paths: &HashSet<String>) -> Vec<Candidate> {
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return Vec::new();
    };
    let by_id = build_by_id_index();
    let mut out = Vec::new();
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !fname.starts_with("event") || event_number(fname).is_none() {
            continue;
        }
        let open_path = path.to_string_lossy().to_string();
        if skip_open_paths.contains(&open_path) {
            continue;
        }
        let Ok(dev) = Device::open(&path) else {
            continue;
        };
        let name = dev.name().unwrap_or("?").to_string();
        if !is_physical_mouse(&dev, &name) {
            continue;
        }
        let display_path = resolve_stable_id_with_index(&open_path, &by_id);
        let device_id = compute_device_id(&dev, &display_path);
        out.push(Candidate {
            open_path,
            display_path,
            name,
            device_id,
        });
    }
    out.sort_by_key(|c| event_number(&c.open_path).unwrap_or(i32::MAX));
    out
}

fn set_nonblocking(fd: i32) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Create a per-device virtual mouse cloning the source capabilities.
/// The trailing ` (RawAccel)` marker is preserved inside uinput's 79-byte name
/// limit so the scanner always recognises our own output.
pub fn create_virtual_device(dev: &Device, source_name: &str) -> Result<VirtualDevice> {
    const MARKER: &str = " (RawAccel)";
    const MAX_NAME: usize = 79;
    let base = truncate_utf8(source_name, MAX_NAME - MARKER.len());
    let vname = format!("{base}{MARKER}");
    let mut builder = VirtualDeviceBuilder::new()?
        .name(&vname)
        .input_id(dev.input_id());
    if let Some(keys) = dev.supported_keys() {
        builder = builder.with_keys(keys)?;
    }
    if let Some(axes) = dev.supported_relative_axes() {
        builder = builder.with_relative_axes(axes)?;
    }
    builder
        .build()
        .with_context(|| format!("cannot create uinput device for {source_name}"))
}

fn mono_now_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    (ts.tv_sec as u64).saturating_mul(1_000_000) + (ts.tv_nsec as u64) / 1000
}

fn mono_raw_now_ms() -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC_RAW, &mut ts);
    }
    (ts.tv_sec as f64) * 1000.0 + (ts.tv_nsec as f64) / 1_000_000.0
}

fn event_us(ev: &InputEvent) -> Option<u64> {
    ev.timestamp()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_micros() as u64)
}

/// Pure per-report event accumulator. Kept separate from the evdev/uinput
/// handles so SYN_DROPPED, button-state resync and event filtering can be
/// unit-tested without hardware.
struct EventState {
    dx: f64,
    dy: f64,
    pending: Vec<(EventType, u16, i32)>,
    pressed_keys: HashSet<u16>,
    syncing_lost: bool,
    supported_keys: Option<AttributeSet<Key>>,
    supported_rel_axes: Option<AttributeSet<RelativeAxisType>>,
}

enum EventAction {
    Continue,
    Flush,
    Resync,
}

impl EventState {
    fn new(
        supported_keys: Option<AttributeSet<Key>>,
        supported_rel_axes: Option<AttributeSet<RelativeAxisType>>,
        pressed_keys: HashSet<u16>,
    ) -> Self {
        Self {
            dx: 0.0,
            dy: 0.0,
            pending: Vec::with_capacity(8),
            pressed_keys,
            syncing_lost: false,
            supported_keys,
            supported_rel_axes,
        }
    }

    fn key_supported(&self, code: u16) -> bool {
        self.supported_keys
            .as_ref()
            .map(|keys| keys.contains(Key(code)))
            .unwrap_or(true)
    }

    fn rel_supported(&self, code: u16) -> bool {
        self.supported_rel_axes
            .as_ref()
            .map(|axes| axes.contains(RelativeAxisType(code)))
            .unwrap_or(true)
    }

    fn push_pending(&mut self, et: EventType, code: u16, val: i32) {
        if self.pending.len() < MAX_PENDING_EVENTS {
            self.pending.push((et, code, val));
        }
    }

    fn handle_event(&mut self, et: EventType, code: u16, val: i32) -> EventAction {
        if et.0 == EV_SYN {
            if code == SYN_DROPPED {
                // Discard the partial/dropped report. Keep the last known
                // pressed-key set so the resync after the next SYN_REPORT can
                // emit the correct press/release delta.
                self.dx = 0.0;
                self.dy = 0.0;
                self.pending.clear();
                self.syncing_lost = true;
            } else if code == SYN_REPORT {
                if self.syncing_lost {
                    self.syncing_lost = false;
                    return EventAction::Resync;
                }
                return EventAction::Flush;
            }
            return EventAction::Continue;
        }
        if self.syncing_lost {
            return EventAction::Continue;
        }
        if et.0 == EV_REL && code == REL_X {
            self.dx += val as f64;
            return EventAction::Continue;
        }
        if et.0 == EV_REL && code == REL_Y {
            self.dy += val as f64;
            return EventAction::Continue;
        }
        if et.0 == EventType::KEY.0 {
            if !self.key_supported(code) {
                return EventAction::Continue;
            }
            match val {
                0 => {
                    self.pressed_keys.remove(&code);
                }
                1 => {
                    self.pressed_keys.insert(code);
                }
                _ => {}
            }
            self.push_pending(et, code, val);
            return EventAction::Continue;
        }
        // Pass through only other supported relative axes (wheel/tilt); never
        // forward EV_MSC/EV_LED/etc. that the virtual device does not declare.
        if et.0 == EV_REL && self.rel_supported(code) {
            self.push_pending(et, code, val);
        }
        EventAction::Continue
    }

    /// Rebuild pending key events from the kernel's current button state after
    /// a SYN_DROPPED boundary.
    fn resync_keys(&mut self, current: &AttributeSet<Key>) {
        let mut now: Vec<u16> = current.iter().map(|k| k.0).collect();
        now.sort_unstable();
        let mut released: Vec<u16> = self.pressed_keys.iter().copied().collect();
        released.sort_unstable();
        released.retain(|code| !now.contains(code));
        for code in released {
            if self.key_supported(code) {
                self.push_pending(EventType::KEY, code, 0);
            }
        }
        for code in &now {
            if !self.pressed_keys.contains(code) && self.key_supported(*code) {
                self.push_pending(EventType::KEY, *code, 1);
            }
        }
        self.pressed_keys = now.into_iter().collect();
    }
}

fn is_transient_emit_error(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::TimedOut
    )
}

/// Bounded queue of encoded uinput reports awaiting delivery after a
/// transient write error.  Whole reports are enqueued together with their
/// trailing `SYN_REPORT`, so a write never splits a packet sequence.
const MAX_PENDING_EMIT_BYTES: usize = 64 * 1024;

#[derive(Debug)]
struct EmitQueue {
    bytes: Vec<u8>,
    offset: usize,
    dropped_reports: u64,
}

impl EmitQueue {
    fn new() -> Self {
        Self {
            bytes: Vec::with_capacity(4096),
            offset: 0,
            dropped_reports: 0,
        }
    }

    fn pending_len(&self) -> usize {
        self.bytes.len().saturating_sub(self.offset)
    }

    fn has_pending(&self) -> bool {
        self.offset < self.bytes.len()
    }

    fn remaining(&self) -> &[u8] {
        &self.bytes[self.offset..]
    }

    /// Enqueue one complete report.  Returns `false` (and bumps the drop
    /// counter) only when the bounded backlog is already full; previously
    /// queued reports are preserved intact.
    fn enqueue(&mut self, report: &[u8]) -> bool {
        if report.is_empty() {
            return true;
        }
        let pending = self.pending_len();
        if pending > 0 && pending.saturating_add(report.len()) > MAX_PENDING_EMIT_BYTES {
            self.dropped_reports = self.dropped_reports.saturating_add(1);
            return false;
        }
        if pending == 0 {
            self.bytes.clear();
            self.offset = 0;
        } else if self.offset >= 8192 && self.offset * 2 >= self.bytes.len() {
            // Reclaim consumed prefix if a backlog persists across many
            // reports without ever draining completely.
            self.bytes.drain(..self.offset);
            self.offset = 0;
        }
        self.bytes.extend_from_slice(report);
        true
    }

    fn consume(&mut self, n: usize) {
        self.offset = self.offset.saturating_add(n).min(self.bytes.len());
        if self.offset >= self.bytes.len() {
            self.bytes.clear();
            self.offset = 0;
        }
    }
}

/// Serialize one complete report (events followed by `SYN_REPORT`) into a
/// contiguous byte buffer so the hot path issues a single `write()` syscall.
/// `InputEvent` is `#[repr(transparent)]` over the kernel `input_event`, which
/// is exactly what evdev's own `VirtualDevice::emit` writes.
fn encode_report(out: &[InputEvent], buf: &mut Vec<u8>) {
    let ev_size = std::mem::size_of::<InputEvent>();
    buf.clear();
    buf.reserve((out.len() + 1).saturating_mul(ev_size));
    for ev in out {
        // SAFETY: InputEvent is repr(transparent) over input_event and has no
        // padding/invalid bit patterns; the slice covers the full event value.
        let bytes = unsafe {
            std::slice::from_raw_parts(ev as *const InputEvent as *const u8, ev_size)
        };
        buf.extend_from_slice(bytes);
    }
    let syn = InputEvent::new(EventType::SYNCHRONIZATION, 0, 0);
    // SAFETY: same representation guarantee as above.
    let syn_bytes = unsafe {
        std::slice::from_raw_parts(&syn as *const InputEvent as *const u8, ev_size)
    };
    buf.extend_from_slice(syn_bytes);
}

/// State for one grabbed physical mouse and its virtual output.
pub struct DeviceState {
    pub name: String,
    pub path: String,
    pub open_path: String,
    pub device_id: String,
    pub dev: Device,
    pub vdev: VirtualDevice,
    pub profile_name: String,
    pub profile: DeviceProfile,
    pub modifier: Modifier,
    pub raw_passthrough: bool,
    rem_x: f64,
    rem_y: f64,
    events: EventState,
    emit_queue: EmitQueue,
    report_buf: Vec<u8>,
    emit_transient_errors: u64,
    last_emit_err_log: Option<Instant>,
    last_emit_retry: Instant,
    last_frame_us: Option<u64>,
    last_flush_inst: Instant,
    pub telemetry: TelemetrySnapshot,
    pub latency: LatencyStats,
    poll_samples: [u64; POLL_RATE_SAMPLES],
    poll_count: usize,
    poll_next: usize,
    poll_tick: usize,
    pub real_polling_rate: u32,
    pub detected_dpi: i32,
    pub detected_polling_rate: i32,
    pub detected_battery: i32,
}

pub enum ProcessResult {
    Ok,
    Disconnected,
}

enum EmitOutcome {
    Sent,
    Deferred,
    Fatal,
}

impl DeviceState {
    /// Open, create the virtual device, grab and initialise a candidate.
    /// Returns `Ok(None)` when policy says to leave the device alone
    /// (`use_raw_input=false` or the matched profile has `disable=true`).
    pub fn attach(cand: &Candidate, cfg: &AppConfig, active_app: &str) -> Result<Option<Self>> {
        if !cfg.use_raw_input {
            return Ok(None);
        }
        let mut profile = match find_profile(cfg, &cand.device_id, active_app) {
            Some(p) => p.clone(),
            None => neutral_profile(&DeviceConfig::default()),
        };
        profile.sanitize();
        if profile.dev_cfg.disable {
            return Ok(None);
        }

        let mut dev = Device::open(&cand.open_path)
            .with_context(|| format!("cannot open {}", cand.open_path))?;
        set_nonblocking(dev.as_raw_fd());
        unsafe {
            let clk: libc::c_int = libc::CLOCK_MONOTONIC;
            let rc = libc::ioctl(dev.as_raw_fd(), EVIOCSCLOCKID as _, &clk);
            if rc < 0 {
                eprintln!(
                    "[rawaccel] EVIOCSCLOCKID failed for {}: {}",
                    cand.open_path,
                    std::io::Error::last_os_error()
                );
            }
        }

        let det_dpi = detect_dpi_sysfs(&cand.open_path);
        let det_poll = detect_polling_rate(&cand.open_path);
        let det_batt = detect_battery_level(&cand.open_path);

        let vdev = create_virtual_device(&dev, &cand.name)?;
        dev.grab()
            .with_context(|| format!("grab failed (already grabbed or permission?): {}", cand.open_path))?;

        let supported_keys: Option<AttributeSet<Key>> =
            dev.supported_keys().map(|keys| keys.iter().collect());
        let supported_rel_axes: Option<AttributeSet<RelativeAxisType>> = dev
            .supported_relative_axes()
            .map(|axes| axes.iter().collect());
        let pressed_keys: HashSet<u16> = dev
            .get_key_state()
            .map(|keys| keys.iter().map(|k| k.0).collect())
            .unwrap_or_default();

        let modifier = Modifier::new_with_dpi(&profile.prof, profile.dev_cfg.dpi_factor());
        let raw_passthrough = profile.prof.raw_passthrough;
        let now_us = mono_now_us();
        Ok(Some(Self {
            name: cand.name.clone(),
            path: cand.display_path.clone(),
            open_path: cand.open_path.clone(),
            device_id: cand.device_id.clone(),
            dev,
            vdev,
            profile_name: profile.name.clone(),
            profile,
            modifier,
            raw_passthrough,
            rem_x: 0.0,
            rem_y: 0.0,
            events: EventState::new(supported_keys, supported_rel_axes, pressed_keys),
            emit_queue: EmitQueue::new(),
            report_buf: Vec::with_capacity((MAX_PENDING_EVENTS + 4) * std::mem::size_of::<InputEvent>()),
            emit_transient_errors: 0,
            last_emit_err_log: None,
            last_emit_retry: Instant::now(),
            last_frame_us: Some(now_us),
            last_flush_inst: Instant::now(),
            telemetry: TelemetrySnapshot::default(),
            latency: LatencyStats::default(),
            poll_samples: [0; POLL_RATE_SAMPLES],
            poll_count: 0,
            poll_next: 0,
            poll_tick: 0,
            real_polling_rate: 0,
            detected_dpi: det_dpi,
            detected_polling_rate: det_poll,
            detected_battery: det_batt,
        }))
    }

    pub fn fd(&self) -> i32 {
        self.dev.as_raw_fd()
    }

    pub fn snapshot(&self) -> DeviceSnapshot {
        DeviceSnapshot {
            name: self.name.clone(),
            path: self.path.clone(),
            device_id: self.device_id.clone(),
            profile: self.profile_name.clone(),
            raw_passthrough: self.raw_passthrough,
            dpi: self.profile.dev_cfg.dpi,
            poll_rate: self.profile.dev_cfg.polling_rate,
            detected_dpi: self.detected_dpi,
            detected_polling_rate: self.detected_polling_rate,
            real_polling_rate: self.real_polling_rate,
            detected_battery: self.detected_battery,
            latency: self.latency.summary(),
            telemetry: self.telemetry.clone(),
            emit_transient_errors: self.emit_transient_errors,
            emit_dropped_reports: self.emit_queue.dropped_reports,
            emit_pending_bytes: self.emit_queue.pending_len().min(u32::MAX as usize) as u32,
        }
    }

    /// Apply a (live-reloaded) profile in place without dropping the grab or
    /// recreating the virtual device.  Same-name edits preserve smoother
    /// state through `Modifier::reconfigure`.
    pub fn apply_profile(&mut self, prof: &DeviceProfile) {
        let mut prof = prof.clone();
        prof.sanitize();
        let name_unchanged = self.profile_name == prof.name
            && self.profile.device_id == prof.device_id;
        if name_unchanged {
            self.modifier.reconfigure(&prof.prof);
        } else {
            self.modifier = Modifier::new_with_dpi(&prof.prof, prof.dev_cfg.dpi_factor());
            self.rem_x = 0.0;
            self.rem_y = 0.0;
        }
        self.modifier.set_dpi_factor(prof.dev_cfg.dpi_factor());
        let raw = prof.prof.raw_passthrough;
        self.profile_name = prof.name.clone();
        self.profile = prof;
        self.raw_passthrough = raw;

        // Always clear stale telemetry on a profile apply (raw mode never
        // produces new samples, so old accel values must not linger).
        self.telemetry = TelemetrySnapshot::default();
        if raw {
            // Raw 1:1 passthrough must not carry acceleration telemetry,
            // latency or measured polling-rate history.
            self.latency.reset();
            self.real_polling_rate = 0;
            self.poll_count = 0;
            self.poll_next = 0;
            self.poll_tick = 0;
        }
        self.last_flush_inst = Instant::now();
        if self.last_frame_us.is_none() {
            self.last_frame_us = Some(mono_now_us());
        }
    }

    fn nominal_interval_ms(&self) -> f64 {
        let hz = if self.real_polling_rate > 0 {
            self.real_polling_rate as f64
        } else if self.detected_polling_rate > 0 {
            self.detected_polling_rate as f64
        } else if self.profile.dev_cfg.polling_rate > 0 {
            self.profile.dev_cfg.polling_rate as f64
        } else {
            125.0
        };
        1000.0 / hz.max(125.0)
    }

    fn feed_poll_interval(&mut self, interval_us: u64) {
        if !(100..=200_000).contains(&interval_us) {
            return;
        }
        self.poll_samples[self.poll_next] = interval_us;
        self.poll_next = (self.poll_next + 1) % POLL_RATE_SAMPLES;
        if self.poll_count < POLL_RATE_SAMPLES {
            self.poll_count += 1;
        }
        if self.poll_count >= 4 {
            self.poll_tick = self.poll_tick.wrapping_add(1);
            if self.poll_count < 16 || self.poll_tick >= POLL_RATE_SAMPLES {
                self.poll_tick = 0;
                let mut sorted = [0u64; POLL_RATE_SAMPLES];
                sorted[..self.poll_count].copy_from_slice(&self.poll_samples[..self.poll_count]);
                sorted[..self.poll_count].sort_unstable();
                let median = sorted[self.poll_count / 2];
                if median > 0 {
                    let rate = (1_000_000.0 / median as f64).round() as u32;
                    if (5..=10_000).contains(&rate) {
                        self.real_polling_rate = rate;
                    }
                }
            }
        }
    }

    pub fn has_pending_emit(&self) -> bool {
        self.emit_queue.has_pending()
    }

    /// Retry a previously deferred uinput backlog.  Called from the motion
    /// loop even without a new device event so a transient error recovers on
    /// its own; throttled to avoid spinning on a persistently full uinput
    /// queue.
    pub fn retry_pending_emit(&mut self, now: Instant) -> ProcessResult {
        if !self.emit_queue.has_pending() {
            return ProcessResult::Ok;
        }
        if now.duration_since(self.last_emit_retry) < Duration::from_millis(2) {
            return ProcessResult::Ok;
        }
        match self.try_flush_emit() {
            EmitOutcome::Fatal => ProcessResult::Disconnected,
            EmitOutcome::Sent | EmitOutcome::Deferred => ProcessResult::Ok,
        }
    }

    fn try_flush_emit(&mut self) -> EmitOutcome {
        self.last_emit_retry = Instant::now();
        if !self.emit_queue.has_pending() {
            return EmitOutcome::Sent;
        }
        let fd = self.vdev.as_raw_fd();
        loop {
            let (ptr, len) = {
                let rem = self.emit_queue.remaining();
                (rem.as_ptr(), rem.len())
            };
            let n = unsafe { libc::write(fd, ptr as *const libc::c_void, len) };
            if n > 0 {
                self.emit_queue.consume(n as usize);
                if !self.emit_queue.has_pending() {
                    return EmitOutcome::Sent;
                }
                // Partial write: finish the report immediately rather than
                // leaving a half-delivered packet for the next wakeup.
                continue;
            }
            let e = if n < 0 {
                std::io::Error::last_os_error()
            } else {
                std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "uinput write returned 0 bytes",
                )
            };
            if n < 0 && e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if is_transient_emit_error(&e) {
                self.emit_transient_errors = self.emit_transient_errors.saturating_add(1);
                let should_log = self
                    .last_emit_err_log
                    .map(|t| t.elapsed() >= Duration::from_secs(5))
                    .unwrap_or(true);
                if should_log {
                    eprintln!(
                        "[rawaccel] virtual write transient error for {} ({} bytes buffered, will retry): {e}",
                        self.name,
                        self.emit_queue.pending_len()
                    );
                    self.last_emit_err_log = Some(Instant::now());
                }
                return EmitOutcome::Deferred;
            }
            eprintln!("[rawaccel] virtual write failed for {}: {e}", self.name);
            return EmitOutcome::Fatal;
        }
    }

    fn flush_report(
        &mut self,
        frame_ts_us: Option<u64>,
        out: &mut Vec<InputEvent>,
        anchor: &mut Instant,
    ) -> bool {
        out.clear();
        for (et, code, val) in self.events.pending.drain(..) {
            out.push(InputEvent::new(et, code, val));
        }

        let has_motion = self.events.dx != 0.0 || self.events.dy != 0.0;
        let mut interval_us: Option<u64> = None;
        let dt_raw = match (self.last_frame_us, frame_ts_us) {
            (Some(last), Some(cur)) if cur > last => {
                interval_us = Some(cur - last);
                let gap_ms = (cur - last) as f64 / 1000.0;
                if gap_ms >= IDLE_GAP_MS {
                    // After a real idle pause measure the fresh motion against
                    // one nominal poll period instead of the whole idle gap.
                    self.nominal_interval_ms()
                } else {
                    gap_ms
                }
            }
            _ => {
                let elapsed = self.last_flush_inst.elapsed().as_secs_f64() * 1000.0;
                if elapsed > 0.01 && elapsed < IDLE_GAP_MS {
                    elapsed
                } else {
                    self.nominal_interval_ms()
                }
            }
        };
        self.last_flush_inst = Instant::now();
        if let Some(cur) = frame_ts_us {
            self.last_frame_us = Some(cur);
        } else {
            self.last_frame_us = Some(mono_now_us());
        }

        let passthrough = self.raw_passthrough;
        if !passthrough {
            if let Some(interval) = interval_us {
                self.feed_poll_interval(interval);
            }
        }

        let measured_rate_hz = if self.real_polling_rate > 0 {
            self.real_polling_rate
        } else {
            self.detected_polling_rate.max(0) as u32
        };
        let dt_ms = self
            .profile
            .dev_cfg
            .effective_time_ms_with_rate(dt_raw, measured_rate_hz);
        if has_motion {
            let raw = Vec2d::new(self.events.dx, self.events.dy);
            let dpi_factor = self.profile.dev_cfg.dpi_factor();
            let (oxf, oyf) = if passthrough {
                (self.events.dx, self.events.dy)
            } else {
                let mut res = self.modifier.modify_with_dpi(raw, dt_ms, dpi_factor);
                if !res.x.is_finite() || !res.y.is_finite() {
                    res = raw;
                }
                (res.x + self.rem_x, res.y + self.rem_y)
            };
            let ox = if oxf.is_finite() { oxf.trunc() } else { 0.0 };
            let oy = if oyf.is_finite() { oyf.trunc() } else { 0.0 };
            if !passthrough {
                self.rem_x = oxf - ox;
                self.rem_y = oyf - oy;
                if !self.rem_x.is_finite() {
                    self.rem_x = 0.0;
                }
                if !self.rem_y.is_finite() {
                    self.rem_y = 0.0;
                }
            } else {
                self.rem_x = 0.0;
                self.rem_y = 0.0;
            }
            let oxi = ox.clamp(-32767.0, 32767.0) as i32;
            let oyi = oy.clamp(-32767.0, 32767.0) as i32;
            if oxi != 0 {
                out.push(InputEvent::new(
                    EventType::RELATIVE,
                    RelativeAxisType::REL_X.0,
                    oxi,
                ));
            }
            if oyi != 0 {
                out.push(InputEvent::new(
                    EventType::RELATIVE,
                    RelativeAxisType::REL_Y.0,
                    oyi,
                ));
            }
            if !passthrough {
                let ips_factor = dpi_factor / dt_ms;
                let in_ips = raw.x.hypot(raw.y) * ips_factor;
                let out_ips = (oxi as f64).hypot(oyi as f64) * ips_factor;
                self.telemetry = TelemetrySnapshot {
                    speed_ips: if in_ips.is_finite() { in_ips } else { 0.0 },
                    out_ips: if out_ips.is_finite() { out_ips } else { 0.0 },
                    gain: if in_ips > 0.0 && in_ips.is_finite() && out_ips.is_finite() {
                        out_ips / in_ips
                    } else {
                        0.0
                    },
                    dx: raw.x,
                    dy: raw.y,
                    wall_ms: mono_raw_now_ms(),
                    samples: self.telemetry.samples.wrapping_add(1),
                };
            }
        }
        self.events.dx = 0.0;
        self.events.dy = 0.0;

        if !out.is_empty() {
            encode_report(out, &mut self.report_buf);
            let enqueued = self.emit_queue.enqueue(&self.report_buf);
            match self.try_flush_emit() {
                EmitOutcome::Sent => {
                    if enqueued && !passthrough {
                        let elapsed_us = anchor.elapsed().as_secs_f64() * 1e6;
                        self.latency.record(elapsed_us);
                    }
                }
                EmitOutcome::Deferred => {
                    // Report stays queued in order; the motion loop retries.
                }
                EmitOutcome::Fatal => return false,
            }
            *anchor = Instant::now();
        }
        true
    }

    /// Drain all pending evdev events for this device, applying the modifier
    /// and writing one uinput report per hardware SYN_REPORT.
    pub fn process_events(
        &mut self,
        in_scratch: &mut Vec<InputEvent>,
        out_scratch: &mut Vec<InputEvent>,
    ) -> ProcessResult {
        if self.emit_queue.has_pending() {
            if matches!(self.try_flush_emit(), EmitOutcome::Fatal) {
                return ProcessResult::Disconnected;
            }
        }
        let mut anchor = Instant::now();
        let mut drained = 0usize;
        loop {
            in_scratch.clear();
            match self.dev.fetch_events() {
                Ok(events) => {
                    in_scratch.extend(events);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return ProcessResult::Disconnected,
            }
            if in_scratch.is_empty() {
                break;
            }
            drained += in_scratch.len();
            for ev in in_scratch.iter() {
                let et = ev.event_type();
                let code = ev.code();
                let val = ev.value();
                match self.events.handle_event(et, code, val) {
                    EventAction::Continue => {}
                    EventAction::Flush => {
                        let ts = event_us(ev);
                        if !self.flush_report(ts, out_scratch, &mut anchor) {
                            return ProcessResult::Disconnected;
                        }
                    }
                    EventAction::Resync => {
                        let ts = event_us(ev);
                        match self.dev.get_key_state() {
                            Ok(keys) => self.events.resync_keys(&keys),
                            Err(e) => eprintln!(
                                "[rawaccel] failed to resync key state for {}: {e}",
                                self.name
                            ),
                        }
                        if !self.flush_report(ts, out_scratch, &mut anchor) {
                            return ProcessResult::Disconnected;
                        }
                    }
                }
            }
            if drained >= MAX_DRAIN_PER_BATCH {
                break;
            }
        }
        ProcessResult::Ok
    }
}

impl Drop for DeviceState {
    fn drop(&mut self) {
        let _ = self.dev.ungrab();
    }
}

/// Collect the device ids/paths currently attached (used by scans/tests).
pub fn open_sets(devices: &std::collections::HashMap<i32, DeviceState>) -> (HashSet<String>, HashSet<String>) {
    let mut paths = HashSet::new();
    let mut ids = HashSet::new();
    for d in devices.values() {
        paths.insert(d.open_path.clone());
        paths.insert(d.path.clone());
        ids.insert(d.device_id.clone());
    }
    (paths, ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(list: &[Key]) -> AttributeSet<Key> {
        list.iter().copied().collect()
    }

    fn axes(list: &[RelativeAxisType]) -> AttributeSet<RelativeAxisType> {
        list.iter().copied().collect()
    }

    fn state(keys_list: &[Key], axes_list: &[RelativeAxisType]) -> EventState {
        EventState::new(
            Some(keys(keys_list)),
            Some(axes(axes_list)),
            HashSet::new(),
        )
    }

    const SYN: EventType = EventType::SYNCHRONIZATION;
    const KEY: EventType = EventType::KEY;
    const REL: EventType = EventType::RELATIVE;

    #[test]
    fn syn_dropped_discards_until_next_syn_report_then_resyncs_keys() {
        let mut s = state(&[Key::BTN_LEFT, Key::BTN_RIGHT], &[RelativeAxisType::REL_X, RelativeAxisType::REL_Y]);
        assert!(matches!(s.handle_event(KEY, Key::BTN_LEFT.0, 1), EventAction::Continue));
        assert_eq!(s.pressed_keys, HashSet::from([Key::BTN_LEFT.0]));
        assert!(matches!(s.handle_event(SYN, SYN_REPORT, 0), EventAction::Flush));
        s.pending.clear();

        assert!(matches!(s.handle_event(REL, REL_X, 12), EventAction::Continue));
        assert!(matches!(s.handle_event(SYN, SYN_DROPPED, 0), EventAction::Continue));
        assert_eq!(s.dx, 0.0);
        assert!(s.pending.is_empty());
        assert!(s.syncing_lost);

        // Everything after SYN_DROPPED and before the next SYN_REPORT is ignored.
        assert!(matches!(s.handle_event(REL, REL_X, 99), EventAction::Continue));
        assert!(matches!(s.handle_event(KEY, Key::BTN_RIGHT.0, 1), EventAction::Continue));
        assert!(matches!(s.handle_event(SYN, 1, 0), EventAction::Continue));
        assert_eq!(s.dx, 0.0);
        assert!(s.pending.is_empty());

        // Next SYN_REPORT leaves the lost state and requests a kernel resync.
        assert!(matches!(s.handle_event(SYN, SYN_REPORT, 0), EventAction::Resync));
        assert!(!s.syncing_lost);
        s.resync_keys(&keys(&[Key::BTN_RIGHT]));
        // BTN_LEFT was released and BTN_RIGHT pressed while events were lost.
        assert_eq!(
            s.pending,
            vec![
                (KEY, Key::BTN_LEFT.0, 0),
                (KEY, Key::BTN_RIGHT.0, 1),
            ]
        );
        assert_eq!(s.pressed_keys, HashSet::from([Key::BTN_RIGHT.0]));

        // Subsequent normal reports work again.
        assert!(matches!(s.handle_event(REL, REL_Y, 4), EventAction::Continue));
        assert!(matches!(s.handle_event(SYN, SYN_REPORT, 0), EventAction::Flush));
        assert_eq!(s.dy, 4.0);
    }

    #[test]
    fn pending_filters_unsupported_and_non_input_events() {
        let mut s = state(
            &[Key::BTN_LEFT],
            &[RelativeAxisType::REL_X, RelativeAxisType::REL_Y, RelativeAxisType::REL_WHEEL],
        );
        assert!(matches!(s.handle_event(EventType::MISC, 0x04, 1), EventAction::Continue));
        assert!(matches!(s.handle_event(KEY, Key::KEY_A.0, 1), EventAction::Continue));
        assert!(matches!(s.handle_event(REL, RelativeAxisType::REL_Z.0, 3), EventAction::Continue));
        assert!(s.pending.is_empty());

        assert!(matches!(s.handle_event(KEY, Key::BTN_LEFT.0, 1), EventAction::Continue));
        assert!(matches!(s.handle_event(REL, RelativeAxisType::REL_WHEEL.0, -1), EventAction::Continue));
        assert!(matches!(s.handle_event(REL, REL_X, 2), EventAction::Continue));
        assert!(matches!(s.handle_event(REL, REL_Y, 5), EventAction::Continue));
        assert_eq!(
            s.pending,
            vec![
                (KEY, Key::BTN_LEFT.0, 1),
                (REL, RelativeAxisType::REL_WHEEL.0, -1),
            ]
        );
        assert_eq!((s.dx, s.dy), (2.0, 5.0));
        assert_eq!(s.pressed_keys, HashSet::from([Key::BTN_LEFT.0]));
    }

    #[test]
    fn key_release_updates_pressed_state_and_pending() {
        let mut s = state(&[Key::BTN_LEFT], &[]);
        s.handle_event(KEY, Key::BTN_LEFT.0, 1);
        s.handle_event(KEY, Key::BTN_LEFT.0, 0);
        s.handle_event(KEY, Key::BTN_LEFT.0, 2); // autorepeat does not alter state
        assert_eq!(
            s.pending,
            vec![
                (KEY, Key::BTN_LEFT.0, 1),
                (KEY, Key::BTN_LEFT.0, 0),
                (KEY, Key::BTN_LEFT.0, 2),
            ]
        );
        assert!(s.pressed_keys.is_empty());
    }

    #[test]
    fn transient_emit_errors_are_classified() {
        for kind in [
            std::io::ErrorKind::WouldBlock,
            std::io::ErrorKind::Interrupted,
            std::io::ErrorKind::TimedOut,
        ] {
            assert!(is_transient_emit_error(&std::io::Error::new(kind, "x")));
        }
        for kind in [
            std::io::ErrorKind::BrokenPipe,
            std::io::ErrorKind::NotFound,
            std::io::ErrorKind::InvalidInput,
        ] {
            assert!(!is_transient_emit_error(&std::io::Error::new(kind, "x")));
        }
    }

    #[test]
    fn emit_queue_preserves_order_offsets_and_backlog_bound() {
        let mut q = EmitQueue::new();
        assert!(!q.has_pending());
        assert!(q.enqueue(&[1, 2, 3]));
        assert!(q.enqueue(&[4, 5]));
        assert_eq!(q.remaining(), &[1, 2, 3, 4, 5]);

        // Partial write consumes only the delivered prefix; the next report
        // is appended intact behind the unsent suffix.
        q.consume(2);
        assert_eq!(q.remaining(), &[3, 4, 5]);
        assert!(q.enqueue(&[6, 7]));
        assert_eq!(q.remaining(), &[3, 4, 5, 6, 7]);
        let all = q.pending_len();
        q.consume(all);
        assert!(!q.has_pending());
        assert_eq!(q.pending_len(), 0);

        // Bounded backlog: once full, new whole reports are refused with a
        // counter bump while already queued bytes remain untouched.
        let chunk = vec![9u8; 1024];
        let mut full = EmitQueue::new();
        let mut accepted = 0usize;
        while full.enqueue(&chunk) {
            accepted += 1;
            assert!(accepted <= MAX_PENDING_EMIT_BYTES / chunk.len());
        }
        assert_eq!(accepted, MAX_PENDING_EMIT_BYTES / chunk.len());
        assert_eq!(full.pending_len(), MAX_PENDING_EMIT_BYTES);
        assert_eq!(full.dropped_reports, 1);
        assert_eq!(&full.remaining()[..1024], &chunk[..]);
        // Draining frees the queue and allows fresh reports again.
        let n = full.pending_len();
        full.consume(n);
        assert!(full.enqueue(&chunk));
        assert_eq!(full.pending_len(), 1024);
    }

    #[test]
    fn encode_report_appends_syn_and_matches_input_event_size() {
        let out = [
            InputEvent::new(EventType::RELATIVE, REL_X, 3),
            InputEvent::new(EventType::RELATIVE, REL_Y, -2),
        ];
        let mut buf = Vec::new();
        encode_report(&out, &mut buf);
        let ev_size = std::mem::size_of::<InputEvent>();
        assert_eq!(buf.len(), 3 * ev_size);
        // Final event is SYN_REPORT: type 0, code 0, value 0.
        let syn = &buf[2 * ev_size..];
        assert_eq!(&syn[ev_size - 8..ev_size - 4], &[0u8, 0, 0, 0]);
        assert_eq!(&syn[ev_size - 4..], &[0u8, 0, 0, 0]);
    }
}
