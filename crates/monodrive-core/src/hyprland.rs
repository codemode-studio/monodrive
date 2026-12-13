//! What Monodrive asks of Hyprland over its IPC socket, when it runs there.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// Whether Monodrive runs inside Hyprland.
pub fn running() -> bool {
    socket(".socket.sock").is_some_and(|socket| socket.exists())
}

/// Has Hyprland float the windows of `class` as they map, centered at the
/// size they ask for, or withdraws that so its other rules place them.
/// Hyprland forgets a rule added this way when its config reloads, so send
/// this before each window opens.
pub fn float_windows(class: &str, float: bool) -> Result<(), String> {
    let rule = if float {
        format!(
            r#"{{ name = "{class}", match = {{ class = "^({class})$" }}, float = true, center = true }}"#
        )
    } else {
        format!(r#"{{ name = "{class}", enabled = false }}"#)
    };
    match request(&format!("eval hl.window_rule({rule})"))?.as_str() {
        "ok" => Ok(()),
        error => Err(error.to_owned()),
    }
}

/// Hyprland's reply to `message`, as it words it.
pub(crate) fn request(message: &str) -> Result<String, String> {
    let path = socket(".socket.sock").ok_or("Not running in Hyprland")?;
    let mut socket = UnixStream::connect(path).map_err(|e| e.to_string())?;
    socket
        .set_read_timeout(Some(Duration::from_secs(1)))
        .map_err(|e| e.to_string())?;
    socket
        .write_all(message.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut reply = String::new();
    socket
        .read_to_string(&mut reply)
        .map_err(|e| e.to_string())?;
    Ok(reply)
}

pub(crate) fn socket(name: &str) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let instance = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    Some(
        PathBuf::from(runtime)
            .join("hypr")
            .join(instance)
            .join(name),
    )
}
