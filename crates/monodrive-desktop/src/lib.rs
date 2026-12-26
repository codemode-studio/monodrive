#![cfg(unix)]
#[cfg(target_os = "macos")]
mod app_icon;
mod bridge;
mod browse;
mod changes;
#[cfg(target_os = "linux")]
pub mod chooser;
mod clipboard_picture;
mod details;
mod drag;
mod edits;
mod feedback;
mod file_icons;
mod finder;
mod localsend;
mod markdown;
mod media;
mod notify;
mod onboarding;
mod palette_search;
mod platform;
mod quick_look;
mod servers;
mod service;
mod settings;
mod sharing;
mod sidebar;
mod storage;
mod syntax;
mod transport;
use monodrive_core::{mcp, ops};

#[unsafe(no_mangle)]
pub extern "C" fn monodrive_owner() -> i32 {
    ops::run_owner()
}

#[unsafe(no_mangle)]
pub extern "C" fn monodrive_mcp(profile: u8) -> i32 {
    let profile = match profile {
        0 => None,
        1 => Some(mcp::Profile::Core),
        2 => Some(mcp::Profile::All),
        _ => return 2,
    };
    monodrive_core::seed_dev_support();
    if let Err(error) = mcp::serve_stdio(profile) {
        eprintln!("monodrive mcp: {error}");
        return 1;
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn monodrive_version() {
    println!("Monodrive {}", monodrive_core::VERSION);
}

/// Sets the Linux UI font family from a UTF-8 byte slice.
///
/// # Safety
/// If `len > 0`, `bytes` must be valid for reads of `len` bytes for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn monodrive_set_font(bytes: *const u8, len: usize) {
    #[cfg(all(target_os = "linux", not(test)))]
    {
        unsafe extern "C" {
            fn monodrive_ui_font(family: *const std::ffi::c_char);
        }
        let family = if bytes.is_null() || len == 0 {
            ""
        } else {
            let slice = unsafe { std::slice::from_raw_parts(bytes, len) };
            match std::str::from_utf8(slice) {
                Ok(s) => s,
                Err(_) => return,
            }
        };
        if let Ok(name) = std::ffi::CString::new(family.replace('\0', "")) {
            unsafe { monodrive_ui_font(name.as_ptr()) };
        }
    }
    #[cfg(any(not(target_os = "linux"), test))]
    let _ = (bytes, len);
}
