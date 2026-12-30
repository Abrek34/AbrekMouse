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
        [self.report_id, self.device_index, self.feature_index, self.function_id, self.software_id, self.params[0], self.params[1]]
    }
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < 7 { return None; }
        Some(Self {
            report_id: data[0], device_index: data[1], feature_index: data[2],
            function_id: data[3], software_id: data[4], params: [data[5], data[6], 0],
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
        out[0]=self.report_id; out[1]=self.device_index; out[2]=self.feature_index; out[3]=self.function_id; out[4]=self.software_id;
        out[5..21].copy_from_slice(&self.params);
        out
    }
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < 20 { return None; }
        let mut params = [0u8; 16];
        params.copy_from_slice(&data[4..20]);
        Some(Self { report_id:data[0], device_index:data[1], feature_index:data[2], function_id:data[3], software_id:data[4], params })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidppFeatureMetadata {
    pub feature_id: u16,
    pub index: u8,
    pub flags: u8,
}

pub fn feature_name(feature_id: u16) -> &'static str {
    match feature_id {
        0x0000 => "ROOT",
        0x0001 => "FEATURE_SET",
        0x0002 => "FEATURE_INFO",
        0x0003 => "DEVICE_FW_VERSION",
        0x0005 => "DEVICE_NAME",
        0x0007 => "DEVICE_FRIENDLY_NAME",
        0x1000 => "BATTERY_STATUS",
        0x1001 => "BATTERY_VOLTAGE",
        0x1004 => "UNIFIED_BATTERY",
        0x1300 => "LED_CONTROL",
        0x1982 => "BACKLIGHT2",
        0x1b04 => "REPROG_CONTROLS_V4",
        0x2201 => "ADJUSTABLE_DPI",
        0x2202 => "EXTENDED_ADJUSTABLE_DPI",
        0x40a3 => "HIRES_SCROLLING",
        0x8060 => "REPORT_RATE",
        0x8061 => "EXTENDED_ADJUSTABLE_REPORT_RATE",
        0x8100 => "ONBOARD_PROFILES",
        _ => "UNKNOWN",
    }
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
    DeviceName = 0x0005,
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
}
