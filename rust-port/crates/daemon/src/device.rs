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
use std::collections::HashSet;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::{Instant, UNIX_EPOCH};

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

/// Resolve `/dev/input/eventN` to the matching `/dev/input/by-id/...`
/// symlink (preferring `-event-mouse`), falling back to the original path.
pub fn resolve_stable_id(event_node: &str) -> String {
    let Ok(real_event) = std::fs::canonicalize(event_node) else {
        return event_node.to_string();
    };
    let Ok(entries) = std::fs::read_dir("/dev/input/by-id") else {
        return event_node.to_string();
    };
    let mut best: Option<String> = None;
    for ent in entries.flatten() {
        let link = ent.path();
        let Ok(target) = std::fs::canonicalize(&link) else {
            continue;
        };
        if target != real_event {
            continue;
        }
        let link_s = link.to_string_lossy().to_string();
        match &best {
            None => best = Some(link_s),
            Some(b) if link_s.contains("-event-mouse") && !b.contains("-event-mouse") => {
                best = Some(link_s);
            }
            _ => {}
        }
    }
    best.unwrap_or_else(|| event_node.to_string())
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
pub fn compute_device_id(dev: &Device, open_path: &str) -> String {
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
            format!(
                "usb:{vendor:04x}:{product:04x}:{}",
                resolve_stable_id(open_path)
            )
        }
    } else if let Some(s) = uniq {
        s
    } else {
        resolve_stable_id(open_path)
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
pub fn scan_mouse_candidates() -> Vec<Candidate> {
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return Vec::new();
    };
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
        let Ok(dev) = Device::open(&path) else {
            continue;
        };
        let name = dev.name().unwrap_or("?").to_string();
        if !is_physical_mouse(&dev, &name) {
            continue;
        }
        let device_id = compute_device_id(&dev, &open_path);
        let display_path = resolve_stable_id(&open_path);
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
    last_emit_err_log: Option<Instant>,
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
            last_emit_err_log: None,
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
            latency: self.latency.snapshot(),
            telemetry: self.telemetry.clone(),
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

        let dt_ms = self.profile.dev_cfg.effective_time_ms(dt_raw);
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
            if let Err(e) = self.vdev.emit(out) {
                if is_transient_emit_error(&e) {
                    // Transient uinput back-pressure: drop this report and keep
                    // the device attached instead of tearing down the grab.
                    let should_log = self
                        .last_emit_err_log
                        .map(|t| t.elapsed() >= std::time::Duration::from_secs(5))
                        .unwrap_or(true);
                    if should_log {
                        eprintln!(
                            "[rawaccel] virtual write transient error for {} (report dropped): {e}",
                            self.name
                        );
                        self.last_emit_err_log = Some(Instant::now());
                    }
                    *anchor = Instant::now();
                    return true;
                }
                eprintln!(
                    "[rawaccel] virtual write failed for {}: {e}",
                    self.name
                );
                return false;
            }
            if !passthrough {
                let elapsed_us = anchor.elapsed().as_secs_f64() * 1e6;
                self.latency.record(elapsed_us);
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
}
