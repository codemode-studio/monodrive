#![cfg(unix)]
#[cfg(target_os = "macos")]
mod app_icon;
mod bridge;
mod browse;
#[cfg(target_os = "linux")]
mod chooser;
mod clipboard_picture;
mod details;
mod drag;
mod feedback;
mod file_icons;
#[cfg(target_os = "macos")]
mod finder;
mod notify;
mod onboarding;
mod platform;
mod quick_look;
mod service;
mod settings;
#[cfg(target_os = "macos")]
mod sharing;
mod storage;
mod syntax;
mod transport;

use monodrive_core::{mcp, ops};

/// `monodrive mcp`, with the core tools (1), all of them (2), or as Settings
/// says (0).
#[unsafe(no_mangle)]
pub extern "C" fn monodrive_mcp(tools: u8) -> i32 {
    let profile = match tools {
        1 => Some(mcp::Profile::Core),
        2 => Some(mcp::Profile::All),
        _ => None,
    };
    monodrive_core::survive_broken_pipes();
    monodrive_core::seed_dev_support();
    match mcp::serve_stdio(profile) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("monodrive mcp: {e}");
            1
        }
    }
}

/// `monodrive ops`. Blood's `main` leaves SIGPIPE as the system has it, which
/// would end the owner when a client or a server hangs up.
#[unsafe(no_mangle)]
pub extern "C" fn monodrive_owner() -> i32 {
    monodrive_core::survive_broken_pipes();
    ops::run_owner()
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
