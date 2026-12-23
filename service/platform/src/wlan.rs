//! Windows' media streaming mode for Wi-Fi: while it's on, Windows looks for
//! other networks less, which would hold up what this PC receives. The same
//! call Moonlight and Sunshine make (docs/wifi-quiet.md).
//!
//! The mode lasts as long as the handle that asked for it, so it ends with
//! [`Streaming`], or with the process.

// =============================================================================
// Imports
// =============================================================================

use std::ffi::c_void;
use std::ptr;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE};
use windows_sys::Win32::NetworkManagement::WiFi::{
    wlan_interface_state_connected, wlan_intf_opcode_media_streaming_mode,
    WLAN_INTERFACE_INFO_LIST, WLAN_INTF_OPCODE,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

// =============================================================================
// Types
// =============================================================================

type OpenHandle = unsafe extern "system" fn(u32, *const c_void, *mut u32, *mut HANDLE) -> u32;
type CloseHandle = unsafe extern "system" fn(HANDLE, *const c_void) -> u32;
type EnumInterfaces =
    unsafe extern "system" fn(HANDLE, *const c_void, *mut *mut WLAN_INTERFACE_INFO_LIST) -> u32;
type SetInterface = unsafe extern "system" fn(
    HANDLE,
    *const GUID,
    WLAN_INTF_OPCODE,
    u32,
    *const c_void,
    *const c_void,
) -> u32;
type FreeMemory = unsafe extern "system" fn(*const c_void);

/// wlanapi.dll, loaded when needed: a Windows Server may not have it, and the
/// service has to start there too.
struct Api {
    library: HMODULE,
    open: OpenHandle,
    close: CloseHandle,
    interfaces: EnumInterfaces,
    set: SetInterface,
    free: FreeMemory,
}

/// Media streaming mode, on until this is dropped.
pub struct Streaming {
    handle: HANDLE,
    api: Api,
}

// SAFETY: a WLAN client handle may be used and closed from any thread (it
// isn't tied to the one that opened it), and nothing else here has a thread.
#[allow(unsafe_code)]
unsafe impl Send for Streaming {}

// =============================================================================
// Helpers
// =============================================================================

impl Api {
    #[allow(unsafe_code)]
    fn load() -> Option<Self> {
        let name: Vec<u16> = "wlanapi.dll\0".encode_utf16().collect();
        // SAFETY: `name` ends in a zero and outlives the call; the DLL is
        // taken from System32 only.
        let library =
            unsafe { LoadLibraryExW(name.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if library.is_null() {
            return None;
        }
        // SAFETY: each name ends in a zero, and each function has the
        // signature Microsoft documents for it, as the types above say.
        let found = unsafe {
            (|| {
                Some(Self {
                    library,
                    open: std::mem::transmute::<unsafe extern "system" fn() -> isize, OpenHandle>(
                        GetProcAddress(library, c"WlanOpenHandle".as_ptr().cast())?,
                    ),
                    close: std::mem::transmute::<unsafe extern "system" fn() -> isize, CloseHandle>(
                        GetProcAddress(library, c"WlanCloseHandle".as_ptr().cast())?,
                    ),
                    interfaces: std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        EnumInterfaces,
                    >(GetProcAddress(
                        library,
                        c"WlanEnumInterfaces".as_ptr().cast(),
                    )?),
                    set: std::mem::transmute::<unsafe extern "system" fn() -> isize, SetInterface>(
                        GetProcAddress(library, c"WlanSetInterface".as_ptr().cast())?,
                    ),
                    free: std::mem::transmute::<unsafe extern "system" fn() -> isize, FreeMemory>(
                        GetProcAddress(library, c"WlanFreeMemory".as_ptr().cast())?,
                    ),
                })
            })()
        };
        if found.is_none() {
            // SAFETY: loaded above, and nothing of it was kept.
            unsafe { FreeLibrary(library) };
        }
        found
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Streaming {
    /// Asks for the mode on every connected Wi-Fi interface. `Ok(None)`: this
    /// PC isn't on Wi-Fi.
    ///
    /// # Errors
    /// Windows' error number for the call that failed.
    #[allow(unsafe_code)]
    pub fn start() -> Result<Option<Self>, u32> {
        let Some(api) = Api::load() else {
            return Ok(None);
        };
        let mut version = 0;
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: both results have room, and 2 is the client version since
        // Windows Vista.
        let error = unsafe { (api.open)(2, ptr::null(), &raw mut version, &raw mut handle) };
        if error != 0 {
            // SAFETY: `api` is dropped here without another call into it.
            unsafe { FreeLibrary(api.library) };
            // 1062: the Wi-Fi service isn't running, so there's no Wi-Fi.
            return if error == 1062 { Ok(None) } else { Err(error) };
        }
        let streaming = Self { handle, api };
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = ptr::null_mut();
        // SAFETY: the handle is open, and the result has room.
        let error =
            unsafe { (streaming.api.interfaces)(streaming.handle, ptr::null(), &raw mut list) };
        if error != 0 {
            return Err(error);
        }
        if list.is_null() {
            return Ok(None);
        }
        // SAFETY: Windows made the list, with `dwNumberOfItems` entries from
        // `InterfaceInfo` on; it's read only until it's freed below.
        let connected: Vec<GUID> = unsafe {
            let count = usize::try_from((*list).dwNumberOfItems).unwrap_or(0);
            let first = (&raw const (*list).InterfaceInfo).cast();
            std::slice::from_raw_parts::<
                windows_sys::Win32::NetworkManagement::WiFi::WLAN_INTERFACE_INFO,
            >(first, count)
            .iter()
            .filter(|i| i.isState == wlan_interface_state_connected)
            .map(|i| i.InterfaceGuid)
            .collect()
        };
        // SAFETY: the list came from WlanEnumInterfaces and isn't used again.
        unsafe { (streaming.api.free)(list.cast()) };
        if connected.is_empty() {
            return Ok(None);
        }
        let on: i32 = 1; // BOOL
        for interface in &connected {
            // SAFETY: the handle is open, `interface` and `on` outlive the
            // call, and the size is that of `on`.
            let error = unsafe {
                (streaming.api.set)(
                    streaming.handle,
                    interface,
                    wlan_intf_opcode_media_streaming_mode,
                    4,
                    (&raw const on).cast(),
                    ptr::null(),
                )
            };
            if error != 0 {
                return Err(error);
            }
        }
        Ok(Some(streaming))
    }
}

impl Drop for Streaming {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: opened in `start` and closed only here; the library isn't
        // used after this.
        unsafe {
            (self.api.close)(self.handle, ptr::null());
            FreeLibrary(self.api.library);
        }
    }
}
