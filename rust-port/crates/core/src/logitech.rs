use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogitechReceiverKind {
    Unknown,
    Nano,
    Unifying,
    Bolt,
    Lightspeed,
    Legacy27Mhz,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogitechReceiverInfo {
    pub sysfs_path: String,
    pub product: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub kind: LogitechReceiverKind,
    pub max_paired_devices: i32,
    pub hidpp_supported: bool,
}

pub fn logitech_receiver_kind_name(kind: LogitechReceiverKind) -> &'static str {
    match kind {
        LogitechReceiverKind::Unknown => "unknown",
        LogitechReceiverKind::Nano => "nano",
        LogitechReceiverKind::Unifying => "unifying",
        LogitechReceiverKind::Bolt => "bolt",
        LogitechReceiverKind::Lightspeed => "lightspeed",
        LogitechReceiverKind::Legacy27Mhz => "legacy_27mhz",
    }
}

pub fn is_known_non_hidpp_receiver(product_id: u16) -> bool {
    matches!(product_id, 0xc542)
}

pub fn is_logitech_receiver_product(product_id: u16) -> bool {
    logitech_receiver_max_paired_devices(product_id) > 0
}

pub fn logitech_receiver_max_paired_devices(product_id: u16) -> i32 {
    match product_id {
        0xc52b | 0xc532 | 0xc548 => 6, // Unifying / Bolt
        0xc517 => 4, // legacy 27 MHz
        0xc534 | 0xc537 => 2, // dual-slot Nano
        0xc518 | 0xc51a | 0xc51b | 0xc521 | 0xc525 | 0xc526 | 0xc52e | 0xc52f
        | 0xc531 | 0xc535 | 0xc542 | 0xc539 | 0xc53a | 0xc53d | 0xc53f | 0xc541
        | 0xc545 | 0xc547 | 0xc54d => 1, // Nano / Lightspeed
        _ => 0,
    }
}

fn kind_for_product(product_id: u16) -> LogitechReceiverKind {
    match product_id {
        0xc52b | 0xc532 => LogitechReceiverKind::Unifying,
        0xc548 => LogitechReceiverKind::Bolt,
        0xc539 | 0xc53a | 0xc53d | 0xc53f | 0xc541 | 0xc545 | 0xc547 | 0xc54d => {
            LogitechReceiverKind::Lightspeed
        }
        0xc517 => LogitechReceiverKind::Legacy27Mhz,
        0xc518 | 0xc51a | 0xc51b | 0xc521 | 0xc525 | 0xc526 | 0xc52e | 0xc52f
        | 0xc531 | 0xc534 | 0xc535 | 0xc537 | 0xc542 => LogitechReceiverKind::Nano,
        _ => LogitechReceiverKind::Unknown,
    }
}

fn read_hex_u16(path: &Path) -> Option<u16> {
    let s = fs::read_to_string(path).ok()?;
    u16::from_str_radix(s.trim(), 16).ok()
}

fn read_string(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default().trim().to_string()
}

pub fn discover_logitech_receivers(sysfs_root: &str) -> Vec<LogitechReceiverInfo> {
    let mut out = Vec::new();
    let root = Path::new(sysfs_root);
    let Ok(entries) = fs::read_dir(root) else { return out; };
    for ent in entries.flatten() {
        let p = ent.path();
        let vendor = read_hex_u16(&p.join("idVendor")).unwrap_or(0);
        let product = read_hex_u16(&p.join("idProduct")).unwrap_or(0);
        if vendor != 0x046d { continue; }
        let max = logitech_receiver_max_paired_devices(product);
        if max == 0 { continue; }
        let kind = kind_for_product(product);
        out.push(LogitechReceiverInfo {
            sysfs_path: p.to_string_lossy().to_string(),
            product: read_string(&p.join("product")),
            vendor_id: vendor,
            product_id: product,
            kind,
            max_paired_devices: max,
            hidpp_supported: !is_known_non_hidpp_receiver(product),
        });
    }
    out.sort_by(|a, b| a.sysfs_path.cmp(&b.sysfs_path));
    out
}

// HID++ packet types (core transport structures)
pub const HIDPP_SHORT_PAYLOAD_MAX: usize = 16;
pub const HIDPP_ONBOARD_SECTOR_DATA_CHUNK: usize = HIDPP_SHORT_PAYLOAD_MAX - 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HidppReportType {
    ShortMsg = 0x10,
    LongMsg = 0x11,
    VeryLong = 0x12,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HidppShortPacket {
    pub report_id: u8,
    pub device_index: u8,
    pub feature_index: u8,
    pub function_id: u8,
    pub software_id: u8,
    pub params: [u8; 3],
}

impl HidppShortPacket {
    pub fn to_bytes(self) -> [u8; 7] {
        [
            self.report_id,
            self.device_index,
            self.feature_index,
            (self.function_id << 4) | (self.software_id & 0x0F),
            self.params[0],
            self.params[1],
            self.params[2],
        ]
    }
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < 7 { return None; }
        Some(Self {
            report_id: data[0],
            device_index: data[1],
            feature_index: data[2],
            function_id: data[3] >> 4,
            software_id: data[3] & 0x0F,
            params: [data[4], data[5], data[6]],
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HidppLongPacket {
    pub report_id: u8,
    pub device_index: u8,
    pub feature_index: u8,
    pub function_id: u8,
    pub software_id: u8,
    pub params: [u8; 16],
}

impl HidppLongPacket {
    pub fn to_bytes(self) -> [u8; 20] {
        let mut out = [0u8; 20];
        out[0] = self.report_id;
        out[1] = self.device_index;
        out[2] = self.feature_index;
        out[3] = (self.function_id << 4) | (self.software_id & 0x0F);
        out[4..20].copy_from_slice(&self.params);
        out
    }
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < 20 { return None; }
        let mut params = [0u8; 16];
        params.copy_from_slice(&data[4..20]);
        Some(Self {
            report_id: data[0],
            device_index: data[1],
            feature_index: data[2],
            function_id: data[3] >> 4,
            software_id: data[3] & 0x0F,
            params,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HidppFeatureMetadata {
    pub feature_id: u16,
    pub index: u8,
    pub flags: u8,
    pub version: u8,
}

pub fn feature_name(feature_id: u16) -> &'static str {
    match feature_id {
        0x0000 => "ROOT",
        0x0001 => "FEATURE_SET",
        0x0002 => "FEATURE_INFO",
        0x0003 => "DEVICE_FW_VERSION",
        0x0004 => "DEVICE_UNIT_ID",
        0x0005 => "DEVICE_NAME",
        0x0006 => "DEVICE_GROUPS",
        0x0007 => "DEVICE_FRIENDLY_NAME",
        0x0008 => "KEEP_ALIVE",
        0x0080 => "WIRELESS_SIGNAL_STRENGTH",
        0x0104 => "CENTURION_BATTERY_SOC",
        0x1000 => "BATTERY_STATUS",
        0x1001 => "BATTERY_VOLTAGE",
        0x1004 => "UNIFIED_BATTERY",
        0x1300 => "LED_CONTROL",
        0x1814 => "CHANGE_HOST",
        0x1981 => "BACKLIGHT",
        0x1982 => "BACKLIGHT2",
        0x1983 => "BACKLIGHT3",
        0x1990 => "ILLUMINATION",
        0x1b04 => "REPROG_CONTROLS_V4",
        0x2201 => "ADJUSTABLE_DPI",
        0x2202 => "EXTENDED_ADJUSTABLE_DPI",
        0x40a3 => "HIRES_SCROLLING",
        0x8060 => "REPORT_RATE",
        0x8061 => "EXTENDED_ADJUSTABLE_REPORT_RATE",
        0x8100 => "ONBOARD_PROFILES",
        0x8040 => "BRIGHTNESS_CONTROL",
        0x8071 => "RGB_EFFECTS",
        _ => "UNKNOWN",
    }
}

/// Logitech lift-off distance encoding: 1 = low, 2 = medium, 3 = high.
/// 0 means "not supported / stage unused" and is rejected by firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HidppLiftOffDistance {
    Low = 1,
    Medium = 2,
    High = 3,
}

impl HidppLiftOffDistance {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "low" | "1" => Some(Self::Low),
            "medium" | "med" | "2" => Some(Self::Medium),
            "high" | "3" => Some(Self::High),
            _ => None,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Low),
            2 => Some(Self::Medium),
            3 => Some(Self::High),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// Normalize an evdev/HID++ serial for identity comparison.  evdev by-id
/// serials are lowercase with '-' separators (`d2-b0-fe-8c`), HID++ returns
/// uppercase hex without separators (`D2B0FE8C`).
pub fn hidpp_normalize_serial(serial: &str) -> String {
    serial
        .chars()
        .filter(|c| *c != '-' && *c != ':')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn parse_hex4(s: &str) -> Option<u16> {
    let b = s.as_bytes();
    if b.len() != 4 {
        return None;
    }
    let mut v: u16 = 0;
    for &c in b {
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return None,
        };
        v = (v << 4) | d as u16;
    }
    Some(v)
}

/// Match a daemon-built evdev device_id against a HID++ identity.
///
/// Mirrors the C++ `hidpp_device_id_matches()` helper:
///   usb:VVVV:PPPP:serial / usb:VVVV:PPPP:phys:... / usb:VVVV:PPPP:<path>
///   usb:VVVV:PPPP / <serial> / <path>
pub fn hidpp_device_id_matches(
    device_id: &str,
    vendor_id: u16,
    product_id: u16,
    hidpp_serial: &str,
) -> bool {
    const PREFIX_LEN: usize = 13; // "usb:" + 4 hex + ":" + 4 hex
    let b = device_id.as_bytes();
    if device_id.len() >= PREFIX_LEN && device_id.starts_with("usb:") && b[8] == b':' {
        if let (Some(vid), Some(pid)) = (parse_hex4(&device_id[4..8]), parse_hex4(&device_id[9..13])) {
            let tail = if device_id.len() > PREFIX_LEN && b[PREFIX_LEN] == b':' {
                let tail = &device_id[PREFIX_LEN + 1..];
                if !tail.is_empty() && !tail.starts_with("phys:") && !tail.starts_with('/') {
                    Some(tail)
                } else {
                    None
                }
            } else {
                None
            };
            if !hidpp_serial.is_empty() {
                if let Some(serial) = tail {
                    let want = hidpp_normalize_serial(hidpp_serial);
                    return !want.is_empty() && want == hidpp_normalize_serial(serial);
                }
            }
            return vid == vendor_id && pid == product_id;
        }
    }
    if !device_id.is_empty() && !device_id.starts_with('/') && !hidpp_serial.is_empty() {
        let want = hidpp_normalize_serial(hidpp_serial);
        return !want.is_empty() && want == hidpp_normalize_serial(device_id);
    }
    false
}

fn read_be16(data: &[u8]) -> u16 {
    u16::from_be_bytes([data[0], data[1]])
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HidppFirmwareRecord {
    pub level: u8,
    pub name: String,
    pub major: u8,
    pub minor: u8,
    pub build: u16,
    pub transport_flags: u8,
    pub model_id: String,
    pub extras_hex: String,
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02X}");
    }
    s
}

fn bounded_str(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

/// Decode one DEVICE_FW_VERSION record: `[level, name(3), major, minor,
/// build(2), transport flags, model ID(6), extras...]`.
pub fn parse_firmware_record(payload: &[u8]) -> Option<HidppFirmwareRecord> {
    if payload.is_empty() {
        return None;
    }
    let mut r = HidppFirmwareRecord::default();
    r.level = payload[0] & 0x0F;
    if payload.len() >= 4 {
        r.name = bounded_str(&payload[1..4]);
    }
    if payload.len() >= 8 {
        r.major = payload[4];
        r.minor = payload[5];
        r.build = read_be16(&payload[6..8]);
    } else if r.level == 2 && payload.len() >= 2 {
        r.major = payload[1];
    }
    if payload.len() >= 9 {
        r.transport_flags = payload[8];
    }
    if payload.len() >= 15 {
        r.model_id = bytes_to_hex(&payload[9..15]);
    }
    let extras_offset = if payload.len() >= 8 { 8 } else { 1 };
    if payload.len() > extras_offset {
        r.extras_hex = bytes_to_hex(&payload[extras_offset..]);
    }
    Some(r)
}

/// Decode FEATURE_SET.GetFeatureId payload `[feature_hi, feature_lo, flags,
/// version]`.
pub fn parse_feature_metadata(index: u8, payload: &[u8]) -> Option<HidppFeatureMetadata> {
    if payload.len() < 4 {
        return None;
    }
    let feature_id = read_be16(&payload[0..2]);
    if feature_id == 0 {
        return None;
    }
    Some(HidppFeatureMetadata {
        feature_id,
        index,
        flags: payload[2],
        version: payload[3],
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HidppPairingSlot {
    pub slot: u8,
    pub occupied: bool,
    pub pid: u16,
    pub name: String,
    pub serial: String,
    pub connection_type: u32,
}

/// Parse a read-only HID++ 1.0 receiver pairing-information response.
pub fn parse_receiver_pairing(payload: &[u8], slot: u8, bolt: bool) -> Option<HidppPairingSlot> {
    if slot == 0 {
        return None;
    }
    let mut r = HidppPairingSlot {
        slot,
        ..Default::default()
    };
    if bolt {
        if payload.len() < 4 {
            return None;
        }
        r.occupied = payload[1] != 0 || payload[2] != 0 || payload[3] != 0;
        r.pid = ((payload[3] as u16) << 8) | payload[2] as u16;
        r.connection_type = 3;
        if payload.len() >= 8 {
            r.serial = bytes_to_hex(&payload[4..8]);
        }
        return Some(r);
    }
    if payload.len() < 8 {
        return None;
    }
    r.occupied = payload[3] != 0 || payload[4] != 0;
    r.pid = read_be16(&payload[3..5]);
    r.connection_type = 1;
    Some(r)
}

// HID++ 2.0 common constants
pub const HIDPP_DEVICE_INDEX_RECEIVER: u8 = 0xFF;
pub const HIDPP_DEVICE_INDEX_WIRED: u8 = 0x00;
pub const HIDPP_SOFTWARE_ID: u8 = 0x0A; // arbitrary non-zero SW id

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum HidppFeature {
    Root = 0x0000,
    FeatureSet = 0x0001,
    FeatureInfo = 0x0002,
    DeviceFwVersion = 0x0003,
    DeviceUnitId = 0x0004,
    DeviceName = 0x0005,
    DeviceFriendlyName = 0x0007,
    BatteryStatus = 0x1000,
    BatteryVoltage = 0x1001,
    CenturionBatterySoc = 0x0104,
    UnifiedBattery = 0x1004,
    AdjustableDpi = 0x2201,
    ExtendedAdjustableDpi = 0x2202,
    ReportRate = 0x8060,
    ExtendedAdjustableReportRate = 0x8061,
    OnboardProfiles = 0x8100,
}

pub fn build_short_request(device_index: u8, feature_index: u8, function: u8, params: &[u8]) -> [u8; 7] {
    let mut p = [0u8; 3];
    for (i, b) in params.iter().take(3).enumerate() { p[i] = *b; }
    // report_id, device_index, feature_index, func|swid, params...
    // HID++ 2.0: byte3 = (function << 4) | software_id
    [0x10, device_index, feature_index, ((function & 0x0F) << 4) | (HIDPP_SOFTWARE_ID & 0x0F), p[0], p[1], p[2]]
}

pub fn build_long_request(device_index: u8, feature_index: u8, function: u8, params: &[u8]) -> [u8; 20] {
    let mut out = [0u8; 20];
    out[0] = 0x11;
    out[1] = device_index;
    out[2] = feature_index;
    out[3] = ((function & 0x0F) << 4) | (HIDPP_SOFTWARE_ID & 0x0F);
    for (i, b) in params.iter().take(16).enumerate() { out[4 + i] = *b; }
    out
}

pub fn parse_feature_index_reply(reply: &[u8]) -> Option<u8> {
    // For Root/GetFeature (feature index 0x00, function 0): reply params[0] = feature index
    if reply.len() < 5 { return None; }
    Some(reply[4])
}

pub fn parse_dpi_list_reply(reply: &[u8]) -> Vec<u16> {
    // Adjustable DPI (0x2201) getSensorDpiList: params are dpi values (16-bit) until 0
    let mut out = Vec::new();
    if reply.len() < 6 { return out; }
    let mut i = 4; // start of params in short/long report data buffer form
    while i + 1 < reply.len() {
        let v = u16::from_be_bytes([reply[i], reply[i + 1]]);
        if v == 0 { break; }
        out.push(v);
        i += 2;
    }
    out
}

pub fn parse_report_rate_reply(reply: &[u8]) -> Option<u16> {
    // Report Rate (0x8060) getReportRate: returns rate in ms or mapped value depending implementation.
    // Keep raw first param as ms if present.
    if reply.len() < 5 { return None; }
    let ms = reply[4] as u16;
    if ms == 0 { None } else { Some(ms) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_request_layout() {
        let r = build_short_request(0x01, 0x09, 0x02, &[0xAA, 0xBB]);
        assert_eq!(r[0], 0x10);
        assert_eq!(r[1], 0x01);
        assert_eq!(r[2], 0x09);
        assert_eq!(r[3] & 0x0F, HIDPP_SOFTWARE_ID & 0x0F);
        assert_eq!(r[4], 0xAA);
        assert_eq!(r[5], 0xBB);
    }

    #[test]
    fn feature_name_known() {
        assert_eq!(feature_name(0x2201), "ADJUSTABLE_DPI");
    }

    #[test]
    fn device_id_matches_composite_and_bare_serial() {
        assert!(hidpp_device_id_matches("usb:046d:c09b:D2B0FE8C", 0x046d, 0xc09b, "D2B0FE8C"));
        assert!(hidpp_device_id_matches("usb:046d:c09b:d2-b0-fe-8c", 0x046d, 0xc09b, "D2B0FE8C"));
        // Different serials on the same model must not match when both carry one.
        assert!(!hidpp_device_id_matches("usb:046d:c09b:AAAA1111", 0x046d, 0xc09b, "D2B0FE8C"));
        // A serial-less composite id falls back to vid:pid.
        assert!(hidpp_device_id_matches("usb:046d:c09b:phys:usb-0000:00:14.0-1/input0", 0x046d, 0xc09b, "D2B0FE8C"));
        assert!(hidpp_device_id_matches("usb:046d:c09b", 0x046d, 0xc09b, "D2B0FE8C"));
        assert!(!hidpp_device_id_matches("usb:046d:1234", 0x046d, 0xc09b, "D2B0FE8C"));
        // Bare serial formats.
        assert!(hidpp_device_id_matches("d2:b0:fe:8c", 0x046d, 0xc09b, "D2B0FE8C"));
        assert!(!hidpp_device_id_matches("/dev/input/event6", 0x046d, 0xc09b, "D2B0FE8C"));
        assert!(!hidpp_device_id_matches("", 0x046d, 0xc09b, "D2B0FE8C"));
    }

    #[test]
    fn firmware_record_parsing() {
        let mut p = vec![1u8, b'R', b'B', b'C', 1, 2, 0, 9, 0x0a];
        p.extend_from_slice(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
        let r = parse_firmware_record(&p).unwrap();
        assert_eq!(r.level, 1);
        assert_eq!(r.name, "RBC");
        assert_eq!((r.major, r.minor, r.build), (1, 2, 9));
        assert_eq!(r.transport_flags, 0x0a);
        assert_eq!(r.model_id, "112233445566");
        assert!(parse_firmware_record(&[]).is_none());
    }

    #[test]
    fn receiver_pairing_parsing() {
        // Bolt WPID is stored little-endian on the wire (payload[3] high,
        // payload[2] low), matching the C++ reference and Solaar.
        let bolt = [0x51, 0x03, 0xa9, 0x01, 0xde, 0xad, 0xbe, 0xef];
        let s = parse_receiver_pairing(&bolt, 1, true).unwrap();
        assert!(s.occupied);
        assert_eq!(s.pid, 0x01a9);
        assert_eq!(s.connection_type, 3);
        assert_eq!(s.serial, "DEADBEEF");
        let bolt_prox = [0x51, 0x03, 0x9b, 0xc0, 0xde, 0xad, 0xbe, 0xef];
        assert_eq!(parse_receiver_pairing(&bolt_prox, 1, true).unwrap().pid, 0xc09b);
        let empty = [0x52, 0, 0, 0, 0, 0, 0, 0];
        assert!(!parse_receiver_pairing(&empty, 2, true).unwrap().occupied);
        let unifying = [0, 0, 0, 0xc0, 0x9b, 0, 0, 0];
        let s = parse_receiver_pairing(&unifying, 1, false).unwrap();
        assert!(s.occupied);
        assert_eq!(s.pid, 0xc09b);
        assert!(parse_receiver_pairing(&unifying, 0, false).is_none());
    }

    #[test]
    fn lift_off_distance_mapping() {
        assert_eq!(HidppLiftOffDistance::parse("low"), Some(HidppLiftOffDistance::Low));
        assert_eq!(HidppLiftOffDistance::parse("MEDIUM"), Some(HidppLiftOffDistance::Medium));
        assert_eq!(HidppLiftOffDistance::parse("high"), Some(HidppLiftOffDistance::High));
        assert_eq!(HidppLiftOffDistance::parse("0"), None);
        assert_eq!(HidppLiftOffDistance::from_code(3), Some(HidppLiftOffDistance::High));
        assert_eq!(HidppLiftOffDistance::from_code(0), None);
    }

    #[test]
    fn hidpp_packet_wire_format_roundtrip() {
        // HID++ short report (7 bytes): byte 3 is function<<4|sw, params start at byte 4.
        let short = HidppShortPacket {
            report_id: 0x10,
            device_index: 0x01,
            feature_index: 0x0a,
            function_id: 0x2,
            software_id: 0x5,
            params: [0xaa, 0xbb, 0xcc],
        };
        let wire = short.to_bytes();
        assert_eq!(wire, [0x10, 0x01, 0x0a, 0x25, 0xaa, 0xbb, 0xcc]);
        assert_eq!(HidppShortPacket::from_bytes(&wire), Some(short));
        assert_eq!(HidppShortPacket::from_bytes(&wire[..6]), None);

        let mut params = [0u8; 16];
        for (i, b) in params.iter_mut().enumerate() {
            *b = (i as u8) + 1;
        }
        let long = HidppLongPacket {
            report_id: 0x11,
            device_index: 0xff,
            feature_index: 0x0b,
            function_id: 0x1,
            software_id: 0x3,
            params,
        };
        let wire = long.to_bytes();
        assert_eq!(wire.len(), 20);
        assert_eq!(&wire[..4], &[0x11, 0xff, 0x0b, 0x13]);
        assert_eq!(&wire[4..], &params);
        assert_eq!(HidppLongPacket::from_bytes(&wire), Some(long));
        assert_eq!(HidppLongPacket::from_bytes(&wire[..19]), None);
    }

    #[test]
    fn feature_metadata_parsing() {
        let m = parse_feature_metadata(5, &[0x22, 0x02, 0x01, 0x03]).unwrap();
        assert_eq!(m.feature_id, 0x2202);
        assert_eq!(m.index, 5);
        assert_eq!(m.version, 3);
        assert!(parse_feature_metadata(1, &[0, 0, 0, 0]).is_none());
        assert!(parse_feature_metadata(1, &[0x22]).is_none());
    }
}
