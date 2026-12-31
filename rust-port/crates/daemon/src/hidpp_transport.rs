#![allow(dead_code)]
use rawaccel_core::logitech::{
    logitech_receiver_max_paired_devices, parse_feature_metadata, parse_firmware_record,
    parse_receiver_pairing, HidppFeature, HidppFeatureMetadata, HidppFirmwareRecord,
    HidppLiftOffDistance, HidppPairingSlot,
};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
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

/// Global per-hidraw-path lock registry. Holding the guard for the lifetime
/// of a `HidppTransport` serializes open + request/response exchanges on the
/// same `/dev/hidrawN` node across all IPC client threads.
fn lock_for_path(path: &str) -> std::sync::MutexGuard<'static, ()> {
    use std::sync::{Mutex, OnceLock};
    static LOCKS: OnceLock<Mutex<HashMap<String, &'static Mutex<()>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mutex: &'static Mutex<()> = {
        let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(path.to_string())
            .or_insert_with(|| Box::leak(Box::new(Mutex::new(()))))
    };
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct HidppTransport {
    file: File,
    path: String,
    next_sw_id: u8,
    feature_cache: HashMap<(u8, u16), u8>,
    metadata_cache: HashMap<u8, Vec<HidppFeatureMetadata>>,
    _path_lock: std::sync::MutexGuard<'static, ()>,
}

/// Only real `/dev/hidrawN` character devices are accepted.  This prevents a
/// privileged caller (IPC runs in the root daemon) from redirecting HID++
/// writes to an arbitrary path such as `/tmp/victim`, `/dev/sda`, or a symlink.
fn validate_hidraw_path(path: &Path) -> std::io::Result<()> {
    let invalid = |msg: &str| std::io::Error::new(std::io::ErrorKind::InvalidInput, msg);
    if path.parent() != Some(Path::new("/dev")) {
        return Err(invalid("hidraw path must be /dev/hidrawN"));
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("hidraw path must be /dev/hidrawN"))?;
    let Some(num) = name.strip_prefix("hidraw") else {
        return Err(invalid("hidraw path must be /dev/hidrawN"));
    };
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("hidraw path must be /dev/hidrawN"));
    }
    Ok(())
}

/// HID++ 2.0 error reply layout:
/// `[report, device, 0xFF, failed_feature_index, function<<4|sw, error]`.
/// The software id lives in byte 4 (byte 3 is the feature index), so checking
/// byte 3 & 0x0F mismatched errors for most feature indices.
fn is_feature_error(
    buf: &[u8],
    device_index: u8,
    feature_index: u8,
    function: u8,
    sw: u8,
) -> bool {
    buf.len() >= 6
        && buf[1] == device_index
        && buf[2] == 0xFF
        && buf[3] == feature_index
        && buf[4] == ((function << 4) | (sw & 0x0F))
}

impl HidppTransport {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref();
        validate_hidraw_path(path)?;
        let path_str = path.to_string_lossy().to_string();
        let path_lock = lock_for_path(&path_str);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        if !file.metadata()?.file_type().is_char_device() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "hidraw path is not a character device",
            ));
        }
        let info = hidraw_devinfo(file.as_raw_fd()).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "HIDIOCGRAWINFO failed; not a usable hidraw endpoint",
            )
        })?;
        if (info.vendor as u16) != 0x046d {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "hidraw device is not a Logitech (046d) HID++ endpoint",
            ));
        }
        Ok(Self {
            file,
            path: path_str,
            next_sw_id: 1,
            feature_cache: HashMap::new(),
            metadata_cache: HashMap::new(),
            _path_lock: path_lock,
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Write one complete HID++ report. A hidraw write is a single message, so
    /// retry only on EINTR and treat a short write as a hard error rather than
    /// silently splitting the report.
    pub fn write_report(&mut self, report: &[u8]) -> std::io::Result<usize> {
        loop {
            match self.file.write(report) {
                Ok(n) if n == report.len() => return Ok(n),
                Ok(n) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        format!(
                            "short hidpp write: wrote {n} of {} bytes",
                            report.len()
                        ),
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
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
            Ok(n) if n == req.len() => {}
            Ok(n) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    format!("short hidpp write: wrote {n} of {} bytes", req.len()),
                ));
            }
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
            // HID++ 2.0 error frame: byte 2 = 0xFF, byte 3 repeats the
            // failed feature index, byte 4 repeats (function << 4 | sw id)
            // and byte 5 is the error code.  HID++ 1.0 0x8F frames belong to
            // register reads and are ignored here.
            if buf[2] == 0xFF {
                if is_feature_error(&buf[..n], device_index, feature_index, function, sw) {
                    return Ok(None);
                }
                continue;
            }
            if buf[2] == 0x8F {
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

    /// HID++ 1.0 register read (0x81RR / long receiver info 0x83B5).
    pub fn read_register_at(
        &mut self,
        target: u8,
        register_id: u16,
        params: &[u8],
        timeout: Duration,
    ) -> std::io::Result<Option<Vec<u8>>> {
        if register_id > 0x02FF || params.len() > 3 {
            return Ok(None);
        }
        let request_id = 0x8100u16 | register_id;
        let mut req = [0u8; 7];
        req[0] = REPORT_ID_SHORT;
        req[1] = target;
        req[2] = (request_id >> 8) as u8;
        req[3] = (request_id & 0xFF) as u8;
        for (i, b) in params.iter().enumerate() {
            req[4 + i] = *b;
        }
        match self.write_report(&req) {
            Ok(n) if n == req.len() => {}
            Ok(n) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    format!("short hidpp write: wrote {n} of {} bytes", req.len()),
                ));
            }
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
            if n != 7 && n != 20 {
                continue;
            }
            if buf[0] != REPORT_ID_SHORT && buf[0] != REPORT_ID_LONG {
                continue;
            }
            // HID++ 1.0 error replies mirror the failed request's sub-id and
            // register address: [report, target, 0x8F, 0x81, RR, error].
            // Only treat an error as fatal when it answers this request;
            // unrelated HID++ 2.0 errors on the shared hidraw are noise.
            if buf[2] == 0x8F {
                if buf[1] == target && buf[3] == req[2] && buf[4] == req[3] {
                    return Ok(None);
                }
                continue;
            }
            if buf[2] == 0xFF {
                continue;
            }
            if buf[1] != target || buf[2] != req[2] || buf[3] != req[3] {
                continue;
            }
            if (request_id & 0x00FF) == 0x00B5 && !params.is_empty() {
                if n < 5 || buf[4] != params[0] {
                    continue;
                }
            }
            return Ok(Some(buf[4..n].to_vec()));
        }
    }

    /// Enumerate HID++ 2.0 features through FEATURE_SET, caching both the
    /// metadata list and the feature index map.  Bound: 2 s / 256 entries /
    /// 3 consecutive timeouts, matching the C++ reference.
    pub fn get_feature_metadata(
        &mut self,
        target: u8,
    ) -> std::io::Result<Vec<HidppFeatureMetadata>> {
        if let Some(cached) = self.metadata_cache.get(&target) {
            return Ok(cached.clone());
        }
        let mut features = Vec::new();
        let root = self.request_feature(target, 0x00, 0x00, &[0x00, 0x01, 0x00], ms(900))?;
        let Some(root) = root else {
            return Ok(features);
        };
        let Some(&fs_idx) = root.first() else {
            return Ok(features);
        };
        if fs_idx == 0 {
            return Ok(features);
        }
        self.feature_cache.insert((target, FEATURE_SET_ID), fs_idx);
        let Some(count_rsp) = self.request_feature(target, fs_idx, 0x00, &[0, 0, 0], ms(900))? else {
            return Ok(features);
        };
        let Some(&raw_count) = count_rsp.first() else {
            return Ok(features);
        };
        let count = ((raw_count as usize) + 1).min(256);
        features.push(HidppFeatureMetadata {
            feature_id: 0x0000,
            index: 0,
            flags: 0,
            version: 0,
        });
        features.push(HidppFeatureMetadata {
            feature_id: FEATURE_SET_ID,
            index: fs_idx,
            flags: 0,
            version: 0,
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut consecutive_timeouts = 0u32;
        for i in 1..count {
            if Instant::now() >= deadline {
                break;
            }
            if i as u8 == fs_idx {
                continue;
            }
            let rsp = self.request_feature(target, fs_idx, 0x01, &[i as u8], ms(900))?;
            let meta = rsp.and_then(|p| parse_feature_metadata(i as u8, &p));
            match meta {
                Some(m) => {
                    consecutive_timeouts = 0;
                    self.feature_cache.insert((target, m.feature_id), m.index);
                    features.push(m);
                }
                None => {
                    consecutive_timeouts += 1;
                    if consecutive_timeouts >= 3 {
                        break;
                    }
                }
            }
        }
        self.metadata_cache.insert(target, features.clone());
        Ok(features)
    }

    fn feature_index_from_metadata(&mut self, target: u8, feature_id: u16) -> std::io::Result<Option<u8>> {
        if let Some(&idx) = self.feature_cache.get(&(target, feature_id)) {
            return Ok(Some(idx));
        }
        let features = self.get_feature_metadata(target)?;
        if let Some(m) = features.iter().find(|m| m.feature_id == feature_id) {
            self.feature_cache.insert((target, m.feature_id), m.index);
            return Ok(Some(m.index));
        }
        Ok(None)
    }

    /// Read DEVICE_NAME / DEVICE_FRIENDLY_NAME / DEVICE_FW_VERSION and
    /// DEVICE_UNIT_ID metadata.  Mirrors the C++ `get_device_info()`.
    pub fn get_device_info(
        &mut self,
        target: u8,
    ) -> std::io::Result<Option<HidppDeviceInfo>> {
        let features = self.get_feature_metadata(target)?;
        let has = |fid: u16| features.iter().any(|f| f.feature_id == fid);
        if !has(0x0003) && !has(0x0005) {
            return Ok(None);
        }
        let mut info = HidppDeviceInfo {
            protocol_version: 2,
            target,
            ..Default::default()
        };

        if has(0x0005) {
            if let Some(fi) = self.feature_index_from_metadata(target, 0x0005)? {
                if let Some(len_rsp) = self.request_feature(target, fi, 0x00, &[], ms(500))? {
                    if let Some(&raw_len) = len_rsp.first() {
                        let length = (raw_len as usize).min(255);
                        let mut name = String::new();
                        let mut offset = 0usize;
                        while offset < length {
                            let chunk = self.request_feature(
                                target,
                                fi,
                                0x01,
                                &[offset as u8],
                                ms(500),
                            )?;
                            let Some(chunk) = chunk else { break };
                            let want = (length - offset).min(16).min(chunk.len());
                            if want == 0 {
                                break;
                            }
                            name.push_str(&String::from_utf8_lossy(&chunk[..want]));
                            offset += want.max(1);
                            if chunk.len() < 16 {
                                // Some devices return the whole tail in one
                                // reply; stop rather than spinning on the
                                // same short chunk.
                                if offset >= length {
                                    break;
                                }
                            }
                        }
                        info.name = name;
                    }
                }
                if let Some(kind) = self.request_feature(target, fi, 0x02, &[], ms(500))? {
                    if let Some(&k) = kind.first() {
                        info.device_kind = k;
                    }
                }
            }
        }

        if has(0x0007) {
            if let Some(fi) = self.feature_index_from_metadata(target, 0x0007)? {
                if let Some(len_rsp) = self.request_feature(target, fi, 0x00, &[], ms(500))? {
                    if let Some(&raw_len) = len_rsp.first() {
                        let length = (raw_len as usize).min(255);
                        let mut name = Vec::with_capacity(length);
                        let mut offset = 0usize;
                        while offset < length {
                            let chunk = self.request_feature(
                                target,
                                fi,
                                0x01,
                                &[offset as u8],
                                ms(500),
                            )?;
                            let Some(chunk) = chunk else { break };
                            if chunk.len() < 2 {
                                break;
                            }
                            let want = (length - offset).min(16).min(chunk.len() - 1);
                            name.extend_from_slice(&chunk[1..1 + want]);
                            offset += want;
                        }
                        if name.len() == length {
                            info.friendly_name =
                                String::from_utf8_lossy(&name).into_owned();
                        }
                    }
                }
            }
        }

        let mut header_record_count: u8 = 0;
        if has(0x0003) {
            if let Some(fi) = self.feature_index_from_metadata(target, 0x0003)? {
                if let Some(count) = self.request_feature(target, fi, 0x00, &[], ms(700))? {
                    if let Some(&n) = count.first() {
                        header_record_count = n.min(8);
                    }
                    if count.len() >= 13 {
                        info.unit_id = hex_upper(&count[1..5]);
                        info.transport_flags = count[6];
                        info.model_id = hex_upper(&count[7..13]);
                        let mut off = 0usize;
                        let mut take_id = |bit: u8| -> String {
                            if (info.transport_flags & bit) == 0
                                || off + 2 > info.model_id.len()
                            {
                                return String::new();
                            }
                            let id = info.model_id[off..off + 2].to_string();
                            off += 2;
                            id
                        };
                        info.bluetooth_id = take_id(0x01);
                        info.bluetooth_le_id = take_id(0x02);
                        info.wireless_pid = take_id(0x04);
                        info.usb_id = take_id(0x08);
                        if info.serial.is_empty() {
                            info.serial = info.unit_id.clone();
                        }
                    }
                    let mut timeouts = 0u32;
                    for index in 0..header_record_count {
                        let reply =
                            self.request_feature(target, fi, 0x01, &[index], ms(700))?;
                        let Some(record) = reply else {
                            timeouts += 1;
                            if timeouts >= 3 {
                                break;
                            }
                            continue;
                        };
                        timeouts = 0;
                        if let Some(rec) = parse_firmware_record(&record) {
                            if info.firmware_name.is_empty()
                                && (rec.level == 0 || rec.level == 1)
                            {
                                info.firmware_name = rec.name.clone();
                                info.firmware_major = rec.major;
                                info.firmware_minor = rec.minor;
                                info.firmware_build = rec.build;
                                info.firmware_version =
                                    ((rec.major as u32) << 24)
                                        | ((rec.minor as u32) << 16)
                                        | (rec.build as u32);
                            }
                            info.firmware_records.push(rec);
                        }
                    }
                }
            }
        }

        if has(0x0004) {
            if let Some(fi) = self.feature_index_from_metadata(target, 0x0004)? {
                if let Some(unit) = self.request_feature(target, fi, 0x00, &[], ms(500))? {
                    if unit.len() >= 4 {
                        info.unit_id = hex_upper(&unit[..4]);
                    }
                }
            }
        }
        if info.serial.is_empty() {
            info.serial = info.unit_id.clone();
        }
        Ok(Some(info))
    }

    /// Extended / legacy DPI info, including capability-gated lift-off distance.
    pub fn get_dpi_info(
        &mut self,
        target: u8,
        include_dpi_levels: bool,
    ) -> std::io::Result<Option<HidppDpiInfo>> {
        if let Some(fi) = self.feature_index_from_metadata(target, 0x2202)? {
            if let Some(caps) = self.request_feature(target, fi, 0x01, &[0, 0, 0], ms(700))? {
                if caps.len() >= 3 {
                    let mut info = HidppDpiInfo {
                        extended: true,
                        supports_y: (caps[2] & 0x01) != 0,
                        supports_lift_off_distance: (caps[2] & 0x02) != 0,
                        ..Default::default()
                    };
                    let mut query_ok = false;
                    if let Some(cur) = self.request_feature(target, fi, 0x05, &[0, 0, 0], ms(700))? {
                        if cur.len() >= 5 {
                            query_ok = true;
                            let cur_x = u16::from_be_bytes([cur[1], cur[2]]);
                            let def_x = u16::from_be_bytes([cur[3], cur[4]]);
                            info.dpi_default = def_x;
                            info.dpi_current = if cur_x != 0 { cur_x } else { def_x };
                            if info.supports_y && cur.len() >= 9 {
                                let cur_y = u16::from_be_bytes([cur[5], cur[6]]);
                                let def_y = u16::from_be_bytes([cur[7], cur[8]]);
                                info.dpi_current_y = if cur_y != 0 { cur_y } else { def_y };
                            }
                            if info.supports_lift_off_distance && cur.len() >= 10 {
                                info.lift_off_distance = cur[9];
                            }
                        }
                    }
                    if query_ok {
                        if include_dpi_levels {
                            info.dpi_levels = read_ext_dpi_levels(self, target, fi)?;
                            if let (Some(&min), Some(&max)) =
                                (info.dpi_levels.first(), info.dpi_levels.last())
                            {
                                info.dpi_min = min;
                                info.dpi_max = max;
                            }
                        }
                        return Ok(Some(info));
                    }
                }
            }
        }
        if let Some(fi) = self.feature_index_from_metadata(target, 0x2201)? {
            if let Some(cur) = self.request_feature(target, fi, 0x02, &[0, 0, 0], ms(700))? {
                if cur.len() >= 5 {
                    let mut info = HidppDpiInfo::default();
                    let cur_dpi = u16::from_be_bytes([cur[1], cur[2]]);
                    info.dpi_default = u16::from_be_bytes([cur[3], cur[4]]);
                    info.dpi_current = if cur_dpi != 0 { cur_dpi } else { info.dpi_default };
                    if include_dpi_levels {
                        info.dpi_levels = read_legacy_dpi_levels(self, target, fi)?;
                        if let (Some(&min), Some(&max)) =
                            (info.dpi_levels.first(), info.dpi_levels.last())
                        {
                            info.dpi_min = min;
                            info.dpi_max = max;
                        }
                    }
                    return Ok(Some(info));
                }
            }
        }
        Ok(None)
    }

    pub fn get_lift_off_distance(
        &mut self,
        target: u8,
    ) -> std::io::Result<Option<HidppLiftOffDistance>> {
        let Some(info) = self.get_dpi_info(target, false)? else {
            return Ok(None);
        };
        if !info.supports_lift_off_distance {
            return Ok(None);
        }
        Ok(HidppLiftOffDistance::from_code(info.lift_off_distance))
    }

    pub fn set_lift_off_distance(
        &mut self,
        distance: HidppLiftOffDistance,
        target: u8,
    ) -> std::io::Result<bool> {
        let Some(info) = self.get_dpi_info(target, false)? else {
            return Ok(false);
        };
        if !info.extended || !info.supports_lift_off_distance {
            return Ok(false);
        }
        let Some(fi) = self.feature_index_from_metadata(target, 0x2202)? else {
            return Ok(false);
        };
        let x = info.dpi_current;
        let y = if info.supports_y && info.dpi_current_y != 0 {
            info.dpi_current_y
        } else {
            x
        };
        let params = [
            0u8,
            (x >> 8) as u8,
            (x & 0xFF) as u8,
            (y >> 8) as u8,
            (y & 0xFF) as u8,
            distance as u8,
        ];
        let onboard = disable_onboard_profiles(self, target)?;
        let res = self.request_feature(target, fi, 0x06, &params, ms(700));
        restore_onboard_profiles(self, target, onboard);
        Ok(res?.is_some())
    }

    /// Read receiver pairing slots (HID++ 1.0 register 0x02B5), read-only.
    pub fn get_pairing_info(&mut self) -> std::io::Result<Vec<HidppPairingSlot>> {
        let mut slots = Vec::new();
        let Some(info) = hidraw_devinfo(self.fd()) else {
            return Ok(slots);
        };
        let product = info.product as u16;
        let bolt = product == 0xc548;
        let mut count: u8 = match product {
            0xc517 => 4,
            0xc52b | 0xc532 | 0xc548 => 6,
            0xc534 | 0xc537 => 2,
            0xc518 | 0xc51a | 0xc51b | 0xc521 | 0xc525 | 0xc526 | 0xc52e
            | 0xc52f | 0xc531 | 0xc535 | 0xc539 | 0xc53a | 0xc53d | 0xc53f
            | 0xc541 | 0xc545 | 0xc547 | 0xc54d => 1,
            _ => 0,
        };
        if count == 0 {
            return Ok(slots);
        }
        if !bolt {
            if let Some(info) = self.read_register_at(0xFF, 0x02B5, &[0x03], ms(900))? {
                if info.len() >= 7 && (1..=6).contains(&info[6]) {
                    count = info[6];
                }
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut timeouts = 0u32;
        for slot in 1..=count {
            if Instant::now() >= deadline {
                break;
            }
            let subreg = if bolt { 0x50 + slot } else { 0x20 + slot - 1 };
            let payload = self.read_register_at(0xFF, 0x02B5, &[subreg], ms(900))?;
            let Some(payload) = payload else {
                timeouts += 1;
                if timeouts >= 3 {
                    break;
                }
                continue;
            };
            timeouts = 0;
            let Some(mut parsed) = parse_receiver_pairing(&payload, slot, bolt) else {
                continue;
            };
            if !bolt && parsed.occupied {
                let name_sub = 0x40 + slot - 1;
                if let Some(np) = self.read_register_at(0xFF, 0x02B5, &[name_sub], ms(900))? {
                    if np.len() >= 2 {
                        let len = (np[1] as usize).min(np.len() - 2);
                        let raw = &np[2..2 + len];
                        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                        parsed.name = String::from_utf8_lossy(&raw[..end]).trim().to_string();
                    }
                }
                let serial_sub = 0x30 + slot - 1;
                if let Some(sp) = self.read_register_at(0xFF, 0x02B5, &[serial_sub], ms(900))? {
                    if sp.len() >= 5 {
                        parsed.serial = hex_upper(&sp[1..5]);
                    }
                }
            }
            slots.push(parsed);
        }
        Ok(slots)
    }

    /// True when this hidraw node is a receiver product with slot registers.
    pub fn is_receiver_node(&self) -> bool {
        hidraw_devinfo(self.fd())
            .map(|i| logitech_receiver_max_paired_devices(i.product as u16) > 0)
            .unwrap_or(false)
    }
}

fn hex_upper(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02X}");
    }
    s
}

#[derive(Debug, Clone, Default)]
pub struct HidppDeviceInfo {
    pub protocol_version: u8,
    pub target: u8,
    pub pid: u16,
    pub name: String,
    pub friendly_name: String,
    pub serial: String,
    pub firmware_version: u32,
    pub firmware_name: String,
    pub unit_id: String,
    pub model_id: String,
    pub firmware_major: u8,
    pub firmware_minor: u8,
    pub firmware_build: u16,
    pub transport_flags: u8,
    pub device_kind: u8,
    pub bluetooth_id: String,
    pub bluetooth_le_id: String,
    pub wireless_pid: String,
    pub usb_id: String,
    pub firmware_records: Vec<HidppFirmwareRecord>,
}

#[derive(Debug, Clone, Default)]
pub struct HidppDpiInfo {
    pub dpi_min: u16,
    pub dpi_max: u16,
    pub dpi_default: u16,
    pub dpi_current: u16,
    pub dpi_current_y: u16,
    pub dpi_levels: Vec<u16>,
    pub extended: bool,
    pub supports_y: bool,
    pub supports_lift_off_distance: bool,
    pub lift_off_distance: u8,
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
    pub connected: bool,
    pub protocol_version: u8,
    pub name: String,
    pub friendly_name: String,
    pub serial: String,
    pub unit_id: String,
    pub model_id: String,
    pub firmware_version: u32,
    pub firmware_name: String,
    pub firmware_major: u8,
    pub firmware_minor: u8,
    pub firmware_build: u16,
    pub transport_flags: u8,
    pub device_kind: u8,
    pub firmware_records: Vec<HidppFirmwareRecord>,
    pub features: Vec<HidppFeatureMetadata>,
    pub dpi_list: Vec<u16>,
    pub dpi: Option<u16>,
    pub dpi_min: u16,
    pub dpi_max: u16,
    pub supports_lift_off_distance: bool,
    pub lift_off_distance: Option<u8>,
    pub report_rate_ms: Option<u16>,
    pub report_rate_hz: Option<u32>,
    pub report_rate_supported_hz: Vec<u32>,
    pub pairing_slots: Vec<HidppPairingSlot>,
}

fn open_with_info(path: &str) -> std::io::Result<(HidppTransport, HidrawDevInfo)> {
    let t = HidppTransport::open(path)?;
    let info = hidraw_devinfo(t.fd()).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "HIDIOCGRAWINFO failed; not a usable hidraw endpoint",
        )
    })?;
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

/// Tracks a temporary onboard-mode disable so every write path can restore
/// the user's original mode, including when the host write itself fails.
struct OnboardGuardState {
    feature_index: Option<u8>,
    restore: bool,
    prior_known: bool,
}

fn disable_onboard_profiles(
    t: &mut HidppTransport,
    idx: u8,
) -> std::io::Result<OnboardGuardState> {
    let Ok(Some(fi)) = t.resolve_feature(idx, HidppFeature::OnboardProfiles, ms(300)) else {
        return Ok(OnboardGuardState {
            feature_index: None,
            restore: false,
            prior_known: true,
        });
    };
    // fn 2 (0x20): read enabled state; 0x01 = an onboard profile is active.
    // Absence of a reply is not proof that it is off (PRO X 2 does not reply
    // to the read), so fall through and send the idempotent disable write.
    let (active, prior_known) = match t.request_feature(idx, fi, 0x2, &[], ms(450))? {
        Some(p) if !p.is_empty() => (p[0] == 0x01, true),
        _ => (true, false),
    };
    if !active {
        return Ok(OnboardGuardState {
            feature_index: Some(fi),
            restore: false,
            prior_known,
        });
    }
    // fn 1 (0x10), param 0x02 = Onboard Mode OFF.
    let disabled = match t.request_feature(idx, fi, 0x1, &[0x02], ms(700)) {
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(e) => return Err(e),
    };
    Ok(OnboardGuardState {
        feature_index: Some(fi),
        restore: disabled,
        prior_known,
    })
}

fn restore_onboard_profiles(t: &mut HidppTransport, idx: u8, state: OnboardGuardState) {
    if !state.restore {
        return;
    }
    let Some(fi) = state.feature_index else {
        return;
    };
    // fn 1 (0x10), param 0x01 = Onboard Mode ON (the device's normal mode).
    match t.request_feature(idx, fi, 0x1, &[0x01], ms(500)) {
        Ok(Some(_)) => {
            if state.prior_known {
                eprintln!(
                    "[rawaccel] HID++ device index {idx}: onboard profile mode restored (ON) after host write"
                );
            } else {
                eprintln!(
                    "[rawaccel] HID++ device index {idx}: onboard state was unreadable; restored ON after host write"
                );
            }
        }
        Ok(None) => eprintln!(
            "[rawaccel] WARN: HID++ device index {idx}: failed to restore onboard profile mode after host write"
        ),
        Err(e) => eprintln!(
            "[rawaccel] WARN: HID++ device index {idx}: failed to restore onboard profile mode: {e}"
        ),
    }
}

/// Read receiver pairing slots for a receiver hidraw node.  Returns an empty
/// list for non-receiver nodes.
pub fn query_receiver_slots(path: &str) -> std::io::Result<Vec<HidppPairingSlot>> {
    let mut t = HidppTransport::open(path)?;
    if !t.is_receiver_node() {
        return Ok(Vec::new());
    }
    t.get_pairing_info()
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
    st.connected = true;
    st.protocol_version = 2;

    if let Ok(features) = t.get_feature_metadata(idx) {
        st.features = features;
    }
    if let Ok(Some(di)) = t.get_device_info(idx) {
        st.name = di.name;
        st.friendly_name = di.friendly_name;
        st.serial = di.serial;
        st.unit_id = di.unit_id;
        st.model_id = di.model_id;
        st.firmware_version = di.firmware_version;
        st.firmware_name = di.firmware_name;
        st.firmware_major = di.firmware_major;
        st.firmware_minor = di.firmware_minor;
        st.firmware_build = di.firmware_build;
        st.transport_flags = di.transport_flags;
        st.device_kind = di.device_kind;
        st.firmware_records = di.firmware_records;
    }
    if let Ok(Some(dpi)) = t.get_dpi_info(idx, true) {
        st.dpi = if dpi.dpi_current > 0 { Some(dpi.dpi_current) } else { None };
        st.dpi_list = dpi.dpi_levels;
        st.dpi_min = dpi.dpi_min;
        st.dpi_max = dpi.dpi_max;
        st.supports_lift_off_distance = dpi.supports_lift_off_distance;
        if dpi.supports_lift_off_distance && (1..=3).contains(&dpi.lift_off_distance) {
            st.lift_off_distance = Some(dpi.lift_off_distance);
        }
    }
    if t.is_receiver_node() {
        if let Ok(slots) = t.get_pairing_info() {
            st.pairing_slots = slots;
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
    set_dpi_at(path, dpi, None)
}

pub fn set_dpi_at(path: &str, dpi: u16, target: Option<u8>) -> std::io::Result<bool> {
    if dpi == 0 {
        return Ok(false);
    }
    let (mut t, info) = open_with_info(path)?;
    let idx = match target {
        Some(i) => i,
        None => match t.find_active_device(info.product as u16)? {
            Some(i) => i,
            None => return Ok(false),
        },
    };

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
        let onboard = disable_onboard_profiles(&mut t, idx)?;
        let res = t.request_feature(idx, fi, 0x6, &params, ms(700));
        restore_onboard_profiles(&mut t, idx, onboard);
        return Ok(res?.is_some());
    }
    if let Some(fi) = t.resolve_feature(idx, HidppFeature::AdjustableDpi, ms(450))? {
        let levels = read_legacy_dpi_levels(&mut t, idx, fi)?;
        if !levels.is_empty() && !levels.contains(&dpi) {
            return Ok(false);
        }
        let params = [0u8, (dpi >> 8) as u8, (dpi & 0xFF) as u8];
        let onboard = disable_onboard_profiles(&mut t, idx)?;
        let res = t.request_feature(idx, fi, 0x3, &params, ms(700));
        restore_onboard_profiles(&mut t, idx, onboard);
        return Ok(res?.is_some());
    }
    Ok(false)
}

fn set_report_rate_hz_path(path: &str, hz: u32, target: Option<u8>) -> std::io::Result<bool> {
    let (mut t, info) = open_with_info(path)?;
    let idx = match target {
        Some(i) => i,
        None => match t.find_active_device(info.product as u16)? {
            Some(i) => i,
            None => return Ok(false),
        },
    };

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
                        let onboard = disable_onboard_profiles(&mut t, idx)?;
                        let res = t.request_feature(idx, fi, 0x3, &params, ms(700));
                        restore_onboard_profiles(&mut t, idx, onboard);
                        if res?.is_some() {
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
                    if code > 0 && ((mask >> (code - 1)) & 0x01) != 0 {
                        let params = [code, 0, 0];
                        let onboard = disable_onboard_profiles(&mut t, idx)?;
                        let res = t.request_feature(idx, fi, 0x2, &params, ms(700));
                        restore_onboard_profiles(&mut t, idx, onboard);
                        if res?.is_some() {
                            return Ok(true);
                        }
                    }
                }
            }
        }
    }
    Ok(false)
}

fn set_lift_off_distance_path(
    path: &str,
    distance: HidppLiftOffDistance,
    target: Option<u8>,
) -> std::io::Result<bool> {
    let (mut t, info) = open_with_info(path)?;
    let idx = match target {
        Some(i) => i,
        None => match t.find_active_device(info.product as u16)? {
            Some(i) => i,
            None => return Ok(false),
        },
    };
    t.set_lift_off_distance(distance, idx)
}

/// Set LOD on one explicitly selected `/dev/hidrawN` node.  No fallback to
/// other hidraw nodes: choosing a different node could silently program a
/// different mouse (or a receiver shell) than the one the user selected.
pub fn set_lift_off_distance_at(
    path: &str,
    distance: HidppLiftOffDistance,
    target: Option<u8>,
) -> std::io::Result<bool> {
    set_lift_off_distance_path(path, distance, target)
}

/// Set report rate on one explicitly selected `/dev/hidrawN` node.
pub fn set_report_rate_hz_at(
    path: &str,
    hz: u32,
    target: Option<u8>,
) -> std::io::Result<bool> {
    set_report_rate_hz_path(path, hz, target)
}

pub fn set_report_rate_ms(path: &str, ms_target: u8) -> std::io::Result<bool> {
    set_report_rate_ms_at(path, ms_target, None)
}

pub fn set_report_rate_ms_at(
    path: &str,
    ms_target: u8,
    target: Option<u8>,
) -> std::io::Result<bool> {
    if !(1..=8).contains(&ms_target) {
        return Ok(false);
    }
    let Some(hz) = rate_code_to_hz(false, ms_target) else {
        return Ok(false);
    };
    set_report_rate_hz_path(path, hz, target)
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


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidraw_path_validation_rejects_arbitrary_files() {
        for bad in [
            "/tmp/victim",
            "/etc/passwd",
            "/dev/null",
            "/dev/hidraw",
            "/dev/hidrawx",
            "/dev/hidraw0/extra",
            "/dev/../tmp/victim",
        ] {
            let err = HidppTransport::open(bad).err().expect("must be rejected");
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "path {bad}");
        }
        assert!(validate_hidraw_path(Path::new("/dev/hidraw0")).is_ok());
        assert!(validate_hidraw_path(Path::new("/dev/hidraw12")).is_ok());
    }

    #[test]
    fn per_path_locks_serialize_same_path_and_allow_other_paths() {
        use std::sync::mpsc;
        use std::time::Duration;
        let path_a = "/dev/hidraw-test-serial-a".to_string();
        let path_b = "/dev/hidraw-test-serial-b".to_string();
        let held = lock_for_path(&path_a);
        let (tx, rx) = mpsc::channel();
        let path_a2 = path_a.clone();
        let waiter = std::thread::spawn(move || {
            let _guard = lock_for_path(&path_a2);
            let _ = tx.send(());
        });
        // While the first guard is held, a second acquisition must block.
        assert!(rx.recv_timeout(Duration::from_millis(80)).is_err());
        drop(held);
        rx.recv_timeout(Duration::from_secs(2))
            .expect("waiter must acquire the lock after release");
        waiter.join().unwrap();

        // A different hidraw path must not be blocked by the first path.
        let _a = lock_for_path(&path_a);
        let _b = lock_for_path(&path_b);
    }

    #[test]
    fn hidpp20_error_frame_matches_software_id_in_byte_4() {
        // feature index 0x0A, function 0x2, software id 0x5
        let frame = [0x11, 0x01, 0xFF, 0x0A, 0x25, 0x02, 0, 0];
        assert!(is_feature_error(&frame, 0x01, 0x0A, 0x2, 0x5));
        assert!(!is_feature_error(&frame, 0x01, 0x0A, 0x2, 0x4));
        assert!(!is_feature_error(&frame, 0x01, 0x0B, 0x2, 0x5));
        assert!(!is_feature_error(&frame[..5], 0x01, 0x0A, 0x2, 0x5));
    }
}
