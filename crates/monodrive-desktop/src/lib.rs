#![cfg(unix)]
mod agents;
mod archive;
mod browse;
mod changes;
#[cfg(target_os = "linux")]
pub mod chooser;
mod details;
mod drag;
mod feedback;
mod finder;
mod notify;
#[cfg(target_os = "linux")]
mod omarchy;
mod onboarding;
mod plans;
mod platform;
mod quick_look;
mod servers;
mod service;
mod settings;
mod sidebar;
mod storage;
mod transport;
mod updates;
mod usage;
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
