//! Brings a window that is already open to the front: the tray icon's double
//! click shows the Blueteeth window there is instead of opening another.

// =============================================================================
// Imports
// =============================================================================

use std::ptr;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetClassNameW, GetWindowLongW, GetWindowTextW, IsIconic, IsWindow,
    IsWindowVisible, SetForegroundWindow, ShowWindow, GWL_EXSTYLE, SW_RESTORE, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

// =============================================================================
// Constants
// =============================================================================

/// The windows of browsers: Edge, Chrome and others made from Chromium, and
/// Firefox.
const BROWSERS: [&str; 2] = ["Chrome_WidgetWin_1", "MozillaWindowClass"];

/// The longest title and class name read, in UTF-16 units.
const MAX_TEXT: usize = 256;

/// The most windows looked at: they can come and go meanwhile.
const MAX_WINDOWS: usize = 4096;

/// How often the search starts again, as the window it had got to closed.
const MAX_RESTARTS: usize = 5;

// =============================================================================
// Public API
// =============================================================================

/// Brings the browser window whose title starts with `title` to the front,
/// out of the taskbar if it's minimised, and says whether it was in front
/// already. `None`: there is none on this desktop. A browser's window has the
/// title of the tab it shows.
///
/// In front is the foremost ordinary window: the click on the tray icon has
/// just made the taskbar the active one.
///
/// Windows lets a program do this right after it was clicked; at other times
/// the window's taskbar button only blinks.
#[must_use]
pub fn bring_forward(title: &str) -> Option<bool> {
    let window = find(|_, class, text| BROWSERS.contains(&class) && text.starts_with(title))?;
    let foremost = find(|window, _, text| !text.is_empty() && is_ordinary(window));
    show(window);
    Some(foremost == Some(window))
}

// =============================================================================
// Helpers
// =============================================================================

/// The first visible window, from the front, of which `wanted` (window,
/// class, title) holds.
#[allow(unsafe_code)]
fn find(wanted: impl Fn(HWND, &str, &str) -> bool) -> Option<HWND> {
    let mut window: HWND = ptr::null_mut();
    let mut restarts = 0;
    for _ in 0..MAX_WINDOWS {
        let before = window;
        // SAFETY: null for the desktop and for any class and title; `window`
        // is null or a window's handle, and one that has closed since makes
        // the call fail.
        window = unsafe { FindWindowExW(ptr::null_mut(), window, ptr::null(), ptr::null()) };
        if window.is_null() {
            // The last window, unless the one before it has closed.
            // SAFETY: takes the handle only, whatever became of its window.
            if before.is_null() || unsafe { IsWindow(before) } != 0 || restarts == MAX_RESTARTS {
                return None;
            }
            restarts += 1;
            continue;
        }
        // SAFETY: takes the handle only; one no longer valid answers 0.
        if unsafe { IsWindowVisible(window) } == 0 {
            continue;
        }
        let mut buffer = [0u16; MAX_TEXT];
        // SAFETY: the buffer has room for the length given.
        let length = unsafe { GetClassNameW(window, buffer.as_mut_ptr(), MAX_TEXT as i32) };
        let class = text(&buffer, length);
        // SAFETY: the buffer has room for the length given.
        let length = unsafe { GetWindowTextW(window, buffer.as_mut_ptr(), MAX_TEXT as i32) };
        if wanted(window, &class, &text(&buffer, length)) {
            return Some(window);
        }
    }
    None
}

/// Whether it's a program's window as in the taskbar: not minimised, nor the
/// taskbar, a menu or a pop-up that stays on top, nor one that Windows keeps
/// from sight (a sleeping app, another virtual desktop).
#[allow(unsafe_code)]
fn is_ordinary(window: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: each takes the handle, and fails for a window that has closed;
    // `cloaked` is the 4 bytes that attribute has.
    let (minimised, style) = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED as u32,
            ptr::from_mut(&mut cloaked).cast(),
            4,
        );
        (IsIconic(window) != 0, GetWindowLongW(window, GWL_EXSTYLE))
    };
    let apart = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    !minimised && cloaked == 0 && u32::from_ne_bytes(style.to_ne_bytes()) & apart == 0
}

fn text(buffer: &[u16], length: i32) -> String {
    let length = usize::try_from(length).unwrap_or(0).min(buffer.len());
    String::from_utf16_lossy(&buffer[..length])
}

#[allow(unsafe_code)]
fn show(window: HWND) {
    // SAFETY: each takes the handle only, and does nothing for a window that
    // has closed.
    unsafe {
        if IsIconic(window) != 0 {
            ShowWindow(window, SW_RESTORE);
        }
        SetForegroundWindow(window);
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_isnt_there_isnt_found() {
        assert_eq!(bring_forward("No window has this title: 5b1f0a"), None);
        assert!(find(|_, class, _| class == "No such class").is_none());
        // Looks at each once and comes to an end.
        assert!(find(|_, _, _| false).is_none());
    }
}
