#![allow(dead_code)]
use rawaccel_core::logitech::{logitech_receiver_max_paired_devices, HidppFeature};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::time::{Duration, Instant};

const REPORT_ID_SHORT: u8 = 0x10;
const REPORT_ID_LONG: u8 = 0x11;
const REPORT_ID_VERY_LONG: u8 = 0x12;

const FEATURE_SET_ID: u16 = 0x0001;

fn ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

pub struct HidppTransport {
    file: File,
    path: String,
    next_sw_id: u8,
    feature_cache: HashMap<(u8, u16), u8>,
}

impl HidppTransport {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path_str = path.as_ref().to_string_lossy().to_string();
        let file = OpenOptions::new().read(true).write(true).open(&path)?;
        Ok(Self {
            file,
            path: path_str,
            next_sw_id: 1,
            feature_cache: HashMap::new(),
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn write_report(&mut self, report: &[u8]) -> std::io::Result<usize> {
        self.file.write(report)
    }

    pub fn read_report(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }

    pub fn fd(&self) -> i32 {
        self.file.as_raw_fd()
    }

    fn alloc_sw_id(&mut self) -> u8 {
        let id = self.next_sw_id;
        self.next_sw_id = if self.next_sw_id >= 15 {
            1
        } else {
            self.next_sw_id + 1
        };
        id
    }

    pub fn read_report_timeout(
        &mut self,
        buf: &mut [u8],
        timeout: Duration,
    ) -> std::io::Result<usize> {
        let fd = self.file.as_raw_fd();
        let deadline = Instant::now() + timeout;
        loop {
            let Some(remain) = deadline.checked_duration_since(Instant::now()) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "hidpp read timeout",
                ));
            };
            let ms = remain.as_millis().min(i32::MAX as u128) as i32;
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd as *mut libc::pollfd, 1, ms) };
            if rc == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "hidpp read timeout",
                ));
            }
            if rc < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "hidpp hidraw hangup",
                ));
            }
            return self.read_report(buf);
        }
    }

    /// Send a HID++ 2.0 feature request as a LONG (0x11) report and wait for
    /// the matching reply. Returns the payload bytes (everything after the
    /// 4-byte header).
    ///
    /// HID++ 2.0 feature calls are sent as long frames even for short
    /// payloads. The PRO X 2 (on a Lightspeed receiver, e.g. 046d:c54d) rejects
    /// SHORT (0x10) feature frames with error UNKNOWN_DEVICE (0x08), which is
    /// why short-only requests never returned DPI/rate/battery data.
    pub fn request_feature(
        &mut self,
        device_index: u8,
        feature_index: u8,
        function: u8,
        params: &[u8],
        timeout: Duration,
    ) -> std::io::Result<Option<Vec<u8>>> {
        let sw = self.alloc_sw_id();
        let function = function & 0x0F;
        let mut req = [0u8; 20];
        req[0] = REPORT_ID_LONG;
        req[1] = device_index;
        req[2] = feature_index;
        req[3] = (function << 4) | (sw & 0x0F);
        for (i, b) in params.iter().take(16).enumerate() {
            req[4 + i] = *b;
        }
        match self.write_report(&req) {
            Ok(_) => {}
            // Receiver interfaces that do not carry HID++ report a broken pipe.
            // Treat that as "no reply" so callers can try the next target/node.
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::NotFound
                ) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e),
        }

        let deadline = Instant::now() + timeout;
        loop {
            let Some(remain) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(None);
            };
            let mut buf = [0u8; 64];
            let n = match self.read_report_timeout(&mut buf, remain) {
                Ok(n) => n,
                Err(e)
                    if e.kind() == std::io::ErrorKind::TimedOut
                        || e.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    if e.kind() == std::io::ErrorKind::TimedOut {
                        return Ok(None);
                    }
                    continue;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                    ) =>
                {
                    return Ok(None);
                }
                Err(e) => return Err(e),
            };
            if n != 7 && n != 20 && n != 64 {
                continue;
            }
            if buf[0] != REPORT_ID_SHORT
                && buf[0] != REPORT_ID_LONG
                && buf[0] != REPORT_ID_VERY_LONG
            {
                continue;
            }
            if buf[1] != device_index {
                continue;
            }
            // HID++ 2.0 error frame: feature index 0xFF/0x8F.
            if buf[2] == 0xFF || buf[2] == 0x8F {
                if (buf[3] & 0x0F) == sw {
                    return Ok(None);
                }
                continue;
            }
            if buf[2] != feature_index
                || (buf[3] >> 4) != function
                || (buf[3] & 0x0F) != sw
            {
                continue;
            }
            return Ok(Some(buf[4..n].to_vec()));
        }
    }

    /// Resolve the dynamic feature index via ROOT.GetFeature.
    pub fn get_feature_index_raw(
        &mut self,
        device_index: u8,
        feature_id: u16,
        timeout: Duration,
    ) -> std::io::Result<Option<u8>> {
        let params = [
            (feature_id >> 8) as u8,
            (feature_id & 0xFF) as u8,
            0u8,
        ];
        let reply = self.request_feature(device_index, 0x00, 0x00, &params, timeout)?;
        Ok(reply
            .and_then(|p| p.first().copied())
            .filter(|idx| *idx != 0))
    }

    pub fn resolve_feature(
        &mut self,
        device_index: u8,
        feature: HidppFeature,
        timeout: Duration,
    ) -> std::io::Result<Option<u8>> {
        let id = feature as u16;
        if let Some(&idx) = self.feature_cache.get(&(device_index, id)) {
            return Ok(Some(idx));
        }
        let Some(idx) = self.get_feature_index_raw(device_index, id, timeout)? else {
            return Ok(None);
        };
        self.feature_cache.insert((device_index, id), idx);
        Ok(Some(idx))
    }

    pub fn get_feature_index(
        &mut self,
        device_index: u8,
        feature: HidppFeature,
        timeout: Duration,
    ) -> std::io::Result<Option<u8>> {
        self.resolve_feature(device_index, feature, timeout)
    }

    /// Find the HID++ 2.0 device index active on this hidraw node.
    ///
    /// Receiver nodes expose the paired mouse on indexes 1..N, while a
    /// directly connected (or device-specific) node usually answers on 0xFF
    /// or 0x00. FeatureSet (0x0001) is mandatory on HID++ 2.0 devices and is
    /// used as the cheap presence probe.
    pub fn find_active_device(&mut self, product_id: u16) -> std::io::Result<Option<u8>> {
        let mut candidates: Vec<u8> = Vec::new();
        let paired = logitech_receiver_max_paired_devices(product_id);
        let receiver_node = paired > 0;
        if receiver_node {
            // Receiver node: the HID++ endpoint we can actually control is the
            // paired mouse on slot 1..N.  Do not fall back to 0xFF/0x00 here:
            // those identify the receiver shell, which carries no mouse
            // DPI/rate features.
            for i in 1..=(paired as u8).min(6) {
                candidates.push(i);
            }
        } else {
            // Direct/device-specific node (e.g. hidraw4 for PRO X 2).
            candidates.push(0xFF);
            candidates.push(0x00);
            for i in 1..=6u8 {
                candidates.push(i);
            }
        }
        let mut first = true;
        let mut first_slot = true;
        for idx in candidates {
            // A sleeping wireless mouse can take >1s to answer the first
            // request; C++ reference waits 3000ms on the first paired slot,
            // then 900ms for the remaining candidates.
            let timeout = if first {
                ms(3000)
            } else if !receiver_node && idx >= 1 && !first_slot {
                ms(300)
            } else {
                ms(900)
            };
            if idx >= 1 {
                first_slot = false;
            }
            first = false;
            if self
                .get_feature_index_raw(idx, FEATURE_SET_ID, timeout)?
                .is_some()
            {
                return Ok(Some(idx));
            }
        }
        Ok(None)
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
    if rc < 0 {
        None
    } else {
        Some(info)
    }
}

/// Kernel-exposed HID name for a /dev/hidrawX node (e.g. "Logitech PRO X 2").
pub fn hidraw_name(path: &str) -> String {
    let Some(name) = Path::new(path).file_name().and_then(|s| s.to_str()) else {
        return String::new();
    };
    let uevent_path = format!("/sys/class/hidraw/{}/device/uevent", name);
    if let Ok(text) = std::fs::read_to_string(uevent_path) {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("HID_NAME=") {
                return rest.trim().to_string();
            }
        }
    }
    String::new()
}

pub fn scan_logitech_hidraw() -> Vec<(String, HidrawDevInfo)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/dev") else {
        return out;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.starts_with("hidraw") {
            continue;
        }
        if let Ok(t) = HidppTransport::open(&path) {
            if let Some(info) = hidraw_devinfo(t.fd()) {
                let vendor = info.vendor as u16;
                if vendor == 0x046d {
                    out.push((path.to_string_lossy().to_string(), info));
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[derive(Debug, Clone, Default)]
pub struct HidppDeviceStatus {
    pub path: String,
    pub vendor: u16,
    pub product: u16,
    pub device_index: u8,
    pub dpi_list: Vec<u16>,
    pub dpi: Option<u16>,
    pub report_rate_ms: Option<u16>,
    pub report_rate_hz: Option<u32>,
    pub report_rate_supported_hz: Vec<u32>,
}

fn open_with_info(path: &str) -> std::io::Result<(HidppTransport, HidrawDevInfo)> {
    let t = HidppTransport::open(path)?;
    let info = hidraw_devinfo(t.fd()).unwrap_or_default();
    Ok((t, info))
}

fn decode_dpi_levels(list_bytes: &[u8]) -> Vec<u16> {
    let mut levels: Vec<u16> = Vec::new();
    let mut i = 0usize;
    while i + 1 < list_bytes.len() {
        if levels.len() >= 2048 {
            break;
        }
        let value = u16::from_be_bytes([list_bytes[i], list_bytes[i + 1]]);
        if value == 0 {
            break;
        }
        if (value >> 13) == 0x07 {
            if i + 3 < list_bytes.len() {
                let step = value & 0x1FFF;
                let last = u16::from_be_bytes([list_bytes[i + 2], list_bytes[i + 3]]);
                if step != 0 {
                    if let Some(&prev) = levels.last() {
                        if last > prev {
                            let mut next = prev as u32 + step as u32;
                            while next <= last as u32 {
                                if levels.len() >= 2048 {
                                    break;
                                }
                                levels.push(next as u16);
                                next += step as u32;
                            }
                            if levels.len() < 2048 && levels.last().copied() != Some(last) {
                                levels.push(last);
                            }
                        }
                    }
                }
                i += 4;
                continue;
            }
            break;
        } else {
            levels.push(value);
        }
        i += 2;
    }
    levels
}

fn read_ext_dpi_levels(
    t: &mut HidppTransport,
    idx: u8,
    fi: u8,
) -> std::io::Result<Vec<u16>> {
    let mut bytes = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut timeouts = 0u32;
    for chunk in 0..=255u8 {
        if Instant::now() >= deadline {
            break;
        }
        match t.request_feature(idx, fi, 0x2, &[0, 0, chunk], ms(700))? {
            Some(p) if p.len() > 3 => {
                timeouts = 0;
                bytes.extend_from_slice(&p[3..]);
                let n = bytes.len();
                if n >= 2 && bytes[n - 1] == 0 && bytes[n - 2] == 0 {
                    break;
                }
            }
            _ => {
                timeouts += 1;
                if timeouts >= 3 {
                    break;
                }
            }
        }
    }
    Ok(decode_dpi_levels(&bytes))
}

fn read_legacy_dpi_levels(
    t: &mut HidppTransport,
    idx: u8,
    fi: u8,
) -> std::io::Result<Vec<u16>> {
    let mut bytes = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut timeouts = 0u32;
    for chunk in 0..=255u8 {
        if Instant::now() >= deadline {
            break;
        }
        match t.request_feature(idx, fi, 0x1, &[0, 0, chunk], ms(700))? {
            Some(p) if p.len() > 1 => {
                timeouts = 0;
                bytes.extend_from_slice(&p[1..]);
                let n = bytes.len();
                if n >= 2 && bytes[n - 1] == 0 && bytes[n - 2] == 0 {
                    break;
                }
            }
            _ => {
                timeouts += 1;
                if timeouts >= 3 {
                    break;
                }
            }
        }
    }
    Ok(decode_dpi_levels(&bytes))
}

fn read_ext_dpi_current(
    t: &mut HidppTransport,
    idx: u8,
    fi: u8,
) -> std::io::Result<Option<u16>> {
    let Some(p) = t.request_feature(idx, fi, 0x5, &[0, 0, 0], ms(450))? else {
        return Ok(None);
    };
    if p.len() < 5 {
        return Ok(None);
    }
    let cur = u16::from_be_bytes([p[1], p[2]]);
    let def = u16::from_be_bytes([p[3], p[4]]);
    let dpi = if cur > 0 { cur } else { def };
    Ok(if dpi > 0 { Some(dpi) } else { None })
}

fn read_legacy_dpi_current(
    t: &mut HidppTransport,
    idx: u8,
    fi: u8,
) -> std::io::Result<Option<u16>> {
    let Some(p) = t.request_feature(idx, fi, 0x2, &[0, 0, 0], ms(450))? else {
        return Ok(None);
    };
    if p.len() < 5 {
        return Ok(None);
    }
    let cur = u16::from_be_bytes([p[1], p[2]]);
    let def = u16::from_be_bytes([p[3], p[4]]);
    let dpi = if cur > 0 { cur } else { def };
    Ok(if dpi > 0 { Some(dpi) } else { None })
}

fn rate_code_to_hz(extended: bool, code: u8) -> Option<u32> {
    if extended {
        const RATES: [u32; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
        RATES.get(code as usize).copied()
    } else {
        const RATES: [u32; 9] = [0, 1000, 500, 333, 250, 200, 166, 142, 125];
        if code == 0 {
            None
        } else {
            RATES.get(code as usize).copied()
        }
    }
}

fn hz_to_rate_code(extended: bool, hz: u32) -> Option<u8> {
    if extended {
        const RATES: [u32; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
        RATES.iter().position(|&r| r == hz).map(|i| i as u8)
    } else {
        const RATES: [u32; 9] = [0, 1000, 500, 333, 250, 200, 166, 142, 125];
        RATES
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, &r)| r == hz)
            .map(|(i, _)| i as u8)
    }
}

fn read_extended_rate_info(
    t: &mut HidppTransport,
    idx: u8,
    fi: u8,
) -> std::io::Result<(Option<u32>, Vec<u32>)> {
    // fn 1: mask of rates supported on the active connection.
    let actual = match t.request_feature(idx, fi, 0x1, &[], ms(450))? {
        Some(p) if p.len() >= 2 => u16::from_be_bytes([p[0], p[1]]),
        _ => return Ok((None, Vec::new())),
    };
    let supported: Vec<u32> = (0..7u8)
        .filter(|&code| (actual & (1u16 << code)) != 0)
        .filter_map(|code| rate_code_to_hz(true, code))
        .collect();
    // fn 0: per-connection capabilities; find which connection (0/1) matches.
    let mut active_conn: Option<u8> = None;
    for ct in 0..=1u8 {
        if let Some(caps) = t.request_feature(idx, fi, 0x0, &[ct], ms(450))? {
            if caps.len() >= 2 && u16::from_be_bytes([caps[0], caps[1]]) == actual {
                active_conn = Some(ct);
                break;
            }
        }
    }
    let Some(ct) = active_conn else {
        return Ok((None, supported));
    };
    // fn 2: current report rate code for that connection.
    if let Some(p) = t.request_feature(idx, fi, 0x2, &[ct], ms(450))? {
        if let Some(&code) = p.first() {
            return Ok((rate_code_to_hz(true, code), supported));
        }
    }
    Ok((None, supported))
}

fn disable_onboard_profiles(t: &mut HidppTransport, idx: u8) -> std::io::Result<()> {
    let Ok(Some(fi)) = t.resolve_feature(idx, HidppFeature::OnboardProfiles, ms(300)) else {
        return Ok(());
    };
    // fn 2 (0x20): read enabled state; 0x01 = an onboard profile is active.
    // Absence of a reply is not proof that it is off (PRO X 2 does not reply
    // to the read), so fall through and send the idempotent disable write.
    let active = match t.request_feature(idx, fi, 0x2, &[], ms(450))? {
        Some(p) if !p.is_empty() => p[0] == 0x01,
        _ => true,
    };
    if active {
        // fn 1 (0x10), param 0x02 = Onboard Mode OFF.
        let _ = t.request_feature(idx, fi, 0x1, &[0x02], ms(700))?;
    }
    Ok(())
}

pub fn query_basic_status(path: &str) -> std::io::Result<HidppDeviceStatus> {
    let (mut t, info) = open_with_info(path)?;
    let mut st = HidppDeviceStatus {
        path: path.to_string(),
        vendor: info.vendor as u16,
        product: info.product as u16,
        ..Default::default()
    };
    let Some(idx) = t.find_active_device(info.product as u16)? else {
        return Ok(st);
    };
    st.device_index = idx;

    if let Some(fi) = t.resolve_feature(idx, HidppFeature::ExtendedAdjustableDpi, ms(450))? {
        st.dpi = read_ext_dpi_current(&mut t, idx, fi)?;
        if st.dpi.is_some() {
            st.dpi_list = read_ext_dpi_levels(&mut t, idx, fi)?;
        }
    }
    if st.dpi.is_none() {
        if let Some(fi) = t.resolve_feature(idx, HidppFeature::AdjustableDpi, ms(450))? {
            st.dpi = read_legacy_dpi_current(&mut t, idx, fi)?;
            if st.dpi.is_some() {
                st.dpi_list = read_legacy_dpi_levels(&mut t, idx, fi)?;
            }
        }
    }

    if let Some(fi) = t.resolve_feature(idx, HidppFeature::ExtendedAdjustableReportRate, ms(450))? {
        let (hz, supported) = read_extended_rate_info(&mut t, idx, fi)?;
        st.report_rate_hz = hz;
        st.report_rate_supported_hz = supported;
    }
    if st.report_rate_hz.is_none() {
        if let Some(fi) = t.resolve_feature(idx, HidppFeature::ReportRate, ms(450))? {
            // fn 0: supported 1..8 ms rates (bit 0 = 1 ms ... bit 7 = 8 ms).
            if let Some(mask_payload) = t.request_feature(idx, fi, 0x0, &[], ms(450))? {
                if let Some(&mask) = mask_payload.first() {
                    st.report_rate_supported_hz = (0..8u8)
                        .filter(|&bit| ((mask >> bit) & 0x01) != 0)
                        .filter_map(|bit| rate_code_to_hz(false, bit + 1))
                        .collect();
                }
            }
            // fn 1: GetReportRate, payload[0] = code (report period in ms).
            if let Some(p) = t.request_feature(idx, fi, 0x1, &[], ms(450))? {
                if let Some(&code) = p.first() {
                    if code > 0 && code <= 8 {
                        st.report_rate_ms = Some(code as u16);
                        st.report_rate_hz = rate_code_to_hz(false, code);
                    }
                }
            }
        }
    }
    Ok(st)
}

pub fn set_dpi(path: &str, dpi: u16) -> std::io::Result<bool> {
    if dpi == 0 {
        return Ok(false);
    }
    let (mut t, info) = open_with_info(path)?;
    let Some(idx) = t.find_active_device(info.product as u16)? else {
        return Ok(false);
    };
    disable_onboard_profiles(&mut t, idx)?;

    if let Some(fi) = t.resolve_feature(idx, HidppFeature::ExtendedAdjustableDpi, ms(450))? {
        let levels = read_ext_dpi_levels(&mut t, idx, fi)?;
        // Only accept values the device advertises (matches Solaar / C++ port).
        if !levels.is_empty() && !levels.contains(&dpi) {
            return Ok(false);
        }
        // PRO X 2 advertises LOD support and rejects SetDpiParameters with
        // lod=0 (INVALID_ARGUMENT).  Preserve the current LOD, clamped to the
        // valid 1..3 range, and only send 0 when the sensor does not support
        // LOD at all — same rule as the C++ reference.
        let mut lod_param = 0u8;
        if let Some(caps) = t.request_feature(idx, fi, 0x1, &[0, 0, 0], ms(450))? {
            if caps.len() >= 3 && (caps[2] & 0x02) != 0 {
                let current_lod = t
                    .request_feature(idx, fi, 0x5, &[0, 0, 0], ms(450))?
                    .and_then(|p| if p.len() >= 10 { Some(p[9]) } else { None })
                    .unwrap_or(1);
                lod_param = current_lod.clamp(1, 3);
            }
        }
        let params = [
            0u8,
            (dpi >> 8) as u8,
            (dpi & 0xFF) as u8,
            (dpi >> 8) as u8,
            (dpi & 0xFF) as u8,
            lod_param,
        ];
        let ok = t.request_feature(idx, fi, 0x6, &params, ms(700))?.is_some();
        return Ok(ok);
    }
    if let Some(fi) = t.resolve_feature(idx, HidppFeature::AdjustableDpi, ms(450))? {
        let levels = read_legacy_dpi_levels(&mut t, idx, fi)?;
        if !levels.is_empty() && !levels.contains(&dpi) {
            return Ok(false);
        }
        let params = [0u8, (dpi >> 8) as u8, (dpi & 0xFF) as u8];
        let ok = t.request_feature(idx, fi, 0x3, &params, ms(700))?.is_some();
        return Ok(ok);
    }
    Ok(false)
}

fn set_report_rate_hz_path(path: &str, hz: u32) -> std::io::Result<bool> {
    let (mut t, info) = open_with_info(path)?;
    let Some(idx) = t.find_active_device(info.product as u16)? else {
        return Ok(false);
    };
    disable_onboard_profiles(&mut t, idx)?;

    // Extended Adjustable Report Rate (0x8061) first: supports 125..8000 Hz.
    if let Some(fi) =
        t.resolve_feature(idx, HidppFeature::ExtendedAdjustableReportRate, ms(450))?
    {
        if let Some(code) = hz_to_rate_code(true, hz) {
            if let Some(supported) = t.request_feature(idx, fi, 0x1, &[], ms(450))? {
                if supported.len() >= 2 {
                    let mask = u16::from_be_bytes([supported[0], supported[1]]);
                    if (mask & (1u16 << code)) != 0 {
                        let params = [code, 0, 0];
                        if t.request_feature(idx, fi, 0x3, &params, ms(700))?.is_some() {
                            return Ok(true);
                        }
                    }
                }
            }
        }
    }

    // Legacy Report Rate (0x8060): code = report period in ms (1..8).
    if let Some(fi) = t.resolve_feature(idx, HidppFeature::ReportRate, ms(450))? {
        if let Some(code) = hz_to_rate_code(false, hz) {
            if let Some(supported) = t.request_feature(idx, fi, 0x0, &[], ms(450))? {
                if let Some(&mask) = supported.first() {
                    if ((mask >> (code - 1)) & 0x01) != 0 {
                        let params = [code, 0, 0];
                        if t.request_feature(idx, fi, 0x2, &params, ms(700))?.is_some() {
                            return Ok(true);
                        }
                    }
                }
            }
        }
    }
    Ok(false)
}

pub fn set_report_rate_hz_any(path: &str, hz: u32) -> std::io::Result<bool> {
    if matches!(set_report_rate_hz_path(path, hz), Ok(true)) {
        return Ok(true);
    }
    for p in alternate_logitech_paths(path) {
        if matches!(set_report_rate_hz_path(&p, hz), Ok(true)) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn set_report_rate_ms(path: &str, ms_target: u8) -> std::io::Result<bool> {
    if !(1..=8).contains(&ms_target) {
        return Ok(false);
    }
    let Some(hz) = rate_code_to_hz(false, ms_target) else {
        return Ok(false);
    };
    set_report_rate_hz_path(path, hz)
}

fn alternate_logitech_paths(first: &str) -> Vec<String> {
    scan_logitech_hidraw()
        .into_iter()
        .map(|(p, _)| p)
        .filter(|p| p != first)
        .collect()
}

/// Like `set_dpi`, but if the selected hidraw node cannot reach the mouse
/// (e.g. a receiver shell interface that rejects HID++ with EPIPE), try the
/// other Logitech hidraw nodes exposed by the daemon.
pub fn set_dpi_any(path: &str, dpi: u16) -> std::io::Result<bool> {
    if matches!(set_dpi(path, dpi), Ok(true)) {
        return Ok(true);
    }
    for p in alternate_logitech_paths(path) {
        if matches!(set_dpi(&p, dpi), Ok(true)) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn set_report_rate_ms_any(path: &str, ms_target: u8) -> std::io::Result<bool> {
    if matches!(set_report_rate_ms(path, ms_target), Ok(true)) {
        return Ok(true);
    }
    for p in alternate_logitech_paths(path) {
        if matches!(set_report_rate_ms(&p, ms_target), Ok(true)) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn query_battery_any(path: &str) -> std::io::Result<Option<(u8, u8)>> {
    if let Ok(Some(v)) = query_battery(path) {
        return Ok(Some(v));
    }
    for p in alternate_logitech_paths(path) {
        if let Ok(Some(v)) = query_battery(&p) {
            return Ok(Some(v));
        }
    }
    Ok(None)
}

pub fn query_battery(path: &str) -> std::io::Result<Option<(u8, u8)>> {
    let (mut t, info) = open_with_info(path)?;
    let Some(idx) = t.find_active_device(info.product as u16)? else {
        return Ok(None);
    };

    if let Some(fi) = t.resolve_feature(idx, HidppFeature::UnifiedBattery, ms(450))? {
        // Unified Battery getStatus is function 0x10 -> normalized nibble 1.
        if let Some(p) = t.request_feature(idx, fi, 0x1, &[], ms(500))? {
            if p.len() >= 3 {
                let (discharge, coarse, status) = (p[0], p[1], p[2]);
                let mut level = if discharge <= 100 && discharge != 0 {
                    discharge
                } else {
                    match coarse {
                        8 => 90,
                        4 => 50,
                        2 => 20,
                        1 => 5,
                        _ => 255,
                    }
                };
                if discharge == 0 && coarse == 0 && status == 0xFF {
                    level = 255;
                }
                return Ok(Some((level, status)));
            }
        }
    }
    // Centurion battery (0x0104) used by PRO X 2 LIGHTSPEED, etc.
    if let Some(fi) = t.resolve_feature(idx, HidppFeature::CenturionBatterySoc, ms(450))? {
        if let Some(p) = t.request_feature(idx, fi, 0x0, &[], ms(500))? {
            if p.len() >= 3 {
                let level = if p[0] <= 100 { p[0] } else { 255 };
                return Ok(Some((level, p[2])));
            }
        }
    }
    if let Some(fi) = t.resolve_feature(idx, HidppFeature::BatteryStatus, ms(450))? {
        if let Some(p) = t.request_feature(idx, fi, 0x0, &[], ms(500))? {
            if p.len() >= 3 {
                let level = if p[0] == 0 || p[0] > 100 { 255 } else { p[0] };
                return Ok(Some((level, p[2])));
            }
        }
    }
    Ok(None)
}
