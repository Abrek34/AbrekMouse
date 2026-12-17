#pragma once

#include <string>
#include <vector>

namespace rawaccel {

// This is intentionally a discovery-only layer.  It reads Linux sysfs and
// never opens a hidraw node or sends a vendor command, so probing hardware is
// safe even for unknown Logitech receivers.  HID++ transport will build on
// these stable, capability-gated records in a later phase.
enum class logitech_receiver_kind : unsigned char {
    unknown,
    nano,
    unifying,
    bolt,
    lightspeed,
    legacy_27mhz,
};

struct logitech_receiver_info {
    std::string sysfs_path;
    std::string product;
    unsigned int vendor_id = 0;
    unsigned int product_id = 0;
    logitech_receiver_kind kind = logitech_receiver_kind::unknown;
    int max_paired_devices = 0;
    bool hidpp_supported = false;
};

const char* logitech_receiver_kind_name(logitech_receiver_kind kind);

/// True if the product ID is known to NOT support HID++ (e.g. 0xc542 Nano receiver).
bool is_known_non_hidpp_receiver(unsigned int product_id);

/// True if the product ID is a Logitech USB receiver in the capability table.
/// Used to distinguish the receiver's shared HID++ interface from a
/// device-specific hidraw node that exposes the same paired mouse.
bool is_logitech_receiver_product(unsigned int product_id);

/// Maximum pairing slots advertised for a known receiver product, or 0 when
/// the product is not in the receiver table.
int logitech_receiver_max_paired_devices(unsigned int product_id);

/// Enumerate Logitech USB receivers from sysfs. `sysfs_root` is injectable so
/// the parser can be tested without physical hardware.
std::vector<logitech_receiver_info>
discover_logitech_receivers(const std::string& sysfs_root = "/sys/bus/usb/devices");

} // namespace rawaccel
