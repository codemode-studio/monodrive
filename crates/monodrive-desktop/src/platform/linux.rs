//! Linux session D-Bus server: single-instance handoff (`OWN_NAME`),
//! `org.freedesktop.FileManager1`, and the `xdg-desktop-portal` FileChooser
//! backend registration. Also opens files, web pages and terminals.

use crate::chooser;
use monodrive_core::reveal::Asker;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use zbus::blocking::Connection;
use zbus::fdo::RequestNameFlags;

static BUS: OnceLock<Connection> = OnceLock::new();

/// Not Monodrive's own name: a launch hands itself to whichever copy holds
/// the name, so sharing it would open Blood's window for Monodrive.
const OWN_NAME: &str = if monodrive_core::DEV {
    "dev.donnes.Monodrive.Blood.Dev"
} else {
    "dev.donnes.Monodrive.Blood"
};
const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";
const LAUNCHES: &str = "dev.donnes.Monodrive";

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
            let flags = RequestNameFlags::ReplaceExisting | RequestNameFlags::AllowReplacement;
            if choosing {
                bus.request_name_with_flags(chooser::NAME, flags)
                    .map_err(|e| {
                        format!("couldn't claim {} on session D-Bus: {e}", chooser::NAME)
                    })?;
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

fn hand_off(bus: &Connection, folder: Option<&Path>) -> Result<(), String> {
    let token = activation_token();
    let sent = match folder {
        Some(folder) => {
            let abs = super::abs_path(folder)?;
            let uri = url::Url::from_file_path(&abs)
                .map(String::from)
                .map_err(|()| format!("{}: not an absolute file path", abs.display()))?;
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
    bus.call_method(
        Some(OWN_NAME),
        FILE_MANAGER_PATH,
        Some(LAUNCHES),
        "ClaimChooser",
        &(),
    )
    .map(|_| ())
    .map_err(|e| format!("the running Monodrive instance didn't answer: {e}"))
}

fn decode_uris(uris: &[String]) -> Vec<PathBuf> {
    uris.iter()
        .filter_map(|uri| url::Url::parse(uri).ok()?.to_file_path().ok())
        .collect()
}

/// Starts `command` with no terminal of ours, and reaps it when it exits. What it
/// opens may outlive this process.
fn start(command: &mut Command) -> io::Result<()> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Opens a web page in the default browser.
pub(crate) fn open_url(url: &str) -> Result<(), String> {
    hand_over(url.as_ref(), url)
}

/// Opens `path` with the default app for it.
pub(crate) fn open(path: &Path) -> Result<(), String> {
    let path = super::existing_path(path)?;
    hand_over(path.as_ref(), &path.display().to_string())
}

fn hand_over(what: &std::ffi::OsStr, shown: &str) -> Result<(), String> {
    match start(Command::new("xdg-open").arg(what)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            start(Command::new("gio").arg("open").arg(what))
                .map_err(|e| format!("{shown}: couldn't run xdg-open or gio: {e}"))
        }
        done => done.map_err(|e| format!("{shown}: couldn't run xdg-open: {e}")),
    }
}

/// Has the file manager show `path` selected, or opens its folder when none
/// answers.
pub(crate) fn reveal(path: &Path) -> Result<(), String> {
    let path = super::existing_entry(path)?;
    let uri = url::Url::from_file_path(&path)
        .map_err(|()| format!("{}: not an absolute file path", path.display()))?;
    let shown = Connection::session().and_then(|bus| {
        bus.call_method(
            Some(FILE_MANAGER),
            FILE_MANAGER_PATH,
            Some(FILE_MANAGER),
            "ShowItems",
            &(vec![String::from(uri)], activation_token()),
        )
    });
    match shown {
        Ok(_) => Ok(()),
        Err(_) => open(path.parent().unwrap_or(&path)),
    }
}

fn activation_token() -> String {
    std::env::var("XDG_ACTIVATION_TOKEN")
        .or_else(|_| std::env::var("DESKTOP_STARTUP_ID"))
        .unwrap_or_default()
}

/// Opens the terminal `chosen` at `folder`, or without one the desktop's own.
pub(crate) fn terminal(folder: &Path, chosen: Option<&str>) -> Result<(), String> {
    let folder = super::existing_dir(folder)?;
    if let Some(chosen) = chosen.filter(|chosen| !["", "system"].contains(chosen)) {
        return start(&mut at_folder(chosen, &folder))
            .map_err(|e| format!("{chosen} couldn't start: {e}"));
    }
    let named = std::env::var("TERMINAL").unwrap_or_default();
    let known = [
        "xdg-terminal-exec",
        &named,
        "ghostty",
        "alacritty",
        "kitty",
        "foot",
        "wezterm",
        "x-terminal-emulator",
    ];
    for program in known.into_iter().filter(|program| !program.is_empty()) {
        match start(&mut at_folder(program, &folder)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            started => return started.map_err(|e| format!("{program} couldn't start: {e}")),
        }
    }
    Err("No terminal emulator found (tried xdg-terminal-exec and common terminals).".into())
}

fn at_folder(program: &str, folder: &Path) -> Command {
    let mut command = Command::new(program);
    command.current_dir(folder);
    let mut joined = std::ffi::OsString::from("--working-directory=");
    joined.push(folder);
    match Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
    {
        Some("ghostty" | "foot") => command.arg(joined),
        Some("alacritty") => command.arg("--working-directory").arg(folder),
        Some("kitty") => command.arg("--directory").arg(folder),
        Some("wezterm") => command.args(["start", "--cwd"]).arg(folder),
        _ => &mut command,
    };
    command
}

/// Whether GTK's settings turn animations off.
pub(crate) fn reduce_motion() -> bool {
    let settings = std::env::home_dir()
        .and_then(|home| std::fs::read_to_string(home.join(".config/gtk-3.0/settings.ini")).ok());
    settings.is_some_and(|settings| {
        settings
            .lines()
            .filter_map(|line| {
                let value = line.strip_prefix("gtk-enable-animations")?.trim_start();
                Some(value.strip_prefix('=')?.trim())
            })
            .any(|value| ["0", "false", "False"].contains(&value))
    })
}

/// Starts `target`, or this app, once this process exits.
pub(crate) fn relaunch(target: Option<&Path>) -> Result<(), String> {
    let target = match target {
        Some(target) => target.to_path_buf(),
        None => monodrive_core::current_exe().map_err(|e| e.to_string())?,
    };
    let script = r#"while kill -0 "$1" 2>/dev/null; do sleep 0.1; done; exec "$2""#;
    let pid = std::process::id().to_string();
    start(
        Command::new("/bin/sh")
            .args(["-c", script, "monodrive-relaunch", &pid])
            .arg(target),
    )
    .map_err(|e| format!("couldn't relaunch Monodrive: {e}"))
}
