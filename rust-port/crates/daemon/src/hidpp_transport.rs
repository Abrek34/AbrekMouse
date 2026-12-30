#![allow(dead_code)]
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::io::AsRawFd;
use std::path::Path;

// Minimal HID++ transport skeleton (Rust port).
// Full parity with original C++ transport (feature discovery, report IOCTLs, notifications,
// per-device quirks) is a follow-up.

pub struct HidppTransport {
    file: File,
    path: String,
}

impl HidppTransport {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path_str = path.as_ref().to_string_lossy().to_string();
        let file = OpenOptions::new().read(true).write(true).open(&path)?;
        Ok(Self { file, path: path_str })
    }

    pub fn path(&self) -> &str { &self.path }

    pub fn write_report(&mut self, report: &[u8]) -> std::io::Result<usize> {
        self.file.write(report)
    }

    pub fn read_report(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }

    pub fn fd(&self) -> i32 { self.file.as_raw_fd() }
}
use rawaccel_core::logitech::{build_short_request, parse_feature_index_reply, HidppFeature, HIDPP_SOFTWARE_ID};
use std::time::{Duration, Instant};

impl HidppTransport {
    pub fn read_report_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        use std::os::unix::io::AsRawFd;
        let fd = self.file.as_raw_fd();
        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        let rc = unsafe { libc::poll(&mut pfd as *mut libc::pollfd, 1, ms) };
        if rc == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "hidpp read timeout"));
        }
        if rc < 0 {
            return Err(std::io::Error::last_os_error());
        }
        self.read_report(buf)
    }

    pub fn request_short(&mut self, device_index: u8, feature_index: u8, function: u8, params: &[u8], timeout: Duration) -> std::io::Result<Option<[u8; 20]>> {
        let req = build_short_request(device_index, feature_index, function, params);
        self.write_report(&req)?;
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline { return Ok(None); }
            let remain = deadline - now;
            let mut buf = [0u8; 64];
            let n = match self.read_report_timeout(&mut buf, remain) {
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return Ok(None),
                Err(e) => return Err(e),
            };
            if n < 7 { continue; }
            // match HID++ 2.0 response: report id 0x10/0x11, same device/feature, same sw id
            let report_id = buf[0];
            if report_id != 0x10 && report_id != 0x11 { continue; }
            let dev = buf[1];
            let feat = buf[2];
            let fn_sw = buf[3];
            let sw = fn_sw & 0x0F;
            let is_error = feat == 0xFF;
            if dev != device_index { continue; }
            if is_error {
                // HID++ error frame: params include original feature/function
                if n >= 6 && buf[4] == feature_index && sw == (HIDPP_SOFTWARE_ID & 0x0F) {
                    return Ok(None);
                }
                continue;
            }
            if feat == feature_index && sw == (HIDPP_SOFTWARE_ID & 0x0F) {
                let mut out = [0u8; 20];
                let copy_n = n.min(20);
                out[..copy_n].copy_from_slice(&buf[..copy_n]);
                return Ok(Some(out));
            }
        }
    }

    pub fn get_feature_index(&mut self, device_index: u8, feature: HidppFeature, timeout: Duration) -> std::io::Result<Option<u8>> {
        let id = feature as u16;
        let params = [(id >> 8) as u8, (id & 0xFF) as u8];
        let reply = self.request_short(device_index, 0x00, 0x00 /* GetFeature */, &params, timeout)?;
        let idx = reply.and_then(|r| parse_feature_index_reply(&r));
        Ok(match idx {
            Some(0) if !matches!(feature, HidppFeature::Root) => None,
            other => other,
        })
    }

    pub fn ping_device(&mut self, device_index: u8, timeout: Duration) -> std::io::Result<bool> {
        // IRoot.GetProtocolVersion (feature 0x0000, function 1) is a common probe.
        let params = [0x00, 0x00, 0x00]; // ping payload
        let reply = self.request_short(device_index, 0x00, 0x01, &params, timeout)?;
        Ok(reply.is_some())
    }
}

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct HidrawDevInfo {
    pub bustype: u32,
    pub vendor: i16,
    pub product: i16,
}

const HIDIOCGRAWINFO: libc::c_ulong = 0x80084803; // _IOR('H', 0x03, struct hidraw_devinfo) on Linux

pub fn hidraw_devinfo(fd: i32) -> Option<HidrawDevInfo> {
    let mut info = HidrawDevInfo::default();
    let rc = unsafe { libc::ioctl(fd, HIDIOCGRAWINFO as _, &mut info as *mut HidrawDevInfo) };
    if rc < 0 { None } else { Some(info) }
}

pub fn scan_logitech_hidraw() -> Vec<(String, HidrawDevInfo)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/dev") else { return out; };
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else { continue; };
        if !name.starts_with("hidraw") { continue; }
        if let Ok(t) = HidppTransport::open(&path) {
            if let Some(info) = hidraw_devinfo(t.fd()) {
                let vendor = info.vendor as u16;
                if vendor == 0x046d {
                    out.push((path.to_string_lossy().to_string(), info));
                }
            }
        }
    }
    out.sort_by(|a,b| a.0.cmp(&b.0));
    out
}
use rawaccel_core::logitech::parse_dpi_list_reply;

#[derive(Debug, Clone, Default)]
pub struct HidppDeviceStatus {
    pub path: String,
    pub vendor: u16,
    pub product: u16,
    pub device_index: u8,
    pub dpi_list: Vec<u16>,
    pub dpi: Option<u16>,
    pub report_rate_ms: Option<u16>,
}

fn try_device_indices() -> [u8; 9] { [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x00, 0x0A, 0xFF] }

pub fn query_basic_status(path: &str) -> std::io::Result<HidppDeviceStatus> {
    let mut t = HidppTransport::open(path)?;
    let info = hidraw_devinfo(t.fd()).unwrap_or_default();
    let mut st = HidppDeviceStatus {
        path: path.to_string(),
        vendor: info.vendor as u16,
        product: info.product as u16,
        ..Default::default()
    };

    for idx in try_device_indices() {
        // Adjustable DPI (0x2201)
        if let Ok(Some(feat_idx)) = t.get_feature_index(idx, HidppFeature::AdjustableDpi, Duration::from_millis(120)) {
            st.device_index = idx;
            // getSensorCount (fn 0) -> count at param0 (best-effort)
            // getSensorDpiList (fn 1, sensor 0)
            if let Ok(Some(reply)) = t.request_short(idx, feat_idx, 1, &[0x00], Duration::from_millis(120)) {
                st.dpi_list = parse_dpi_list_reply(&reply);
            }
            // getSensorDpi (fn 2, sensor 0)
            if let Ok(Some(reply)) = t.request_short(idx, feat_idx, 2, &[0x00], Duration::from_millis(120)) {
                if reply.len() >= 8 {
                    let dpi = u16::from_be_bytes([reply[4], reply[5]]);
                    if dpi > 0 { st.dpi = Some(dpi); }
                }
            }
        } else if let Ok(Some(feat_idx)) = t.get_feature_index(idx, HidppFeature::ExtendedAdjustableDpi, Duration::from_millis(120)) {
            st.device_index = idx;
            if let Ok(Some(reply)) = t.request_short(idx, feat_idx, 1, &[0x00], Duration::from_millis(120)) {
                st.dpi_list = parse_dpi_list_reply(&reply);
            }
            if let Ok(Some(reply)) = t.request_short(idx, feat_idx, 2, &[0x00], Duration::from_millis(120)) {
                if reply.len() >= 8 {
                    let dpi = u16::from_be_bytes([reply[4], reply[5]]);
                    if dpi > 0 { st.dpi = Some(dpi); }
                }
            }
        }

        // Report rate (0x8060)
        if let Ok(Some(feat_idx)) = t.get_feature_index(idx, HidppFeature::ReportRate, Duration::from_millis(120)) {
            st.device_index = idx;
            if let Ok(Some(reply)) = t.request_short(idx, feat_idx, 0, &[], Duration::from_millis(120)) {
                if reply.len() >= 5 && reply[4] > 0 { st.report_rate_ms = Some(reply[4] as u16); }
            }
        }
        if st.dpi.is_some() || !st.dpi_list.is_empty() || st.report_rate_ms.is_some() {
            break;
        }
    }
    Ok(st)
}

pub fn set_dpi(path: &str, dpi: u16) -> std::io::Result<bool> {
    let mut t = HidppTransport::open(path)?;
    for idx in try_device_indices() {
        if let Ok(Some(feat_idx)) = t.get_feature_index(idx, HidppFeature::AdjustableDpi, Duration::from_millis(120)) {
            let params = [0x00, (dpi >> 8) as u8, (dpi & 0xFF) as u8]; // sensor 0
            let reply = t.request_short(idx, feat_idx, 3, &params, Duration::from_millis(150))?;
            return Ok(reply.is_some());
        }
        if let Ok(Some(feat_idx)) = t.get_feature_index(idx, HidppFeature::ExtendedAdjustableDpi, Duration::from_millis(120)) {
            let params = [0x00, (dpi >> 8) as u8, (dpi & 0xFF) as u8];
            let reply = t.request_short(idx, feat_idx, 3, &params, Duration::from_millis(150))?;
            return Ok(reply.is_some());
        }
    }
    Ok(false)
}

pub fn set_report_rate_ms(path: &str, ms: u8) -> std::io::Result<bool> {
    let mut t = HidppTransport::open(path)?;
    for idx in try_device_indices() {
        if let Ok(Some(feat_idx)) = t.get_feature_index(idx, HidppFeature::ReportRate, Duration::from_millis(120)) {
            let reply = t.request_short(idx, feat_idx, 1, &[ms], Duration::from_millis(150))?;
            return Ok(reply.is_some());
        }
    }
    Ok(false)
}

pub fn query_battery(path: &str) -> std::io::Result<Option<(u8, u8)>> {
    // Returns (level_percent, status) best-effort.
    let mut t = HidppTransport::open(path)?;
    for idx in try_device_indices() {
        if let Ok(Some(feat_idx)) = t.get_feature_index(idx, HidppFeature::UnifiedBattery, Duration::from_millis(120)) {
            // getStatus (fn 0)
            if let Ok(Some(reply)) = t.request_short(idx, feat_idx, 0, &[], Duration::from_millis(150)) {
                if reply.len() >= 7 {
                    return Ok(Some((reply[4], reply[5]))); // level, status
                }
            }
        }
        if let Ok(Some(feat_idx)) = t.get_feature_index(idx, HidppFeature::BatteryStatus, Duration::from_millis(120)) {
            if let Ok(Some(reply)) = t.request_short(idx, feat_idx, 0, &[], Duration::from_millis(150)) {
                if reply.len() >= 7 {
                    return Ok(Some((reply[4], reply[6]))); // level, status (approx)
                }
            }
        }
    }
    Ok(None)
}
