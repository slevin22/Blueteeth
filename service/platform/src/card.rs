//! What kind of network card an interface is, as Windows has it.

// =============================================================================
// Imports
// =============================================================================

use windows_sys::Win32::Foundation::NO_ERROR;
use windows_sys::Win32::NetworkManagement::IpHelper::{GetIfEntry, IF_TYPE_IEEE80211, MIB_IFROW};

// =============================================================================
// Public API
// =============================================================================

/// Whether the interface `index` is a Wi-Fi card; not if it can't be asked.
#[must_use]
#[allow(unsafe_code)]
pub fn is_wifi(index: u32) -> bool {
    let mut row = MIB_IFROW {
        dwIndex: index,
        ..MIB_IFROW::default()
    };
    // SAFETY: `row` is a whole MIB_IFROW that outlives the call, which reads
    // its index and fills in the rest.
    let result = unsafe { GetIfEntry(&raw mut row) };
    result == NO_ERROR && row.dwType == IF_TYPE_IEEE80211
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_that_isnt_there_is_no_wifi_card() {
        assert!(!is_wifi(u32::MAX));
    }
}
