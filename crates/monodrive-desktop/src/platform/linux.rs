//! Linux platform integration: opening paths via `xdg-open` / `gio`, opening
//! terminals via `xdg-terminal-exec` (with `$TERMINAL` and known-emulator
//! fallbacks), revealing items via freedesktop `FileManager1.ShowItems`,
//! single-instance handoff over the session D-Bus, and the shared
//! `xdg-desktop-portal` FileChooser backend.

use crate::chooser;
use monodrive_core::reveal::Asker;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use zbus::blocking::Connection;
use zbus::fdo::RequestNameFlags;

static BUS: OnceLock<Connection> = OnceLock::new();

/// Matches `crates/monodrive/src/finder/linux.rs` so launches interoperate on
/// the same session bus names and object path.
const OWN_NAME: &str = if monodrive_core::DEV {
    "dev.donnes.Monodrive.Dev"
} else {
    "dev.donnes.Monodrive"
};
const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";
const LAUNCHES: &str = "dev.donnes.Monodrive";

const FALLBACK_TERMINALS: &[&str] = &[
    "ghostty",
    "alacritty",
    "kitty",
    "foot",
    "wezterm",
    "x-terminal-emulator",
];

type Handler = Arc<dyn Fn(Vec<PathBuf>, Asker) + Send + Sync>;

/// Keeps the session D-Bus connection alive while this process is the primary
/// instance. Dropping it releases `OWN_NAME` and any claimed portal name.
pub(crate) struct Instance {
    _bus: Connection,
}

struct FileManager {
    receive: Handler,
}

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl FileManager {
    fn show_folders(&self, uris: Vec<String>, _startup_id: &str) {
        (self.receive)(decode_uris(&uris), Asker::ShowInFinder);
    }

    fn show_items(&self, uris: Vec<String>, _startup_id: &str) {
        (self.receive)(decode_uris(&uris), Asker::ShowItems);
    }

    fn show_item_properties(&self, uris: Vec<String>, _startup_id: &str) {
        (self.receive)(decode_uris(&uris), Asker::Properties);
    }
}

struct Launches {
    receive: Handler,
}

#[zbus::interface(name = "dev.donnes.Monodrive")]
impl Launches {
    fn new_window(&self) {
        (self.receive)(Vec::new(), Asker::Launch);
    }

    /// Claims the FileChooser portal bus name on the running primary instance
    /// when D-Bus activates a second `--file-chooser` process, without opening
    /// a regular browser window.
    async fn claim_chooser(&self, #[zbus(connection)] bus: &zbus::Connection) {
        let flags = RequestNameFlags::ReplaceExisting | RequestNameFlags::AllowReplacement;
        let _ = bus.request_name_with_flags(chooser::NAME, flags).await;
    }
}

/// Claims Monodrive's session D-Bus name, or hands `folder` (or a new-window
/// request) off to the already-running instance and returns `Ok(None)`.
pub(crate) fn register(
    folder: Option<PathBuf>,
    receive: impl Fn(Vec<PathBuf>, Asker) + Send + Sync + 'static,
) -> Result<Option<Instance>, String> {
    register_with(folder, false, receive)
}

/// Registers a `--file-chooser` invocation on the session D-Bus.
///
/// If no instance is running, claims `OWN_NAME` and `chooser::NAME` while
/// serving `chooser::Portal` and returns `Ok(Some(Instance))` so the caller
/// can wait for portal dialogs without opening a regular browser window.
/// If an instance is already running, asks it to claim `chooser::NAME` (with
/// no regular window opened) and returns `Ok(None)` so this process can exit.
pub(crate) fn register_chooser(
    receive: impl Fn(Vec<PathBuf>, Asker) + Send + Sync + 'static,
) -> Result<Option<Instance>, String> {
    register_with(None, true, receive)
}

fn register_with(
    folder: Option<PathBuf>,
    choosing: bool,
    receive: impl Fn(Vec<PathBuf>, Asker) + Send + Sync + 'static,
) -> Result<Option<Instance>, String> {
    let receive: Handler = Arc::new(receive);
    let bus = zbus::blocking::connection::Builder::session()
        .and_then(|bus| {
            bus.serve_at(
                FILE_MANAGER_PATH,
                FileManager {
                    receive: Arc::clone(&receive),
                },
            )
        })
        .and_then(|bus| bus.serve_at(FILE_MANAGER_PATH, Launches { receive }))
        .and_then(|bus| bus.serve_at(chooser::PATH, chooser::Portal))
        .and_then(|bus| bus.build())
        .map_err(|e| format!("couldn't connect to session D-Bus: {e}"))?;

    let flags = RequestNameFlags::DoNotQueue.into();
    match bus.request_name_with_flags(OWN_NAME, flags) {
        Ok(_) => {
            let portal_flags =
                RequestNameFlags::ReplaceExisting | RequestNameFlags::AllowReplacement;
            let default = crate::finder::is_default();
            if choosing {
                bus.request_name_with_flags(chooser::NAME, portal_flags)
                    .map_err(|e| {
                        format!("couldn't claim {} on session D-Bus: {e}", chooser::NAME)
                    })?;
            } else if default {
                let _ = bus.request_name_with_flags(FILE_MANAGER, portal_flags);
                let _ = bus.request_name_with_flags(chooser::NAME, portal_flags);
            } else if !monodrive_core::DEV && chooser::registered() {
                let _ = bus.request_name_with_flags(chooser::NAME, portal_flags);
            }
            if !choosing && let Ok(exe) = monodrive_core::current_exe() {
                std::thread::spawn(move || chooser::reconcile(default, &exe));
            }
            let _ = BUS.set(bus.clone());
            Ok(Some(Instance { _bus: bus }))
        }
        Err(zbus::Error::NameTaken) => {
            if choosing {
                signal_chooser(&bus)?;
            } else {
                hand_off(&bus, folder.as_deref())?;
            }
            Ok(None)
        }
        Err(e) => Err(format!("couldn't claim {OWN_NAME} on session D-Bus: {e}")),
    }
}

/// Claims or releases `org.freedesktop.FileManager1` and the FileChooser
/// portal name on the running session D-Bus connection, and asks the bus to
/// reload activation files.
pub(crate) fn sync_file_browser_bus(on: bool) {
    let Some(bus) = BUS.get() else {
        return;
    };
    if on {
        let flags = RequestNameFlags::ReplaceExisting | RequestNameFlags::AllowReplacement;
        for name in [FILE_MANAGER, chooser::NAME] {
            let _ = bus.request_name_with_flags(name, flags);
        }
    } else {
        for name in [FILE_MANAGER, chooser::NAME] {
            if bus.release_name(name).unwrap_or(false) {
                continue;
            }
            if let Ok(proxy) = zbus::blocking::fdo::DBusProxy::new(bus) {
                let name = zbus::names::WellKnownName::from_static_str_unchecked(name);
                let _ = proxy.release_name(name);
            }
        }
    }
    if let Ok(proxy) = zbus::blocking::fdo::DBusProxy::new(bus) {
        let _ = proxy.reload_config();
    }
}

/// Opens a URL with `xdg-open` (falling back to `gio open`).
pub(crate) fn open_url(url: &str) -> Result<(), String> {
    match spawn_detached(Command::new("xdg-open").arg(url)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            spawn_detached(Command::new("gio").arg("open").arg(url))
                .map_err(|e| format!("{url}: couldn't run xdg-open or gio: {e}"))
        }
        Err(err) => Err(format!("{url}: couldn't run xdg-open: {err}")),
    }
}

/// Launches `target` (or the current executable) once this process exits so
/// the new copy claims the session D-Bus name cleanly.
pub(crate) fn relaunch(target: Option<&Path>) -> Result<(), String> {
    let exe = match target {
        Some(path) => path.to_path_buf(),
        None => monodrive_core::current_exe().map_err(|e| e.to_string())?,
    };
    let pid = std::process::id();
    let script = r#"while kill -0 "$1" 2>/dev/null; do sleep 0.1; done; exec "$2""#;
    spawn_detached(
        Command::new("/bin/sh")
            .args(["-c", script, "monodrive-relaunch", &pid.to_string()])
            .arg(&exe),
    )
    .map_err(|e| format!("couldn't relaunch Monodrive: {e}"))
}

/// Whether the user asked for reduced motion, read once at launch.
pub(crate) fn reduce_motion() -> bool {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return false;
    };
    let Ok(ini) = std::fs::read_to_string(home.join(".config/gtk-3.0/settings.ini")) else {
        return false;
    };
    ini.lines().any(|line| {
        line.strip_prefix("gtk-enable-animations")
            .and_then(|rest| rest.trim_start().strip_prefix('='))
            .is_some_and(|val| matches!(val.trim(), "0" | "false" | "False"))
    })
}

/// Opens `path` with the desktop's default handler (`xdg-open`, falling back
/// to `gio open`). Never invokes a shell and never blocks on the launched app.
pub(crate) fn open(path: &Path) -> Result<(), String> {
    let abs = super::existing_path(path)?;
    match spawn_detached(Command::new("xdg-open").arg(&abs)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            spawn_detached(Command::new("gio").arg("open").arg(&abs))
                .map_err(|e| format!("{}: couldn't run xdg-open or gio: {e}", abs.display()))
        }
        Err(err) => Err(format!("{}: couldn't run xdg-open: {err}", abs.display())),
    }
}

/// Opens a terminal window at `folder` using the configured `terminal`, or
/// `xdg-terminal-exec`, `$TERMINAL`, or the first installed known emulator.
pub(crate) fn terminal(folder: &Path, chosen: Option<&str>) -> Result<(), String> {
    let abs = super::existing_dir(folder)?;
    if let Some(id) = chosen.filter(|id| !id.is_empty() && *id != "system") {
        let mut command = terminal_command(OsStr::new(id), &abs);
        return spawn_detached(&mut command).map_err(|err| format!("{id} couldn't start: {err}"));
    }
    let env_term = std::env::var_os("TERMINAL").filter(|value| !value.is_empty());
    let mut candidates: Vec<OsString> = Vec::with_capacity(2 + FALLBACK_TERMINALS.len());
    candidates.push(OsString::from("xdg-terminal-exec"));
    if let Some(term) = env_term {
        candidates.push(term);
    }
    candidates.extend(FALLBACK_TERMINALS.iter().map(OsString::from));

    for program in candidates {
        let mut command = terminal_command(&program, &abs);
        match spawn_detached(&mut command) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(format!(
                    "{} couldn't start: {err}",
                    Path::new(&program).display()
                ));
            }
        }
    }
    Err("No terminal emulator found (tried xdg-terminal-exec and common terminals).".into())
}

/// Reveals `path` in the system file manager via `org.freedesktop.FileManager1.ShowItems`,
/// falling back to opening its containing folder.
pub(crate) fn reveal(path: &Path) -> Result<(), String> {
    let abs = super::existing_entry(path)?;
    if reveal_via_dbus(&abs).is_ok() {
        return Ok(());
    }
    let folder = abs.parent().unwrap_or(&abs);
    open(folder)
}

fn reveal_via_dbus(abs: &Path) -> Result<(), String> {
    let uri = file_uri(abs)?;
    let token = activation_token();
    let bus = Connection::session().map_err(|e| e.to_string())?;
    bus.call_method(
        Some(FILE_MANAGER),
        FILE_MANAGER_PATH,
        Some(FILE_MANAGER),
        "ShowItems",
        &(vec![uri], token.as_str()),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn hand_off(bus: &Connection, folder: Option<&Path>) -> Result<(), String> {
    let token = activation_token();
    let sent = match folder {
        Some(folder) => {
            let abs = super::abs_path(folder)?;
            let uri = file_uri(&abs)?;
            bus.call_method(
                Some(OWN_NAME),
                FILE_MANAGER_PATH,
                Some(FILE_MANAGER),
                "ShowFolders",
                &(vec![uri], token.as_str()),
            )
        }
        None => bus.call_method(
            Some(OWN_NAME),
            FILE_MANAGER_PATH,
            Some(LAUNCHES),
            "NewWindow",
            &(),
        ),
    };
    sent.map(|_| ())
        .map_err(|e| format!("the running Monodrive instance didn't answer: {e}"))
}

fn signal_chooser(bus: &Connection) -> Result<(), String> {
    match bus.call_method(
        Some(OWN_NAME),
        FILE_MANAGER_PATH,
        Some(LAUNCHES),
        "ClaimChooser",
        &(),
    ) {
        Ok(_) => Ok(()),
        // Another build (e.g. GPUI) may own OWN_NAME without ClaimChooser.
        Err(zbus::Error::MethodError(name, ..))
            if name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod" =>
        {
            Ok(())
        }
        Err(e) => Err(format!("the running Monodrive instance didn't answer: {e}")),
    }
}

pub(super) fn terminal_command(program: &OsStr, folder: &Path) -> Command {
    let mut command = Command::new(program);
    let base = Path::new(program)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default();
    match base {
        "ghostty" | "foot" => {
            let mut flag = OsString::from("--working-directory=");
            flag.push(folder.as_os_str());
            command.arg(flag);
        }
        "alacritty" => {
            command.arg("--working-directory").arg(folder);
        }
        "kitty" => {
            command.arg("--directory").arg(folder);
        }
        "wezterm" => {
            command.args(["start", "--cwd"]).arg(folder);
        }
        _ => {}
    }
    command.current_dir(folder);
    command
}

fn spawn_detached(command: &mut Command) -> io::Result<()> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Reap in the background so detached apps never linger as zombies.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn activation_token() -> String {
    std::env::var("XDG_ACTIVATION_TOKEN")
        .or_else(|_| std::env::var("DESKTOP_STARTUP_ID"))
        .unwrap_or_default()
}

pub(super) fn file_uri(abs: &Path) -> Result<String, String> {
    url::Url::from_file_path(abs)
        .map(String::from)
        .map_err(|()| format!("{}: not an absolute file path", abs.display()))
}

pub(super) fn path_of(uri: &str) -> Option<PathBuf> {
    url::Url::parse(uri).ok()?.to_file_path().ok()
}

pub(super) fn decode_uris(uris: &[String]) -> Vec<PathBuf> {
    uris.iter().filter_map(|uri| path_of(uri)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_roundtrip_paths_with_spaces_and_special_chars() {
        let path = PathBuf::from("/tmp/my folder/a&b;c$(rm -rf).txt");
        let uri = file_uri(&path).unwrap();
        assert!(uri.starts_with("file:///"), "{uri}");
        assert_eq!(path_of(&uri), Some(path.clone()));
        assert_eq!(
            decode_uris(&[uri, "https://example.com".into(), "not a uri".into()]),
            vec![path]
        );
        assert!(file_uri(Path::new("relative/path")).is_err());
    }

    #[test]
    fn terminal_command_passes_folder_verbatim_without_shell() {
        let tricky = Path::new("/tmp/a b; $(touch pwn) 'quoted'");
        let ghostty = terminal_command(OsStr::new("/usr/bin/ghostty"), tricky);
        let args: Vec<_> = ghostty.get_args().collect();
        assert_eq!(
            args,
            vec![OsStr::new(
                "--working-directory=/tmp/a b; $(touch pwn) 'quoted'"
            )]
        );
        assert_eq!(ghostty.get_current_dir(), Some(tricky));

        let wez = terminal_command(OsStr::new("wezterm"), tricky);
        let wez_args: Vec<_> = wez.get_args().collect();
        assert_eq!(
            wez_args,
            vec![OsStr::new("start"), OsStr::new("--cwd"), tricky.as_os_str()]
        );

        let xdg = terminal_command(OsStr::new("xdg-terminal-exec"), tricky);
        assert_eq!(xdg.get_args().count(), 0);
        assert_eq!(xdg.get_current_dir(), Some(tricky));
    }
}
