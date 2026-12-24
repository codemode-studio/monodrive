//! settings.json, which both desktops share, plus Settings sheet actions,
//! sidebar art and background rendering.

use crate::agents::{self, McpTool};
use crate::details::Picture;
use image::{ImageReader, RgbaImage, imageops};
use monodrive_core::{disk, support_dir, updates::Channel, usage, volumes};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Cursor},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

#[derive(Default, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct Settings(pub(crate) serde_json::Map<String, serde_json::Value>);

#[derive(Debug, Clone, Serialize)]
pub(crate) struct TerminalOption {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DefaultBrowserStatus {
    pub(crate) available: bool,
    pub(crate) group: &'static str,
    pub(crate) active: bool,
    pub(crate) enabled: bool,
    pub(crate) summary: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct SettingsMeta {
    pub(crate) version: &'static str,
    pub(crate) terminals: Vec<TerminalOption>,
    pub(crate) tiling: bool,
    pub(crate) default_browser: DefaultBrowserStatus,
    pub(crate) mcp_command: String,
    pub(crate) mcp_tools: Vec<McpTool>,
    pub(crate) app_icon_bundled: Option<&'static str>,
    pub(crate) usage_available: bool,
}

#[derive(Deserialize)]
pub(crate) enum SettingsTask {
    Meta {
        terminal: Option<String>,
    },
    SetDefaultBrowser {
        on: bool,
    },
    ApplyPlacement {
        placement: String,
    },
    OpenSystemNotifications,
    ChooseBackground,
    ChooseLocalSendFolder,
    SidebarArt {
        icon: String,
        light: bool,
        width: u32,
        height: u32,
    },
    BackgroundImage {
        path: PathBuf,
        effect: String,
        width: u32,
        height: u32,
        opacity: u32,
        empty: bool,
    },
    AgentIcon {
        icon: String,
        rgb: u32,
        size: u32,
    },
    AppIconPreview {
        icon: String,
        size: u32,
    },
    UsageOpen {
        id: String,
    },
    NewUsageId,
}

#[derive(Serialize)]
pub(crate) enum SettingsEvent {
    Meta { meta: SettingsMeta },
    DefaultBrowser { status: DefaultBrowserStatus },
    BackgroundChosen { path: PathBuf },
    LocalSendFolderChosen { path: PathBuf },
    UsageId { id: String },
}

impl SettingsTask {
    pub(crate) fn is_picture(&self) -> bool {
        matches!(
            self,
            Self::SidebarArt { .. }
                | Self::BackgroundImage { .. }
                | Self::AgentIcon { .. }
                | Self::AppIconPreview { .. }
        )
    }
}

pub(crate) fn run(task: SettingsTask) -> Result<crate::service::Event, String> {
    use crate::service::Event;
    match task {
        SettingsTask::Meta { terminal } => Ok(Event::SettingsOp {
            ev: SettingsEvent::Meta {
                meta: meta(terminal.as_deref()),
            },
        }),
        SettingsTask::SetDefaultBrowser { on } => Ok(Event::SettingsOp {
            ev: SettingsEvent::DefaultBrowser {
                status: set_default_browser(on),
            },
        }),
        SettingsTask::ApplyPlacement { placement } => {
            apply_placement(&placement);
            Ok(Event::Done)
        }
        SettingsTask::OpenSystemNotifications => {
            open_system_notifications()?;
            Ok(Event::Done)
        }
        SettingsTask::ChooseBackground => match choose_file("Choose Background", false)? {
            Some(source) => {
                let dir = file("backgrounds")?;
                let path = import_image(&source, &dir)?;
                Ok(Event::SettingsOp {
                    ev: SettingsEvent::BackgroundChosen { path },
                })
            }
            None => Ok(Event::Done),
        },
        SettingsTask::ChooseLocalSendFolder => match choose_file("Choose Folder", true)? {
            Some(path) => Ok(Event::SettingsOp {
                ev: SettingsEvent::LocalSendFolderChosen { path },
            }),
            None => Ok(Event::Done),
        },
        SettingsTask::SidebarArt {
            icon,
            light,
            width,
            height,
        } => Ok(Event::Picture(render_sidebar_art(
            &icon, light, width, height,
        ))),
        SettingsTask::BackgroundImage {
            path,
            effect,
            width,
            height,
            opacity,
            empty,
        } => Ok(Event::Picture(render_background(
            &path, &effect, width, height, opacity, empty,
        ))),
        SettingsTask::AgentIcon { icon, rgb, size } => {
            Ok(Event::Picture(agents::render_icon(&icon, rgb, size)))
        }
        SettingsTask::AppIconPreview { icon, size } => {
            Ok(Event::Picture(render_app_icon(&icon, size)))
        }
        SettingsTask::UsageOpen { id } => {
            let _ = usage::send(&id, "app_opened");
            Ok(Event::Done)
        }
        SettingsTask::NewUsageId => Ok(Event::SettingsOp {
            ev: SettingsEvent::UsageId {
                id: usage::new_id(),
            },
        }),
    }
}

fn file(name: &str) -> Result<PathBuf, String> {
    Ok(support_dir()
        .ok_or("Couldn’t locate the Monodrive support folder.")?
        .join(name))
}

fn read(path: &Path) -> Result<Settings, String> {
    match fs::read(path) {
        Ok(json) => {
            serde_json::from_slice(&json).map_err(|err| format!("{}: {err}", path.display()))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e.to_string()),
    }
}

fn write(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    disk::replace_file(path, data).map_err(|err| err.to_string())
}

pub(crate) fn load() -> Result<Settings, String> {
    let mut settings = read(&file("settings.json")?)?;
    to_blood_hidden_drives(&mut settings);
    Ok(settings)
}

pub(crate) fn save(mut settings: Settings) -> Result<(), String> {
    to_gpui_hidden_drives(&mut settings);
    // Keep GPUI's non-optional fields valid if Blood left them unset.
    for key in ["hue", "saturation", "dark_lightness", "terminal"] {
        if settings.0.get(key).is_some_and(serde_json::Value::is_null) {
            settings.0.remove(key);
        }
    }
    let path = file("settings.json")?;
    let mut saved = read(&path)?;
    saved.0.extend(settings.0);
    write(
        &path,
        &serde_json::to_vec_pretty(&saved).map_err(|err| err.to_string())?,
    )
}

pub(crate) fn session() -> Option<String> {
    fs::read_to_string(file("blood-windows.json").ok()?).ok()
}

pub(crate) fn remember(windows: &str) -> Result<(), String> {
    write(&file("blood-windows.json")?, windows.as_bytes())
}

/// Canonical string form of a volume/location drive key for Blood.
pub(crate) fn drive_key_of_volume(v: &volumes::Volume) -> String {
    match &v.id {
        Some(volumes::VolumeId::Uuid(id)) if !v.startup => format!("uuid:{id}"),
        Some(volumes::VolumeId::Url(url)) if !v.startup => format!("url:{url}"),
        _ => format!("path:{}", v.mount.display()),
    }
}

pub(crate) fn drive_key_of_path(path: &Path) -> String {
    format!("path:{}", path.display())
}

fn to_blood_hidden_drives(settings: &mut Settings) {
    let Some(serde_json::Value::Array(items)) = settings.0.get_mut("hidden_drives") else {
        return;
    };
    for item in items.iter_mut() {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        let Some(drive) = obj.get("drive") else {
            continue;
        };
        if drive.is_string() {
            continue;
        }
        let encoded = if let Some(path) = drive.get("path").and_then(|v| v.as_str()) {
            format!("path:{path}")
        } else if let Some(vol) = drive.get("volume") {
            if let Some(uuid) = vol.get("uuid").and_then(|v| v.as_str()) {
                format!("uuid:{uuid}")
            } else if let Some(url) = vol.get("url").and_then(|v| v.as_str()) {
                format!("url:{url}")
            } else {
                continue;
            }
        } else {
            continue;
        };
        obj.insert("drive".into(), serde_json::Value::String(encoded));
    }
}

fn to_gpui_hidden_drives(settings: &mut Settings) {
    let Some(serde_json::Value::Array(items)) = settings.0.get_mut("hidden_drives") else {
        return;
    };
    for item in items.iter_mut() {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        let Some(encoded) = obj.get("drive").and_then(|v| v.as_str()) else {
            continue;
        };
        let value = if let Some(uuid) = encoded.strip_prefix("uuid:") {
            serde_json::json!({ "volume": { "uuid": uuid } })
        } else if let Some(url) = encoded.strip_prefix("url:") {
            serde_json::json!({ "volume": { "url": url } })
        } else if let Some(path) = encoded.strip_prefix("path:") {
            serde_json::json!({ "path": path })
        } else {
            serde_json::json!({ "path": encoded })
        };
        obj.insert("drive".into(), value);
    }
}

fn bundled_icon() -> Option<&'static str> {
    if monodrive_core::VERSION.contains("-blood") {
        Some("blood")
    } else if monodrive_core::DEV {
        None
    } else if Channel::default() == Channel::Nightly {
        Some("nightly")
    } else {
        Some("classic")
    }
}

fn meta(selected_terminal: Option<&str>) -> SettingsMeta {
    SettingsMeta {
        version: monodrive_core::VERSION,
        terminals: installed_terminals(selected_terminal),
        tiling: tiling(),
        default_browser: default_browser_status(),
        mcp_command: agents::mcp_command(),
        mcp_tools: agents::mcp_tools(),
        app_icon_bundled: bundled_icon(),
        usage_available: usage::AVAILABLE,
    }
}

#[cfg(target_os = "linux")]
const TERMINALS: &[(&str, &str, &str)] = &[
    ("system", "Default Terminal", ""),
    ("ghostty", "Ghostty", "com.mitchellh.ghostty.desktop"),
    ("alacritty", "Alacritty", "Alacritty.desktop"),
    ("kitty", "kitty", "kitty.desktop"),
    ("foot", "foot", "foot.desktop"),
    ("wezterm", "WezTerm", "org.wezfurlong.wezterm.desktop"),
];

#[cfg(target_os = "macos")]
const TERMINALS: &[(&str, &str, &str)] = &[
    ("terminal", "Terminal", "com.apple.Terminal"),
    ("iterm", "iTerm", "com.googlecode.iterm2"),
    ("ghostty", "Ghostty", "com.mitchellh.ghostty"),
    ("warp", "Warp", "dev.warp.Warp-Stable"),
];

fn installed_terminals(selected: Option<&str>) -> Vec<TerminalOption> {
    let default_id = TERMINALS[0].0;
    let chosen = selected.unwrap_or(default_id);
    TERMINALS
        .iter()
        .filter(|&&(id, _, bundle_id)| {
            id == default_id
                || id == chosen
                || (!bundle_id.is_empty()
                    && monodrive_core::apps::with_bundle_id(bundle_id).is_some())
        })
        .map(|&(id, name, _)| TerminalOption { id, name })
        .collect()
}

#[cfg(target_os = "linux")]
fn tiling() -> bool {
    monodrive_core::hyprland::takes_window_rules()
}

#[cfg(not(target_os = "linux"))]
fn tiling() -> bool {
    false
}

#[cfg(target_os = "linux")]
fn apply_placement(placement: &str) {
    if !tiling() {
        return;
    }
    let float = placement == "floating";
    if let Err(error) = monodrive_core::hyprland::float_windows("monodrive", float) {
        eprintln!("monodrive: Hyprland didn't take the window rule: {error}");
    }
}

#[cfg(not(target_os = "linux"))]
fn apply_placement(_placement: &str) {}

fn open_system_notifications() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/usr/bin/open")
            .arg("x-apple.systempreferences:com.apple.Notifications-Settings.extension")
            .status()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

// --- Default file browser / Finder integration ---

#[cfg(target_os = "linux")]
mod browser_default {
    use super::DefaultBrowserStatus;
    use crate::chooser;
    use monodrive_core::apps;
    use std::path::{Path, PathBuf};

    const DESKTOP_ID: &str = "monodrive.desktop";
    const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
    const GROUP: &str = "File Browser";
    const OFFER: &str = "Folders other apps open, open here.";

    fn desktop_entry() -> Option<apps::App> {
        apps::with_bundle_id(DESKTOP_ID)
            .or_else(|| monodrive_core::appimage().and_then(|_| apps::with_wm_class("monodrive")))
    }

    fn is_ours(app: &apps::App) -> bool {
        if monodrive_core::DEV {
            return false;
        }
        let Some(id) = app.bundle_id.as_deref() else {
            return false;
        };
        id == DESKTOP_ID
            || (monodrive_core::appimage().is_some()
                && desktop_entry().and_then(|ours| ours.bundle_id).as_deref() == Some(id))
    }

    pub(super) fn status(failed: Option<String>) -> DefaultBrowserStatus {
        let home = monodrive_core::expand_home("~");
        let default_app = apps::default_for(&home);
        let active = default_app.as_ref().is_some_and(is_ours);
        let other = default_app
            .as_ref()
            .filter(|app| !is_ours(app))
            .map(|app| app.name.clone());
        let dialogs = if active {
            chooser::registered()
        } else {
            chooser::reachable()
        };
        let blocked = if active {
            None
        } else if monodrive_core::DEV {
            Some("Only Monodrive installed from a release can open your folders.")
        } else if desktop_entry().is_none() {
            Some("Install Monodrive's desktop entry to open your folders here.")
        } else {
            None
        };
        let summary = if let Some(why) = failed {
            why
        } else if let Some(why) = blocked {
            why.to_string()
        } else if let Some(name) = other {
            if dialogs {
                format!("Other apps open folders and choose files here instead of {name}.")
            } else {
                format!("Folders other apps open, open here instead of {name}.")
            }
        } else if dialogs {
            "Other apps open folders and choose files here.".to_string()
        } else {
            OFFER.to_string()
        };
        DefaultBrowserStatus {
            available: true,
            group: GROUP,
            active,
            enabled: blocked.is_none(),
            summary,
        }
    }

    fn before_path() -> Option<PathBuf> {
        Some(monodrive_core::support_dir()?.join("file-browser-before"))
    }

    fn activation_file() -> Option<PathBuf> {
        Some(
            monodrive_core::data_home()?
                .join("dbus-1/services/org.freedesktop.FileManager1.service"),
        )
    }

    fn service_for(exe: &Path) -> String {
        let exec = exe.to_string_lossy();
        let exec = if exec.contains(' ') {
            format!("\"{exec}\"")
        } else {
            exec.into_owned()
        };
        format!("[D-BUS Service]\nName={FILE_MANAGER}\nExec={exec}\n")
    }

    fn ours(file: &Path, exe: &Path) -> bool {
        std::fs::symlink_metadata(file).is_ok_and(|meta| meta.is_file())
            && std::fs::read_to_string(file).is_ok_and(|service| service == service_for(exe))
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the activation file Monodrive wrote, never the user's"
    )]
    fn forget(file: &Path) -> Result<(), String> {
        std::fs::remove_file(file).map_err(|e| format!("{}: {e}", file.display()))
    }

    fn answer_show_in_folder(on: bool) -> Result<(), String> {
        let file = activation_file().ok_or("HOME isn't set.")?;
        let exe = monodrive_core::current_exe().map_err(|e| e.to_string())?;
        let aside = file.with_extension("service.before-monodrive");
        if on {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            if std::fs::symlink_metadata(&file).is_ok() && !ours(&file, &exe) {
                if std::fs::symlink_metadata(&aside).is_ok() {
                    return Err(format!(
                        "{} is already set aside. Move it before switching this on.",
                        aside.display()
                    ));
                }
                monodrive_core::disk::rename_new(&file, &aside)
                    .map_err(|e| format!("{}: {e}", file.display()))?;
            }
            std::fs::write(&file, service_for(&exe))
                .map_err(|e| format!("{}: {e}", file.display()))?;
        } else if ours(&file, &exe) {
            forget(&file)?;
            if std::fs::symlink_metadata(&aside).is_ok() {
                monodrive_core::disk::rename_new(&aside, &file)
                    .map_err(|e| format!("{}: {e}", aside.display()))?;
            }
        }
        Ok(())
    }

    pub(super) fn set(on: bool) -> DefaultBrowserStatus {
        let now = status(None);
        let home = monodrive_core::expand_home("~");
        let mut failed = None;
        if on && !now.active && now.enabled {
            if let Some(before) = apps::default_for(&home).filter(|app| !is_ours(app))
                && let Some(id) = before.bundle_id
                && id != DESKTOP_ID
                && let Some(path) = before_path()
            {
                let _ = std::fs::write(path, id);
            }
            let res = desktop_entry()
                .ok_or_else(|| "Monodrive's desktop entry isn't installed.".to_string())
                .and_then(|app| apps::make_default(&app.path, &home))
                .and_then(|()| answer_show_in_folder(true))
                .and_then(|()| {
                    if chooser::reachable() {
                        let exe = monodrive_core::current_exe().map_err(|e| e.to_string())?;
                        if chooser::answer_dialogs(true, &exe)? {
                            chooser::restart_portal();
                        }
                    }
                    Ok(())
                });
            failed = res.err();
        } else if !on && now.active {
            let remembered = before_path()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let back = remembered
                .and_then(|id| apps::with_bundle_id(&id))
                .or_else(|| apps::can_open(&home).into_iter().find(|app| !is_ours(app)));
            if let Some(app) = back {
                let res = apps::make_default(&app.path, &home)
                    .and_then(|()| answer_show_in_folder(false))
                    .and_then(|()| {
                        let exe = monodrive_core::current_exe().map_err(|e| e.to_string())?;
                        if chooser::answer_dialogs(false, &exe)? {
                            chooser::restart_portal();
                        }
                        Ok(())
                    });
                failed = res.err();
            }
        }
        status(failed)
    }
}

#[cfg(target_os = "macos")]
mod browser_default {
    use super::DefaultBrowserStatus;

    const GROUP: &str = "Finder";

    pub(super) fn status(failed: Option<String>) -> DefaultBrowserStatus {
        let out = std::process::Command::new("/usr/bin/defaults")
            .args(["read", "-g", "NSFileViewer"])
            .output()
            .ok();
        let current = out
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty());
        let active = current
            .as_deref()
            .is_some_and(|id| !monodrive_core::DEV && id.starts_with("dev.donnes.monodrive"));
        let blocked = if active {
            None
        } else if monodrive_core::DEV {
            Some("Only Monodrive installed from a release can open other apps' Show in Finder.")
        } else {
            None
        };
        let summary = if let Some(why) = failed {
            why
        } else if let Some(why) = blocked {
            why.to_string()
        } else if active {
            "Other apps' Show in Finder opens here.".to_string()
        } else {
            "Other apps' Show in Finder opens here instead of Finder.".to_string()
        };
        DefaultBrowserStatus {
            available: true,
            group: GROUP,
            active,
            enabled: blocked.is_none(),
            summary,
        }
    }

    pub(super) fn set(on: bool) -> DefaultBrowserStatus {
        let now = status(None);
        let mut failed = None;
        if on && !now.active && now.enabled {
            let res = std::process::Command::new("/usr/bin/defaults")
                .args([
                    "write",
                    "-g",
                    "NSFileViewer",
                    "-string",
                    "dev.donnes.monodrive",
                ])
                .status()
                .map_err(|e| e.to_string())
                .and_then(|s| {
                    s.success()
                        .then_some(())
                        .ok_or_else(|| "Couldn't update NSFileViewer.".into())
                });
            failed = res.err();
        } else if !on && now.active {
            let res = std::process::Command::new("/usr/bin/defaults")
                .args(["delete", "-g", "NSFileViewer"])
                .status()
                .map_err(|e| e.to_string())
                .and_then(|s| {
                    s.success()
                        .then_some(())
                        .ok_or_else(|| "Couldn't reset NSFileViewer.".into())
                });
            failed = res.err();
        }
        status(failed)
    }
}

fn default_browser_status() -> DefaultBrowserStatus {
    browser_default::status(None)
}

fn set_default_browser(on: bool) -> DefaultBrowserStatus {
    browser_default::set(on)
}

// --- Native file/folder chooser for Settings (background image & LocalSend folder) ---

#[cfg(target_os = "linux")]
fn choose_file(title: &str, directory: bool) -> Result<Option<PathBuf>, String> {
    use std::collections::HashMap;
    use zbus::blocking::{Connection, MessageIterator};
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    let bus = Connection::session()
        .map_err(|e| format!("Couldn't reach the desktop file chooser: {e}"))?;
    let unique = bus
        .unique_name()
        .map(|n| n.as_str().trim_start_matches(':').replace('.', "_"))
        .unwrap_or_else(|| "monodrive".into());
    let token = format!(
        "monodrive_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let expected_path = format!("/org/freedesktop/portal/desktop/request/{unique}/{token}");
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.portal.Request")
        .map_err(|e| e.to_string())?
        .member("Response")
        .map_err(|e| e.to_string())?
        .path(expected_path.as_str())
        .map_err(|e| e.to_string())?
        .build();
    let mut signals = MessageIterator::for_match_rule(rule, &bus, Some(4))
        .map_err(|e| format!("Couldn't listen for file chooser reply: {e}"))?;

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("directory", Value::from(directory));
    options.insert("multiple", Value::from(false));
    options.insert("accept_label", Value::from("Choose"));

    let reply = bus
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.FileChooser"),
            "OpenFile",
            &("", title, options),
        )
        .map_err(|e| format!("Couldn't open the file chooser: {e}"))?;
    let _handle: OwnedObjectPath = reply.body().deserialize().map_err(|e| e.to_string())?;

    let Some(msg) = signals.next() else {
        return Ok(None);
    };
    let msg = msg.map_err(|e| e.to_string())?;
    let (code, results): (u32, HashMap<String, OwnedValue>) =
        msg.body().deserialize().map_err(|e| e.to_string())?;
    if code != 0 {
        return Ok(None);
    }
    let Some(uris) = results.get("uris") else {
        return Ok(None);
    };
    let uris: Vec<String> = uris
        .try_clone()
        .and_then(TryInto::try_into)
        .unwrap_or_default();
    Ok(uris
        .into_iter()
        .find_map(|uri| url::Url::parse(&uri).ok()?.to_file_path().ok()))
}

#[cfg(target_os = "macos")]
fn choose_file(title: &str, directory: bool) -> Result<Option<PathBuf>, String> {
    let prompt = title.replace('"', "");
    let script = if directory {
        format!(r#"POSIX path of (choose folder with prompt "{prompt}")"#)
    } else {
        format!(r#"POSIX path of (choose file with prompt "{prompt}")"#)
    };
    let out = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Ok(None);
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok((!path.is_empty()).then(|| PathBuf::from(path)))
}

// --- SVG & Sidebar Art rendering ---

pub(crate) fn render_svg(svg: &[u8], width: u32, height: u32) -> Option<Picture> {
    let width = width.clamp(1, 2048);
    let height = height.clamp(1, 2048);
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(svg, &opt).ok()?;
    let size = tree.size();
    if size.width() <= 0.0 || size.height() <= 0.0 {
        return None;
    }
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)?;
    let sx = width as f32 / size.width();
    let sy = height as f32 / size.height();
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(sx, sy),
        &mut pixmap.as_mut(),
    );
    let mut rgba = pixmap.take();
    // tiny-skia outputs premultiplied RGBA; Blood uploads straight-alpha RGBA.
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *pixel;
        *pixel = match a {
            0 => [0, 0, 0, 0],
            255 => [r, g, b, 255],
            a => {
                let alpha = u16::from(a);
                let straight = |c: u8| {
                    u8::try_from((u16::from(c) * 255 + alpha / 2) / alpha).unwrap_or(u8::MAX)
                };
                [straight(r), straight(g), straight(b), a]
            }
        };
    }
    Some(Picture {
        width,
        height,
        rgba,
    })
}

fn sidebar_svg(icon: &str, light: bool) -> Option<&'static [u8]> {
    Some(match (icon, light) {
        ("blood", false) => include_bytes!("../../../assets/sidebars/blood-dark.svg"),
        ("blood", true) => include_bytes!("../../../assets/sidebars/blood-light.svg"),
        ("nightly", false) => include_bytes!("../../../assets/sidebars/nightly-dark.svg"),
        ("nightly", true) => include_bytes!("../../../assets/sidebars/nightly-light.svg"),
        ("daylight", false) => include_bytes!("../../../assets/sidebars/daylight-dark.svg"),
        ("daylight", true) => include_bytes!("../../../assets/sidebars/daylight-light.svg"),
        ("aurora", false) => include_bytes!("../../../assets/sidebars/aurora-dark.svg"),
        ("aurora", true) => include_bytes!("../../../assets/sidebars/aurora-light.svg"),
        ("liftoff", false) => include_bytes!("../../../assets/sidebars/liftoff-dark.svg"),
        ("liftoff", true) => include_bytes!("../../../assets/sidebars/liftoff-light.svg"),
        _ => return None,
    })
}

pub(crate) fn render_sidebar_art(
    icon: &str,
    light: bool,
    width: u32,
    height: u32,
) -> Option<Picture> {
    let svg = sidebar_svg(icon, light)?;
    render_svg(svg, width, height)
}

fn app_icon_png(icon: &str) -> Option<&'static [u8]> {
    Some(match icon {
        "classic" => include_bytes!("../../../assets/app-icons/classic.png"),
        "blood" => include_bytes!("../../../assets/app-icons/blood.png"),
        "nightly" => include_bytes!("../../../assets/app-icons/nightly.png"),
        "daylight" => include_bytes!("../../../assets/app-icons/daylight.png"),
        "aurora" => include_bytes!("../../../assets/app-icons/aurora.png"),
        "liftoff" => include_bytes!("../../../assets/app-icons/liftoff.png"),
        _ => return None,
    })
}

pub(crate) fn render_app_icon(icon: &str, size: u32) -> Option<Picture> {
    let size = size.clamp(1, 512);
    let png = app_icon_png(icon)?;
    let decoded = image::load_from_memory(png).ok()?.into_rgba8();
    let resized = imageops::resize(&decoded, size, size, imageops::FilterType::Triangle);
    Some(Picture {
        width: resized.width(),
        height: resized.height(),
        rgba: resized.into_raw(),
    })
}

// --- Background image import, effects & faded rendering (ported from GPUI background.rs) ---

struct CachedBackground {
    path: PathBuf,
    effect: String,
    pixels: RgbaImage,
}

static BG_CACHE: LazyLock<Mutex<Option<CachedBackground>>> = LazyLock::new(|| Mutex::new(None));

fn read_image(path: &Path) -> Result<RgbaImage, String> {
    let metadata = fs::metadata(path).map_err(|e| format!("Can't read the image: {e}"))?;
    if metadata.len() > 30 * 1024 * 1024 {
        return Err("Choose an image smaller than 30 MB.".into());
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|_| "Choose a PNG, JPEG, GIF, WebP or BMP image.".to_owned())?;
    Ok(if image.width() > 2048 || image.height() > 2048 {
        image.thumbnail(2048, 2048)
    } else {
        image
    }
    .into_rgba8())
}

pub(crate) fn import_image(source: &Path, directory: &Path) -> Result<PathBuf, String> {
    let image = read_image(source)?;
    fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let mut hash = DefaultHasher::new();
    image.dimensions().hash(&mut hash);
    image.as_raw().hash(&mut hash);
    let path = directory.join(format!("background-{:016x}.png", hash.finish()));
    if !path.exists() {
        image
            .save(&path)
            .map_err(|e| format!("Can't save the image: {e}"))?;
    }
    Ok(path)
}

fn apply_effect(source: RgbaImage, effect: &str) -> RgbaImage {
    if !matches!(effect, "dither" | "ascii" | "halftone" | "scanlines") {
        return source;
    }
    const BAYER: [[f32; 4]; 4] = [
        [0., 8., 2., 10.],
        [12., 4., 14., 6.],
        [3., 11., 1., 9.],
        [15., 7., 13., 5.],
    ];
    const GLYPHS: [[u8; 7]; 10] = [
        [0, 0, 0, 0, 0, 0, 0],
        [0, 0, 0, 0, 0, 4, 0],
        [0, 4, 0, 0, 4, 0, 0],
        [0, 0, 0, 14, 0, 0, 0],
        [0, 0, 14, 0, 14, 0, 0],
        [0, 4, 4, 31, 4, 4, 0],
        [0, 21, 14, 31, 14, 21, 0],
        [10, 10, 31, 10, 31, 10, 10],
        [17, 2, 4, 4, 8, 16, 17],
        [14, 17, 23, 21, 23, 16, 14],
    ];
    let (width, height) = source.dimensions();
    if width == 0 || height == 0 {
        return source;
    }
    let mut output = source.clone();
    let sample = |x: u32, y: u32| source.get_pixel(x.min(width - 1), y.min(height - 1));
    let luma = |p: &image::Rgba<u8>| {
        (p[0] as f32 * 0.2126 + p[1] as f32 * 0.7152 + p[2] as f32 * 0.0722).round()
    };
    for (x, y, pixel) in output.enumerate_pixels_mut() {
        match effect {
            "dither" => {
                let p = sample(x / 2 * 2 + 1, y / 2 * 2 + 1);
                let peak = p[0].max(p[1]).max(p[2]) as f32;
                let gain = if peak / 255.
                    > (BAYER[(y / 2 % 4) as usize][(x / 2 % 4) as usize] + 0.5) / 16.
                {
                    255. / peak.max(1.)
                } else {
                    0.08
                };
                for c in 0..3 {
                    pixel[c] = (p[c] as f32 * gain).round() as u8;
                }
                pixel[3] = p[3];
            }
            "ascii" => {
                let p = sample(x / 6 * 6 + 3, y / 8 * 8 + 4);
                let glyph = &GLYPHS[((luma(p) / 255.).sqrt() * 9.) as usize];
                let ink =
                    x % 6 < 5 && y % 8 < 7 && (glyph[(y % 8) as usize] & (1 << (4 - x % 6))) != 0;
                for c in 0..3 {
                    pixel[c] = (pixel[c] as f32 * 0.6 + if ink { p[c] as f32 * 0.4 } else { 0. })
                        .round() as u8;
                }
            }
            "halftone" => {
                let radius = 2. * (0.3 + 0.7 * (luma(sample(x / 4 * 4, y / 4 * 4)) / 255.).sqrt());
                let p = sample(x / 4 * 4 + 2, y / 4 * 4 + 2);
                let distance = (x as f32 % 4. - 1.5).hypot(y as f32 % 4. - 1.5);
                let coverage = (radius + 0.5 - distance).clamp(0., 1.) * p[3] as f32 / 255.;
                for c in 0..3 {
                    pixel[c] = (pixel[c] as f32 * 0.6 + p[c] as f32 * coverage * 0.4).round() as u8;
                }
            }
            "scanlines" if y % 3 == 0 => {
                for c in 0..3 {
                    pixel[c] = (pixel[c] as f32 * 0.52).round() as u8;
                }
            }
            _ => {}
        }
    }
    output
}

/// Monocode's vertical fade curve, matching GPUI `background::fade`.
fn fade(y: f32, empty: bool) -> f32 {
    let stops: &[(f32, f32)] = if empty {
        &[
            (0.19, 1.),
            (0.30, 0.79),
            (0.42, 0.50),
            (0.54, 0.20),
            (0.64, 0.05),
            (0.72, 0.),
        ]
    } else {
        &[
            (0.18, 1.),
            (0.32, 0.61),
            (0.47, 0.32),
            (0.62, 0.11),
            (0.72, 0.),
        ]
    };
    let mut above = (0., 1.);
    for &(at, shown) in stops {
        if y <= at {
            let t = (y - above.0) / (at - above.0);
            return above.1 + (shown - above.1) * t.clamp(0., 1.);
        }
        above = (at, shown);
    }
    0.
}

pub(crate) fn render_background(
    path: &Path,
    effect: &str,
    width: u32,
    height: u32,
    opacity: u32,
    empty: bool,
) -> Option<Picture> {
    if width == 0 || height == 0 || opacity == 0 {
        return None;
    }
    // Bound output resolution while keeping aspect ratio so resizing stays snappy.
    let (out_w, out_h) = if width > 1600 || height > 1600 {
        let scale = (1600.0 / width as f32).min(1600.0 / height as f32);
        (
            ((width as f32 * scale).round() as u32).max(1),
            ((height as f32 * scale).round() as u32).max(1),
        )
    } else {
        (width, height)
    };

    let source = {
        let mut cache = BG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let hit = cache
            .as_ref()
            .filter(|entry| entry.path == path && entry.effect == effect)
            .map(|entry| entry.pixels.clone());
        match hit {
            Some(pixels) => pixels,
            None => {
                let decoded = read_image(path).ok()?;
                let pixels = apply_effect(decoded, effect);
                *cache = Some(CachedBackground {
                    path: path.to_path_buf(),
                    effect: effect.to_string(),
                    pixels: pixels.clone(),
                });
                pixels
            }
        }
    };

    // Cover-crop `source` into `(out_w, out_h)`.
    let (sw, sh) = source.dimensions();
    if sw == 0 || sh == 0 {
        return None;
    }
    let scale = (out_w as f32 / sw as f32).max(out_h as f32 / sh as f32);
    let crop_w = ((out_w as f32 / scale).round() as u32).clamp(1, sw);
    let crop_h = ((out_h as f32 / scale).round() as u32).clamp(1, sh);
    let crop_x = (sw - crop_w) / 2;
    let crop_y = (sh - crop_h) / 2;
    let cropped = imageops::crop_imm(&source, crop_x, crop_y, crop_w, crop_h).to_image();
    let mut fitted = imageops::resize(&cropped, out_w, out_h, imageops::FilterType::Triangle);

    let strength = opacity.min(100) as f32 / 100.0;
    let inv_h = 1.0 / out_h as f32;
    for y in 0..out_h {
        let row_alpha = fade((y as f32 + 0.5) * inv_h, empty) * strength;
        for x in 0..out_w {
            let p = fitted.get_pixel_mut(x, y);
            p[3] = (p[3] as f32 * row_alpha).round().clamp(0.0, 255.0) as u8;
        }
    }

    Some(Picture {
        width: out_w,
        height: out_h,
        rgba: fitted.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_art_renders_all_five_svgs_in_dark_and_light() {
        for icon in ["blood", "nightly", "daylight", "aurora", "liftoff"] {
            for light in [false, true] {
                let pic = render_sidebar_art(icon, light, 200, 75).expect(icon);
                assert_eq!((pic.width, pic.height), (200, 75));
                assert_eq!(pic.rgba.len(), 200 * 75 * 4);
                assert!(pic.rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
            }
        }
        assert!(render_sidebar_art("classic", false, 200, 75).is_none());
    }

    #[test]
    fn background_import_effects_and_vertical_fade() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("photo.png");
        let img = RgbaImage::from_fn(48, 32, |x, y| {
            image::Rgba([(x * 5) as u8, (y * 7) as u8, 120, 255])
        });
        img.save(&src).unwrap();

        let imported = import_image(&src, &dir.path().join("backgrounds")).unwrap();
        assert!(imported.exists());

        let base = render_background(&imported, "none", 40, 40, 50, true).unwrap();
        assert_eq!((base.width, base.height), (40, 40));
        // Top row has full opacity (50% of 255 ≈ 128); bottom row fades to 0.
        assert!((base.rgba[3] as i32 - 128).abs() <= 2);
        assert_eq!(base.rgba[(39 * 40) * 4 + 3], 0);

        for effect in ["dither", "ascii", "halftone", "scanlines"] {
            let styled = render_background(&imported, effect, 40, 40, 100, true).unwrap();
            assert_ne!(styled.rgba, base.rgba, "{effect}");
        }

        let bad = dir.path().join("bad.png");
        fs::write(&bad, b"not an image").unwrap();
        assert!(import_image(&bad, &dir.path().join("backgrounds")).is_err());
    }

    #[test]
    fn hidden_drives_roundtrip_between_gpui_and_blood_formats() {
        let raw: Settings = serde_json::from_value(serde_json::json!({
            "hidden_drives": [
                { "name": "Backup", "drive": { "volume": { "uuid": "UUID-1" } } },
                { "name": "NAS", "drive": { "volume": { "url": "smb://nas/share" } } },
                { "name": "iCloud", "drive": { "path": "/home/me/Cloud" } }
            ]
        }))
        .unwrap();
        let mut blood = raw;
        to_blood_hidden_drives(&mut blood);
        let list = blood.0["hidden_drives"].as_array().unwrap();
        assert_eq!(list[0]["drive"], "uuid:UUID-1");
        assert_eq!(list[1]["drive"], "url:smb://nas/share");
        assert_eq!(list[2]["drive"], "path:/home/me/Cloud");

        to_gpui_hidden_drives(&mut blood);
        let list = blood.0["hidden_drives"].as_array().unwrap();
        assert_eq!(
            list[0]["drive"],
            serde_json::json!({"volume": {"uuid": "UUID-1"}})
        );
        assert_eq!(
            list[1]["drive"],
            serde_json::json!({"volume": {"url": "smb://nas/share"}})
        );
        assert_eq!(
            list[2]["drive"],
            serde_json::json!({"path": "/home/me/Cloud"})
        );
    }

    #[test]
    fn installed_terminals_always_keeps_default_and_selected() {
        let list = installed_terminals(Some("ghostty"));
        assert_eq!(list[0].id, TERMINALS[0].0);
        assert!(list.iter().any(|t| t.id == "ghostty"));
    }
}
