#pragma once

#include <string>
#include <vector>
#include <array>
#include <deque>
#include <memory>
#include <functional>
#include <cctype>
#include <cstddef>
#include <cstdint>
#include <atomic>
#include <optional>
#include <chrono>
#include <mutex>
#include <unordered_map>

namespace rawaccel {

enum class hidpp_report_type : uint8_t {
    short_msg  = 0x10, // 7-byte short report
    long_msg   = 0x11, // 20-byte long report
    very_long  = 0x12, // 64-byte very long report (HID++ 2.0)
};

enum class hidpp_feature_index : uint16_t {
    root                = 0x0000,
    feature_set         = 0x0001,
    feature_info        = 0x0002,
    device_fw_version   = 0x0003,
    // Compatibility name retained for callers that used the old, incorrect
    // "device info" label.  HID++ 2.0 defines 0x0003 as Device Firmware
    // Version, not a generic device-information feature.
    device_info         = device_fw_version,
    device_unit_id      = 0x0004,
    device_name         = 0x0005,
    device_groups       = 0x0006,
    device_friendly_name = 0x0007,
    keep_alive          = 0x0008,
    battery_status      = 0x1000,
    wireless_signal_strength = 0x0080,
    wireless_status     = wireless_signal_strength, // alias for backwards compatibility
    // Legacy names below are kept only for the feature-name table.  They are
    // not used as HID++ 2.0 aliases by the transport.
    device_activity     = 0x000A,
    keyboard_info       = 0x0012,
    mouse_info          = 0x0013,
    sensor_info         = 0x0014,
    gesture             = 0x0015,
    // HID++ 2.0 feature IDs used by Solaar's validated settings:
    // AdjustableDpi, ExtendedAdjustableDpi, ReportRate, and ExtendedReportRate.
    adjustable_dpi      = 0x2201,
    extended_adjustable_dpi = 0x2202, // X/Y DPI + capability-gated LOD
    report_rate         = 0x8060,     // 1..8 ms report periods
    extended_adjustable_report_rate = 0x8061, // 8 ms..125 us
    smart_shift         = 0x2110,     // Solaar SMART_SHIFT
    smart_shift_enhanced = 0x2111,    // Solaar SMART_SHIFT_ENHANCED
    onboard_profiles    = 0x8100,
    // HID++ 2.0 battery features used by modern Logitech devices.
    // Unified Battery is a separate feature from BATTERY_STATUS.  The
    // distinction matters: the two features use different functions and
    // payload layouts even though older callers used the same alias.
    unified_battery     = 0x1004,
    battery_voltage     = 0x1001,
    unified_battery_v2  = unified_battery,
    // Illumination / LED feature IDs (Solaar SupportedFeature table) so the
    // notification handler can classify lighting events.
    led_control         = 0x1300,
    backlight           = 0x1981,
    backlight2          = 0x1982,
    backlight3          = 0x1983,
    illumination        = 0x1990,
    // Wireless device status — connection == data[1] == 1 (software reconfig
    // request) or data[2] == 1 (powered on); the handler treats any
    // WIRELESS_DEVICE_STATUS notification as a signed-on device.
    wireless_device_status = 0x1D4B,
    // Centurion battery (PRO X 2 LIGHTSPEED, G515 LS TKL, etc.)
    centurion_battery_soc  = 0x0104,
    // ── Aşama 1: Easy-Switch / LED / Button / Superstrike ─────────────────
    change_host              = 0x1814, // multi-host switching (1=host, fn=write)
    reprog_controls_v4       = 0x1B04, // reprogrammable keys + divert
    superstrike_tuning       = 0x1B0C, // hall-effect trigger tuning
    persistent_remappable_action = 0x1C00, // persistent per-key remap
    brightness_control       = 0x8040, // simple brightness control
    rgb_effects              = 0x8071, // RGB zone effects
    // Aşama 2: DPI sliding — DPISliding is a sub-function of adjustable_dpi
};

/// HID++ 0x11 short message budget: a 4-byte header (report id, device index,
/// feature index, function/software id) plus at most 16 payload bytes.
/// `HidppTransport::send_feature_request()` rejects any `param_len > 16`
/// outright, so EVERY caller must build its parameter vector inside this budget
/// — exceeding it is a silent, total failure of that request, not a truncation.
///
/// Named because getting it wrong is invisible until a feature stops working:
/// see HIDPP_ONBOARD_SECTOR_DATA_CHUNK for the one caller that did (O31-H1).
inline constexpr size_t HIDPP_SHORT_PAYLOAD_MAX = 16;

/// 0x8100 OnboardProfiles — `write_sector` (fn 0x48) parameter layout is
/// `sector (u16 big-endian) + flash data`, so the 2-byte sector prefix is paid
/// out of the 16-byte short-message budget and the data chunk is 14 — NOT 16.
///
/// O31-H1: with chunk = 16 the parameter vector is 2 + 16 = 18 bytes, which the
/// `param_len > HIDPP_SHORT_PAYLOAD_MAX` guard rejects, so every write returned
/// nullopt and the whole path was unwriteable — the only caller-visible symptom
/// was that onboard profile sectors never landed. The chunk size is derived from
/// the budget here so the two can no longer drift apart, and the invariant is
/// asserted at compile time and re-checked by
/// test_hidpp_short_payload_budget().
inline constexpr size_t HIDPP_ONBOARD_SECTOR_DATA_CHUNK =
        HIDPP_SHORT_PAYLOAD_MAX - 2;
static_assert(HIDPP_ONBOARD_SECTOR_DATA_CHUNK == 14,
              "onboard sector data chunk must be 14 (16-byte budget minus the "
              "2-byte sector prefix); 16 would overflow the budget and make "
              "every sector write a silent no-op (O31-H1)");

struct hidpp_short_packet {
    uint8_t report_id    = 0x10;
    uint8_t device_index = 0xFF;
    uint8_t feature_index = 0;
    uint8_t function_id = 0;
    uint8_t software_id = 0;
    uint8_t params[3] = {0, 0, 0};

    std::array<uint8_t, 7> to_bytes() const;
    static std::optional<hidpp_short_packet> from_bytes(const uint8_t* data, size_t len);
};

struct hidpp_long_packet {
    uint8_t report_id    = 0x11;
    uint8_t device_index = 0xFF;
    uint8_t feature_index = 0;
    uint8_t function_id = 0;
    uint8_t software_id = 0;
    uint8_t params[16] = {};

    std::array<uint8_t, 20> to_bytes() const;
    static std::optional<hidpp_long_packet> from_bytes(const uint8_t* data, size_t len);
};

struct hidpp_very_long_packet {
    uint8_t report_id = 0x12;
    uint8_t device_index = 0xFF;
    uint8_t feature_index = 0;
    uint8_t function_id = 0;
    uint8_t software_id = 0;
    uint8_t params[60] = {};

    std::array<uint8_t, 64> to_bytes() const;
    static std::optional<hidpp_very_long_packet> from_bytes(const uint8_t* data, size_t len);
};

struct hidpp_notification {
    enum class kind : uint8_t {
        hidpp10,
        hidpp20,
        legacy_battery,
        legacy_illumination,
    };

    uint8_t report_id = 0;
    uint8_t device_index = 0xFF;
    uint8_t sub_id = 0;
    uint8_t address = 0;
    uint8_t feature_index = 0;
    kind type = kind::hidpp20;
    std::vector<uint8_t> payload;

    /// Parse a standard HID++ notification. Request replies and HID++ errors
    /// return nullopt, leaving callers free to route them to the request path.
    static std::optional<hidpp_notification>
    from_bytes(const uint8_t* data, size_t len);
};

struct hidpp_firmware_record {
    uint8_t level = 0;
    std::string name;
    uint8_t major = 0;
    uint8_t minor = 0;
    uint16_t build = 0;
    uint8_t transport_flags = 0;
    std::string unit_id;
    std::string model_id;
    std::string extras_hex;
};

struct hidpp_device_info {
    // 2 = HID++ 2.0 feature set discovered, 1 = HID++ 1.0 register protocol
    // (no feature index), 0 = Logitech hidraw node that implements neither
    // (e.g. the 046d:c542 Nano receiver).  protocol_version 0 devices are
    // listed for display only; HID++ hardware controls never apply.
    uint8_t protocol_version = 0;
    uint8_t target           = 0;
    uint16_t pid             = 0;
    std::string name;
    std::string friendly_name;
    std::string serial;
    uint32_t firmware_version = 0;
    std::string firmware_name;
    std::string unit_id;
    std::string model_id;
    uint8_t firmware_major = 0;
    uint8_t firmware_minor = 0;
    uint16_t firmware_build = 0;
    uint8_t transport_flags = 0;
    uint8_t device_kind = 0;
    // Transport-specific identifiers are packed consecutively in the
    // DEVICE_FW_VERSION record.  Keep both the raw model id and the decoded
    // IDs so callers never have to guess offsets from transport flags.
    std::string bluetooth_id;
    std::string bluetooth_le_id;
    std::string wireless_pid;
    std::string usb_id;
    std::vector<hidpp_firmware_record> firmware_records;
};

struct hidpp_feature_metadata {
    uint16_t feature_id = 0;
    uint8_t index = 0;
    uint8_t flags = 0;
    uint8_t version = 0;
};

struct hidpp_battery_info {
    uint8_t level = 0;          // 0-100, 255 = unknown
    bool charging = false;
    bool online   = true;
};

std::optional<hidpp_battery_info> hidpp_parse_unified_battery(
    const std::vector<uint8_t>& payload);
std::optional<hidpp_battery_info> hidpp_parse_battery_status(
    const std::vector<uint8_t>& payload);
std::optional<hidpp_battery_info> hidpp_parse_battery_charge(
    const std::vector<uint8_t>& payload);
std::optional<hidpp_battery_info> hidpp_parse_legacy_battery(
    const uint8_t* payload, size_t size);
// BATTERY_VOLTAGE (0x1001) flags decode shared by the feature-request and
// live-notification paths (bit 7 = external power, bits 0..2 = charge state;
// only state 0 means actively charging).  Exposed so the protocol gate can
// assert Full/Fault are not reported as charging.
hidpp_battery_info hidpp_parse_battery_voltage(uint16_t voltage, uint8_t flags);
// Decode a HID++ GetDpiList payload into the advertised DPI levels, expanding
// the 0xE000 step-marker encoding and emitting the explicit final level.
std::vector<uint16_t> hidpp_decode_dpi_levels(
    const std::vector<uint8_t>& list_bytes);

struct hidpp_pairing_slot {
    uint8_t slot = 0;
    bool occupied = false;
    uint16_t pid = 0;
    std::string name;
    std::string serial;
    uint32_t connection_type = 0; // 1=USB, 2=BT, 3=Lightspeed
};

struct hidpp_dpi_info {
    uint16_t dpi_min = 0;
    uint16_t dpi_max = 0;
    uint16_t dpi_default = 0;
    uint16_t dpi_current = 0;
    uint16_t dpi_current_y = 0;
    std::vector<uint16_t> dpi_levels;
    bool extended = false;
    bool supports_y = false;
    bool supports_lift_off_distance = false;
    uint8_t lift_off_distance = 0; // HID++ 0x2202 LOD byte: 1=low, 2=medium, 3=high; 0 = none/unsupported
};

struct hidpp_onboard_profile_info {
    uint8_t memory = 0;
    uint8_t active_profile = 0;
    uint8_t macro_profile = 0;
    uint8_t profile_count = 0;
    uint8_t out_of_bounds = 0;
    uint8_t button_count = 0;
    uint8_t sector_count = 0;
    uint16_t profile_size = 0;
    uint8_t shift = 0;
};

struct hidpp_onboard_profile_header {
    uint8_t profile = 0;
    uint16_t sector = 0;
    uint8_t enabled = 0;
};

// HID++ 0x2202 (and the 0x8100 profile DPI stage) encode lift-off distance
// count-from-one: 1=low, 2=medium, 3=high.  Value 0 means "not supported /
// stage unused" and is REJECTED by firmware when written (the legacy Solaar
// 0/1/2 mapping could never set Low: it sent 0, which the device refuses).
enum class hidpp_lift_off_distance : uint8_t {
    low = 1,
    medium = 2,
    high = 3,
};

struct hidpp_device {
    std::string hidraw_path;
    uint8_t device_index = 0xFF;
    uint16_t vendor_id = 0;
    uint16_t product_id = 0;
    hidpp_device_info info;
    // Dynamic HID++ 2.0 feature IDs and their per-device indices.  Keeping
    // this snapshot with the identified device lets CLI/GUI callers expose
    // capabilities without probing hardware again.
    std::vector<std::pair<uint16_t, uint8_t>> features;
    std::vector<hidpp_feature_metadata> feature_metadata;
    bool connected = false;
    // BUG-24 (aj2): last known battery level (0..100, 255 = unknown) from
    // either a live notification or the periodic ACTIVE get_battery_status()
    // query (60 s cadence in the daemon's hidpp worker).  Daemon merges this
    // into the matching evdev mouse's detected_battery.  Worker-thread only.
    int      battery_level = -1;
    uint64_t last_battery_ms = 0; // CLOCK_MONOTONIC_RAW ms of last active query
    uint64_t last_dpi_check_ms = 0; // CLOCK_MONOTONIC_RAW ms of last active DPI query

    std::optional<uint8_t> feature_index(uint16_t feature_id) const;
    std::optional<uint16_t> feature_id(uint8_t dynamic_index) const;
    std::optional<uint16_t> notification_feature_id(
        const hidpp_notification& notification) const;
    bool supports_feature(uint16_t feature_id) const;
};

/// Match a daemon-built evdev device_id against a HID++ device identity.
///
/// `open_input_device()` in daemon/daemon.cpp produces these shapes:
///   usb:VVVV:PPPP:serial          (EVIOCGUNIQ serial; may contain ':')
///   usb:VVVV:PPPP:phys:<phys>     (serial-less, per-port phys; ':' inside)
///   usb:VVVV:PPPP:<path>          (serial-less, by-id or /dev/input path)
///   usb:VVVV:PPPP                 (serial-less, no tail)
///   <serial>                      (no vid/pid, EVIOCGUNIQ)
///   <path>                        (last-resort /dev/input/eventN)
///
/// The old caller split on the LAST ':' — wrong for `phys:` and paths — and
/// compared a raw serial against "%04x:%04x".  This helper parses the fixed
/// 13-byte "usb:VVVV:PPPP" prefix, takes the whole tail as serial only when it
/// is neither `phys:`-prefixed nor a path, and prefers serial equality when
/// both sides carry a serial (the only safe discriminator for two same-model
/// mice behind one receiver).  Otherwise it falls back to vendor:product.
/// Normalize a HID++/evdev serial for identity comparison.  The same wireless
/// mouse is reported with different spellings by the two kernel paths:
/// evdev's by-id serial is lowercase with '-' separators (`d2-b0-fe-8c`),
/// while HID++ DeviceInfo returns uppercase hex without separators
/// (`D2B0FE8C`).  Case and '-'/':' separators are formatting, not identity.
inline std::string hidpp_normalize_serial(const std::string& serial) {
    std::string out;
    out.reserve(serial.size());
    for (unsigned char c : serial) {
        if (c == '-' || c == ':') continue;
        out.push_back(static_cast<char>(std::tolower(c)));
    }
    return out;
}

inline bool hidpp_device_id_matches(const std::string& device_id,
                                    uint16_t vendor_id, uint16_t product_id,
                                    const std::string& hidpp_serial) {
    auto hex_digit = [](char c) -> int {
        if (c >= '0' && c <= '9') return c - '0';
        if (c >= 'a' && c <= 'f') return c - 'a' + 10;
        if (c >= 'A' && c <= 'F') return c - 'A' + 10;
        return -1;
    };
    auto parse_hex4 = [&](size_t off, uint16_t& out) -> bool {
        if (off + 4 > device_id.size()) return false;
        uint16_t v = 0;
        for (size_t i = 0; i < 4; ++i) {
            const int d = hex_digit(device_id[off + i]);
            if (d < 0) return false;
            v = static_cast<uint16_t>((v << 4) | static_cast<unsigned>(d));
        }
        out = v;
        return true;
    };
    constexpr size_t kPrefixLen = 13; // "usb:" + 4 hex + ":" + 4 hex
    if (device_id.size() >= kPrefixLen &&
        device_id.compare(0, 4, "usb:") == 0 &&
        device_id[8] == ':') {
        uint16_t id_vid = 0, id_pid = 0;
        if (parse_hex4(4, id_vid) && parse_hex4(9, id_pid)) {
            std::string serial;
            if (device_id.size() > kPrefixLen && device_id[kPrefixLen] == ':') {
                std::string tail = device_id.substr(kPrefixLen + 1);
                if (!tail.empty() &&
                    tail.compare(0, 5, "phys:") != 0 &&
                    tail[0] != '/')
                    serial = std::move(tail);
            }
            if (!hidpp_serial.empty() && !serial.empty()) {
                const std::string want = hidpp_normalize_serial(hidpp_serial);
                return !want.empty() &&
                       want == hidpp_normalize_serial(serial);
            }
            return id_vid == vendor_id && id_pid == product_id;
        }
    }
    // Non-composite forms: a bare serial can identify a HID++ device; a bare
    // /dev/input path carries no identifier to match on.
    if (!device_id.empty() && device_id[0] != '/' && !hidpp_serial.empty()) {
        const std::string want = hidpp_normalize_serial(hidpp_serial);
        return !want.empty() && want == hidpp_normalize_serial(device_id);
    }
    return false;
}

/// ── TEST SEAM (AJ-H) ─────────────────────────────────────────────────────────
/// The HID++ transport normally talks to a hidraw node.  Everything the
/// protocol layer does ABOVE the byte level — feature-index resolution,
/// request/response matching, the notification stash, the short-payload
/// budget — was therefore untestable: `send_feature_request()` and
/// `resolve_feature_index()` are private, and reaching them needs a real
/// hidraw device.  AGENTS.md records the gap verbatim: "The full device
/// round-trip is still untested … no test seam was added to the class for it."
///
/// This interface isolates ONLY the byte-level I/O, so a test can inject a
/// fake HID++ 2.0 device and the unchanged protocol layer above it is
/// exercised for real (see tests/hidpp_transport_test.cpp).
///
/// Production code never implements this interface: the default backend is
/// the hidraw fd path that lives inside HidppTransport itself.  The seam is
/// additive — the hidraw path is byte-for-byte the same code as before.
class hidpp_io_backend {
public:
    virtual ~hidpp_io_backend() = default;

    /// Write one HID++ report.  Returns false on a hard failure.
    virtual bool write_packet(const uint8_t* data, size_t len) = 0;

    /// Read one HID++ report.  Returns false on timeout (transient — the
    /// caller may retry) or on a dead endpoint; use `is_dead()` to tell the
    /// two apart, exactly as the fd path distinguishes them.
    virtual bool read_packet(uint8_t* buf, size_t max_len, size_t& out_len,
                             std::chrono::milliseconds timeout) = 0;

    /// True when the endpoint is permanently gone.  The transport then
    /// invalidates itself so callers fast-fail instead of re-waiting the
    /// timeout on every subsequent request.
    virtual bool is_dead() const { return false; }
};

class HidppTransport {
public:
    explicit HidppTransport(const std::string& hidraw_path);

    /// TEST SEAM (AJ-H): drive the protocol layer over an injected byte-level
    /// backend instead of a hidraw node.  `backend` must not be null — a null
    /// backend yields a transport that is never open (is_open() == false),
    /// which is the safe, non-crashing outcome.
    explicit HidppTransport(std::unique_ptr<hidpp_io_backend> backend,
                            uint16_t vendor_id = 0, uint16_t product_id = 0);
    ~HidppTransport();

    HidppTransport(const HidppTransport&) = delete;
    HidppTransport& operator=(const HidppTransport&) = delete;

    bool is_open() const {
        return fd_ >= 0 || (backend_ != nullptr && !backend_dead_);
    }

    uint16_t vendor_id() const { return vendor_id_; }
    uint16_t product_id() const { return product_id_; }
    uint8_t device_index() const { return device_index_.load(std::memory_order_relaxed); }

    // Send a request and wait for response with matching feature/function
    std::optional<hidpp_short_packet> send_short(
        uint8_t feature_index, uint8_t function_id,
        const uint8_t params[3] = nullptr,
        std::chrono::milliseconds timeout = std::chrono::milliseconds(500),
        uint8_t target_device_index = 0xFF);
    std::optional<hidpp_short_packet> send_short(
        hidpp_feature_index feature, uint8_t function_id,
        const uint8_t* params = nullptr,
        std::chrono::milliseconds timeout = std::chrono::milliseconds(500),
        uint8_t target_device_index = 0xFF);

    std::optional<hidpp_long_packet> send_long(
        uint8_t feature_index, uint8_t function_id,
        const uint8_t params[16] = nullptr,
        std::chrono::milliseconds timeout = std::chrono::milliseconds(500),
        uint8_t target_device_index = 0xFF);
    std::optional<hidpp_long_packet> send_long(
        hidpp_feature_index feature, uint8_t function_id,
        const uint8_t* params = nullptr,
        std::chrono::milliseconds timeout = std::chrono::milliseconds(500),
        uint8_t target_device_index = 0xFF);

    std::optional<hidpp_very_long_packet> send_very_long(
        uint8_t feature_index, uint8_t function_id,
        const uint8_t params[60] = nullptr,
        std::chrono::milliseconds timeout = std::chrono::milliseconds(500),
        uint8_t target_device_index = 0xFF);

    /// Read a HID++ 1.0 register using Solaar-compatible request IDs.
    /// The returned bytes are the register payload without report headers.
    std::optional<std::vector<uint8_t>> read_register(
        uint16_t register_id, const uint8_t* params = nullptr,
        size_t param_len = 0,
        std::chrono::milliseconds timeout = std::chrono::milliseconds(500),
        uint8_t target_device_index = 0xFF);

    /// Probe the HID++ 1.0 protocol with a short PING (read of register
    /// 0x0000).  A valid reply — success echo (0x81RR) OR register error
    /// (0x8FRR) — proves the endpoint speaks the legacy protocol even when
    /// HID++ 2.0 feature discovery came up empty.  Devices that implement no
    /// HID++ at all never answer, so this returns false.
    bool probe_hidpp10(uint8_t target_device_index = 0xFF);

    /// Issue a capability-gated HID++ 2.0 feature request and return its
    /// payload without report headers. Unknown features are rejected locally.
    std::optional<std::vector<uint8_t>> feature_request(
        uint16_t feature_id, uint8_t function_id,
        const uint8_t* params = nullptr, size_t param_len = 0,
        std::chrono::milliseconds timeout = std::chrono::milliseconds(500),
        uint8_t target_device_index = 0xFF);

    /// Write a HID++ 1.0 register using a Solaar-compatible request ID.
    /// This is intentionally a low-level primitive; callers must capability
    /// and model-gate any user-visible write operation.
    bool write_register(
        uint16_t register_id, const uint8_t* value = nullptr,
        size_t value_len = 0,
        std::chrono::milliseconds timeout = std::chrono::milliseconds(500),
        uint8_t target_device_index = 0xFF);

    /// Receive one pending notification without sending a request.
    /// A zero timeout performs a short non-blocking poll.
    std::optional<hidpp_notification> receive_notification(
        std::chrono::milliseconds timeout = std::chrono::milliseconds(0));

    /// Drain up to max_count pending notifications. The bound prevents a
    /// busy device from starving the caller's main/event loop.
    std::vector<hidpp_notification> drain_notifications(
        size_t max_count = 32,
        std::chrono::milliseconds timeout = std::chrono::milliseconds(0));

    // High-level device queries
    std::optional<hidpp_device_info> get_device_info(uint8_t target_device_index = 0xFF);
    std::optional<hidpp_battery_info> get_battery_status(uint8_t target_device_index = 0xFF);
    std::vector<hidpp_pairing_slot> get_pairing_info(uint8_t target_device_index = 0xFF);
    /// `include_dpi_levels=false` skips the GetDpiList sweep (up to 256
    /// requests / the whole identify budget) and returns only the current and
    /// default DPI.  The daemon's 5 s hardware-DPI poll only needs the current
    /// value; re-reading the level table on every poll put a burst of HID++
    /// traffic on the same USB endpoint as the mouse reports (periodic
    /// stutter).  GUI/CLI callers that display the table keep the default.
    std::optional<hidpp_dpi_info> get_dpi_info(uint8_t target_device_index = 0xFF,
                                               bool include_dpi_levels = true);
    std::optional<hidpp_onboard_profile_info>
    get_onboard_profile_info(uint8_t target_device_index = 0xFF);
    std::vector<hidpp_onboard_profile_header>
    get_onboard_profile_headers(uint8_t target_device_index = 0xFF);
    std::optional<std::vector<uint8_t>> read_onboard_profile_sector(
        uint16_t sector, size_t size,
        uint8_t target_device_index = 0xFF);
    bool set_dpi(uint16_t dpi, uint8_t target_device_index = 0xFF);
    std::optional<uint32_t> get_polling_rate(uint8_t target_device_index = 0xFF);
    bool set_polling_rate(uint32_t hz, uint8_t target_device_index = 0xFF);
    bool set_report_rate(uint32_t hz, uint8_t target_device_index = 0xFF) {
        return set_polling_rate(hz, target_device_index);
    }
    std::optional<hidpp_lift_off_distance>
    get_lift_off_distance(uint8_t target_device_index = 0xFF);
    bool set_lift_off_distance(hidpp_lift_off_distance distance,
                               uint8_t target_device_index = 0xFF);

    // ── Aşama 1: multi-host (Easy-Switch), LED, onboard write, buttons ─────

    struct hidpp_host_info {
        uint8_t current_host = 0xFF;
        uint8_t host_count   = 0;
        uint8_t flags        = 0;
    };
    /// 0x1814 CHANGE_HOST fn=0x00 — current host index + number of hosts.
    std::optional<hidpp_host_info> get_change_host_info(uint8_t target_device_index = 0xFF);
    /// 0x1814 CHANGE_HOST fn=0x10 — switch to host idx (0-based).
    bool set_change_host(uint8_t host_index, uint8_t target_device_index = 0xFF);

    /// Highest-advertised LED feature brightness range (0..100).
    /// Prefers brightness_control (0x8040), then backlight2 (0x1982), then
    /// backlight (0x1981); returns {ok, supported, value}.
    std::optional<std::pair<bool, uint8_t>> get_led_brightness(uint8_t target_device_index = 0xFF);
    /// 0x8040 fn=0x10 / 0x1982 fn=0x10 / 0x1981 fn=0x10 — set brightness 0..100.
    bool set_led_brightness(uint8_t brightness, uint8_t target_device_index = 0xFF);
    /// Which LED feature this device advertises (0x1981/0x1982/0x8040 or 0 if none).
    uint16_t led_feature_id(uint8_t target_device_index = 0xFF);

    /// 0x1B04 REPROG_CONTROLS_V4 fn=0x00 — read the remappable control list
    /// (control index → HID usage).  Returns pairs (control_id, hid_usage).
    std::vector<std::pair<uint8_t, uint16_t>>
    get_reprog_controls(uint8_t target_device_index = 0xFF);

    /// Write an onboard-profile flash sector.  `data` must be sector_bytes long.
    /// 0x8100 fn=0x50 set_long_parameter benchmark, fn=0x70 write_sector.
    bool write_onboard_profile_sector(uint16_t sector,
                                      const std::vector<uint8_t>& data,
                                      uint8_t target_device_index = 0xFF);

    /// Restore onboard profiles mode (Feature 0x8100 fn 0x10 param 0x01 = Onboard Mode ON)
    /// if it was previously disabled by us via disable_onboard_profiles_for_write.
    bool restore_onboard_profiles(uint8_t target_device_index = 0xFF);

    // Root feature: get feature set.  `root_timeout` is the timeout for the
    // initial ROOT.GetFeature(FEATURE_SET) request; wireless mice asleep on a
    // receiver can take >900 ms to wake and answer the first request, while
    // later requests on the same target are fast (~10 ms).
    std::vector<std::pair<uint16_t, uint8_t>> get_feature_set(
        uint8_t target_device_index = 0xFF,
        std::chrono::milliseconds root_timeout = std::chrono::milliseconds(900));
    std::vector<hidpp_feature_metadata> get_feature_metadata(
        uint8_t target_device_index = 0xFF,
        std::chrono::milliseconds root_timeout = std::chrono::milliseconds(900));
    bool supports_feature(uint16_t feature_id,
                          uint8_t target_device_index = 0xFF);

    // Set target device index for subsequent queries
    void set_device_index(uint8_t idx);

    /// Drop the per-device feature-set / metadata caches.  Call after a
    /// device replug (or an HID++ notification that reports a disconnect) so
    /// the next feature request re-negotiates the dynamic index space instead
    /// of trusting a stale cache.
    void clear_feature_cache();

private:
    int fd_ = -1;
    // TEST SEAM (AJ-H): non-null => the transport talks to this backend
    // instead of a hidraw fd.  Declared right after fd_ so the constructor
    // initialiser order matches the declaration order (-Wreorder clean).
    std::unique_ptr<hidpp_io_backend> backend_;
    // Set when the injected backend reports a permanently dead endpoint, so
    // is_open() flips to false exactly as the fd path does when it closes a
    // broken hidraw node.
    bool backend_dead_ = false;
    // sw_id 0 (0x00) is reserved: the device uses it for every notification,
    // so a command issued with sw_id 0 could be mistaken for a notification
    // (raw-byte matcher) or a mid-request response.  Start at 1 so the first
    // command's response id never collides with a notification.
    uint8_t next_sw_id_ = 1;
    std::string hidraw_path_;
    uint16_t vendor_id_ = 0;
    uint16_t product_id_ = 0;
    std::atomic<uint8_t> device_index_{0xFF};
    std::atomic<bool> onboard_profiles_disabled_by_us_{false};
    mutable std::mutex request_mutex_;
    mutable std::mutex feature_mutex_;
    std::unordered_map<uint32_t, uint8_t> feature_indices_;
    std::unordered_map<uint8_t, std::vector<std::pair<uint16_t, uint8_t>>>
        feature_sets_;
    std::unordered_map<uint8_t, std::vector<hidpp_feature_metadata>>
        feature_metadata_sets_;

    uint8_t next_sw_id();
    std::optional<uint8_t> resolve_feature_index(hidpp_feature_index feature,
                                                 uint8_t target_device_index);
    /// Read a HID++ 1.0 register from an explicit target index.  Unlike the
    /// public read_register(), 0xFF is sent literally (the receiver address)
    /// instead of being replaced by the transport's current device_index_.
    std::optional<std::vector<uint8_t>> read_register_at(
        uint8_t target_device_index, uint16_t register_id,
        const uint8_t* params, size_t param_len,
        std::chrono::milliseconds timeout);
    bool write_packet(const uint8_t* data, size_t len);
    bool read_packet(uint8_t* buf, size_t max_len, size_t& out_len,
                     std::chrono::milliseconds timeout);
    std::optional<std::vector<uint8_t>> send_feature_request(
        uint8_t feature_index, uint8_t function_id,
        const uint8_t* params, size_t param_len,
        std::chrono::milliseconds timeout, uint8_t target_device_index);

    /// 0x8100 OnboardProfiles — gaming mice run "On-Board" (an onboard
    /// profile is active) and REJECT host DPI/rate/LOD writes with a HID++
    /// error while that mode is on (PRO X 2 / G Pro X, etc. — Solaar: "when
    /// an onboard profile is active it may not be possible to change the
    /// aspects that the profile controls").  Turn onboard mode OFF first
    /// (Solaar fn 0x10 param 0x02; read fn 0x20 to skip a redundant write
    /// when already off).  No-op when the device lacks 0x8100.
    bool disable_onboard_profiles_for_write(uint8_t target_device_index);

    // BUG-22 (aj4): notifications that arrive inside a feature-request wait
    // window are parsed and stashed here instead of being discarded by
    // send_feature_request(); drain_notifications() flushes the stash first so
    // a burst of identify() requests can no longer silently swallow battery /
    // link notifications.  Bounded (16) — guarded by request_mutex_, which both
    // producers and consumers already hold.
    std::vector<hidpp_notification> pending_notifications_;
};

// ── O31-D1: which hardware settings still need pushing ───────────────────────

/// What apply_profile() should actually push to a device's HID++ hardware.
struct hidpp_hw_plan {
    bool polling_rate = false;
    bool dpi          = false;
    bool any() const { return polling_rate || dpi; }
};

/// Remembers what the daemon has already pushed to a device's HID++ hardware,
/// so a profile apply that changed nothing the device can see does not repeat
/// the blocking set_polling_rate() / set_dpi() round-trips.
///
/// WHY (O31-D1, measured): those two calls run on the motion loop thread while
/// it holds devices_mutex_ AND hidpp_devs_mutex_.  Their worst case is derived
/// from the code, not estimated: set_dpi = disable_onboard_profiles_for_write
/// (500+700) + get_dpi_info (700) + one write (700) = 2600 ms, and
/// set_polling_rate = disable_onboard_profiles_for_write (1200) + two branches
/// x two requests x 500 = 3200 ms, i.e. **5.8 s of blocked loop thread per
/// device** (11.6 s for two).  Both timeouts are reached exactly when the device
/// is NOT answering, and a SIGHUP reload had no guard at all, so re-loading a
/// byte-identical config re-walked the whole path.
///
/// SENTINEL CONTRACT — 0 means "never pushed".  dpi is clamped to >= 1 and
/// polling_rate to >= POLL_RATE_MIN (125) before it reaches here, so 0 can
/// never be a real value, and 0/0 records the one state that is definitely not
/// a hardware state.  It must NOT be seeded from mouse_device's own defaults
/// (800 / 1000): a fresh device whose profile happens to carry those same two
/// values would then have a record indistinguishable from "already pushed".
///
/// MEASURED — the transport comparison, not the sentinel, is what actually
/// protects the first write: plan_for() short-circuits on `t != transport` and
/// returns {true, true} without reading either value, so a fresh record yields
/// the same plan whether it holds 0/0 or 800/1000.  The sentinel is therefore
/// defence-in-depth behind that check, not the load-bearing part.
/// test_hidpp_hw_sync_guard() asserts the sentinel fields directly, because an
/// assertion written against plan_for() would pass for both seedings.
///
/// A rebuilt transport means the hardware state is unknown again — an unplugged
/// mouse comes back at its onboard DPI/rate, not at whatever we last pushed — so
/// a different transport re-pushes both fields.  This is the check that carries
/// the first-write and replug guarantees.  `transport` is compared, never
/// dereferenced, so this header stays free of the HidppTransport definition and
/// remains unit-testable.
struct hidpp_hw_sync {
    const void* transport    = nullptr;  // transport we last pushed through
    int         polling_rate = 0;         // 0 = never pushed
    int         dpi          = 0;         // 0 = never pushed

    hidpp_hw_plan plan_for(const void* t, int want_rate, int want_dpi) const {
        if (t != transport) return {true, true};   // transport rebuilt
        return {polling_rate != want_rate, dpi != want_dpi};
    }

    /// Record an ATTEMPT, not a success.  A device that does not advertise the
    /// requested DPI/rate fails the write permanently, so recording only on
    /// success would retry (and re-pay the full timeout) on every later apply.
    /// The cost of this choice: a *transient* failure is not retried until the
    /// requested value changes, a profile edit, or a replug.  The failure is
    /// logged at every attempt, and the previous code re-tried unconditionally.
    void mark_attempted(const void* t, int rate_written, int dpi_written) {
        transport    = t;
        polling_rate = rate_written;
        dpi          = dpi_written;
    }
};

// ── O31-D1: the HID++ WRITE path, moved off the motion loop thread ──────────
// set_polling_rate() / set_dpi() are USB round-trips.  Their worst case is
// derived from the timeouts (see hidpp_hw_sync): 3.2 s + 2.6 s = 5.8 s per
// device, and that worst case is reached exactly when the device is NOT
// answering.  Doing them in apply_profile() meant the motion loop thread held
// devices_mutex_ AND hidpp_devs_mutex_ for 5.8 s per device (11.6 s for two)
// — a total input freeze, on a thread whose whole job is 125 µs frames.
// The reads already moved to hidpp_thread_ (P171-BFIX); the writes join them.
//
// WHY A QUEUE ITEM OWNS THE TRANSPORT (the subtle part):
//   hidpp_transports_ is a map of unique_ptr that the periodic rescan ERASES
//   (:1693 daemon.cpp) when a mouse is unplugged.  A raw HidppTransport* in a
//   queue item would therefore dangle the moment an unplug raced the drain —
//   the rescan's erase runs on this same worker thread, but stop()/teardown and
//   any future re-scan path need not, and a dangling write to a freed hidraw
//   handle is a use-after-free on a kernel fd.  So a job holds a
//   std::shared_ptr<void> (HidppTransport* converts implicitly), and the
//   drain then performs the blocking write with NO lock held at all.  The
//   object dies only when the last holder releases: the map entry, or a queued
//   job still in flight.
//
// LOCK ORDER (new invariant — keep hidpp_wq_mu_ a LEAF):
//   hidpp_wq_mu_ guards only the deque.  It is never held while taking
//   devices_mutex_ or hidpp_devs_mutex_, and never held across a blocking
//   HID++ write.  apply_profile() takes it while already holding both daemon
//   mutexes (fine — a leaf adds no cycle); the worker pops under it, releases,
//   and only then writes.  Holding it during the write, or taking a daemon
//   mutex under it, would reintroduce a stall for every other thread.

struct hidpp_hw_job {
    /// Keeps the transport alive past any rescan erase.  Typed void so this
    /// header stays free of the HidppTransport definition (unit-testable, like
    /// hidpp_hw_sync above).
    std::shared_ptr<void> transport;
    uint8_t               dev_idx = 0xFF;
    int                   polling_rate = 0;
    int                   dpi          = 0;
    bool                  do_polling_rate = false;
    bool                  do_dpi          = false;
    std::string           dev_name;   // for the worker's log lines

    /// A job with no transport, no device index, or nothing to write is not
    /// worth enqueueing — and enqueueing it would make the queue grow on every
    /// apply for a device that has no HID++ hardware at all.
    bool enqueueable() const {
        return transport && dev_idx != 0xFF && (do_polling_rate || do_dpi);
    }
};

/// Append a job.  Returns false (and enqueues nothing) for a job that is not
/// enqueueable, so callers can treat the sentinel mark as unconditional.
inline bool hidpp_hw_enqueue(std::deque<hidpp_hw_job>& q, hidpp_hw_job&& job) {
    if (!job.enqueueable()) return false;
    q.push_back(std::move(job));
    return true;
}

/// Pop the oldest job.  Strict FIFO, so per-device ordering is the order the
/// applies happened: polling rate is written before DPI within one job, and
/// two applies for the same device cannot interleave.
inline bool hidpp_hw_take(std::deque<hidpp_hw_job>& q, hidpp_hw_job& out) {
    if (q.empty()) return false;
    out = std::move(q.front());
    q.pop_front();
    return true;
}

/// Build the COMPLETE job for this apply, and mark the sentinel — as ONE step,
/// on purpose (O31-D1).
///
/// The sentinel is what deduplicates repeated applies, and with the write
/// moved off the loop thread the two must be inseparable: if a caller marked
/// after enqueueing, a second apply arriving in between would read a stale
/// record and enqueue the same write twice, and a burst of edits (dragging a
/// DPI slider) would queue one job per edit.  Folding the mark into the same
/// function that builds the job makes that window unrepresentable, and lets
/// the invariant be asserted directly:
///
///     job = hidpp_hw_plan_job(sync, t, rate, dpi, idx, transport);
///     assert(hidpp_hw_enqueue(q, std::move(job)));
///     assert(!hidpp_hw_plan_job(sync, t, rate, dpi, idx, transport).enqueueable());
///
/// `t` is the transport identity compared by hidpp_hw_sync (a pointer, never
/// dereferenced) and `transport` the OWNING reference the job keeps — they
/// are the same object, passed twice on purpose: hidpp_hw_sync predates the
/// queue and compares a bare `const void*` so this header stays free of the
/// HidppTransport definition, while a queued job must hold a reference that
/// outlives hidpp_devs_mutex_.
///
/// The transport is a parameter, not something the caller attaches afterwards:
/// an earlier draft returned a transport-less job and had the caller fill it
/// in "if job.enqueueable()" — which is never true without a transport, so
/// nothing was ever enqueued and the whole O31-D1 change was a silent no-op in
/// production.  The returned job is complete and ready for hidpp_hw_enqueue().
/// Returns a default (non-enqueueable) job when the device has nothing new to
/// push, in which case the sentinel is left alone.
inline hidpp_hw_job hidpp_hw_plan_job(hidpp_hw_sync& sync, const void* t,
                                      int rate, int dpi, uint8_t idx,
                                      std::shared_ptr<void> transport,
                                      std::string name = {}) {
    const hidpp_hw_plan plan = sync.plan_for(t, rate, dpi);
    if (!plan.any()) return {};
    sync.mark_attempted(t, rate, dpi);
    hidpp_hw_job job;
    job.transport        = std::move(transport);
    job.dev_idx          = idx;
    job.polling_rate     = rate;
    job.dpi              = dpi;
    job.do_polling_rate  = plan.polling_rate;
    job.do_dpi           = plan.dpi;
    job.dev_name         = std::move(name);
    return job;
}

// ── High-level notification handler (SOLAAR FAZ-B / P168) ───────────────────

/// Normalized, transport-independent classification of a HID++ notification.
/// Kinds mirror the events users care about: live battery, link up/down, and
/// lighting until a dedicated configuration path exists in the GUI.
enum class hidpp_notification_event_kind : uint8_t {
    battery,       // charge level / charging state changed
    connection,    // device connected or disconnected
    illumination,  // lighting / backlight state changed
    generic,       // recognized feature notification with no dedicated kind
    unhandled,     // notification the handler intentionally ignores
};

struct hidpp_notification_event {
    hidpp_notification_event_kind kind = hidpp_notification_event_kind::generic;
    uint8_t device_index = 0xFF;
    uint16_t feature_id = 0;                // resolved HID++ 2.0 feature or 1.0 sub-id
    bool connected = false;                 // valid when kind == connection
    std::optional<hidpp_battery_info> battery; // valid when kind == battery
    std::string feature_name;               // hidpp_feature_name(feature_id)
    std::vector<uint8_t> payload;           // raw notification payload (debug)
};

/// Classify one parsed notification against a device's feature map.  Pure
/// logic — no transport I/O.  Returned event carries a normalized payload
/// plus enough context for a daemon hook to log or forward battery /
/// connection / illumination changes.
hidpp_notification_event classify_hidpp_notification(
    const hidpp_device& device, const hidpp_notification& notification);

/// Non-blocking drain hook: pull up to max_count pending notifications from
/// the transport, classify each against `device`, and forward every event to
/// `on_event` (called under a mutex — keep the handler cheap).  Never blocks
/// longer than the transport's internal poll; returns the number of events
/// delivered.
size_t drain_hidpp_notifications(
    HidppTransport& transport, const hidpp_device& device,
    size_t max_count,
    const std::function<void(const hidpp_notification_event&)>& on_event);

/// Convert HID++ report-rate codes to Hz and back.  These are pure helpers so
/// callers can validate a requested rate without touching hardware.
std::optional<uint32_t> hidpp_rate_code_to_hz(bool extended, uint8_t code);
std::optional<uint8_t> hidpp_hz_to_rate_code(bool extended, uint32_t hz);

/// Normalize a HID++ function identifier to the four-bit function field used
/// on the wire.  Callers may pass either Solaar's request-id byte form
/// (0x10/0x50) or the canonical function number (0x1/0x5).
uint8_t hidpp_normalize_function_id(uint8_t function_id);

/// HID++ 1.0 writes to the 0x82xx long-register request range in a long
/// report, even when the value itself fits in the short payload.
bool hidpp_register_uses_long_report(uint16_t request_id);

/// Return a stable human-readable name for a known HID++ feature ID.
/// Unknown/vendor-specific IDs are reported as "unknown".
const char* hidpp_feature_name(uint16_t feature_id);

/// Decode the payload returned by FEATURE_SET.GetFeatureId.  The payload is
/// [feature_hi, feature_lo, flags, version] after report headers.
std::optional<hidpp_feature_metadata> hidpp_parse_feature_metadata(
    uint8_t index, const std::vector<uint8_t>& payload);

/// Decode one DEVICE_FW_VERSION record.  The wire layout is
/// [level, name(3), major, minor, build(2), transport flags, model IDs...].
std::optional<hidpp_firmware_record> hidpp_parse_firmware_record(
    const std::vector<uint8_t>& payload);

/// Parse a read-only HID++ 1.0 receiver pairing-information response.
/// `bolt` selects the documented Bolt receiver layout; no writes are implied.
std::optional<hidpp_pairing_slot> hidpp_parse_receiver_pairing(
    const std::vector<uint8_t>& payload, uint8_t slot, bool bolt = false);

/// Discover all Logitech hidraw devices on the system.
std::vector<std::string> discover_logitech_hidraw_devices(const char* root = "/dev");

/// Try to open and identify a Logitech HID++ device.
///
/// Returns an identified HID++ 2.0 device (full feature set) or a HID++ 1.0
/// device (protocol_version 1, no feature index).  Logitech hidraw nodes that
/// implement neither protocol are still returned with protocol_version 0 and
/// connected=false so UI layers can explain the limitation instead of showing
/// an empty list; daemon callers must skip protocol_version 0 devices.
/// Only an unopenable node yields std::nullopt.
std::optional<hidpp_device> identify_logitech_device(const std::string& hidraw_path);

/// Discover every HID++ device reachable on a single hidraw node: the receiver
/// shell on 0xFF, a directly connected peripheral on 0x00, and any paired
/// wireless device the receiver answers for on indexes 1..6.  Probing only
/// 0xFF/0x00 previously surfaced just a single-interface receiver (which
/// carries no DPI/polling-rate features) and silently dropped every paired
/// mouse behind it.  Same fallbacks as identify_logitech_device (HID++ 1.0,
/// then protocol_version 0 display shell).  Empty only when the node cannot be
/// opened at all.
std::vector<hidpp_device> identify_logitech_devices(const std::string& hidraw_path);

} // namespace rawaccel