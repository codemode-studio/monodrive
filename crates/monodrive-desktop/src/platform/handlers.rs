use monodrive_core::{apps, cloud};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
pub(crate) struct Handlers {
    apps: Vec<Handler>,
    has_default: bool,
    kind: String,
}

#[derive(Serialize)]
struct Handler {
    name: String,
    path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<PathBuf>,
}

#[cfg(target_os = "linux")]
fn resolve_icon(app: &Path) -> Option<PathBuf> {
    let name = apps::desktop_icon(app)?;
    let direct = Path::new(&name);
    if direct.is_absolute() && direct.is_file() {
        return Some(direct.to_path_buf());
    }
    let home = monodrive_core::expand_home("~");
    let dirs = [
        home.join(".local/share/icons/hicolor/32x32/apps"),
        home.join(".local/share/icons/hicolor/48x48/apps"),
        PathBuf::from("/usr/share/icons/hicolor/32x32/apps"),
        PathBuf::from("/usr/share/icons/hicolor/48x48/apps"),
        PathBuf::from("/usr/share/icons/hicolor/24x24/apps"),
        PathBuf::from("/usr/share/icons/hicolor/16x16/apps"),
        PathBuf::from("/usr/share/pixmaps"),
    ];
    for dir in dirs {
        let png = dir.join(format!("{name}.png"));
        if png.is_file() {
            return Some(png);
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
fn resolve_icon(_app: &Path) -> Option<PathBuf> {
    None
}

pub(crate) fn list(files: &[PathBuf]) -> Result<Handlers, String> {
    let first = files.first().ok_or("Choose a file.")?;
    for file in files {
        super::existing_path(file)?;
    }
    let offered = apps::offered(files, apps::can_open, apps::default_for);
    let apps = offered
        .apps
        .into_iter()
        .map(|app| {
            let icon = resolve_icon(&app.path);
            Handler {
                name: app.name,
                path: app.path,
                icon,
            }
        })
        .collect();
    let kind = match first
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|s| !s.is_empty())
    {
        Some(ext) => format!(".{ext} files"),
        None => format!(
            "files like “{}”",
            first.file_name().unwrap_or_default().to_string_lossy()
        ),
    };
    Ok(Handlers {
        apps,
        has_default: offered.has_default,
        kind,
    })
}

fn check_app(file: &Path, app: &Path) -> Result<(), String> {
    if app.is_absolute() && apps::can_open(file).iter().any(|a| a.path == app) {
        return Ok(());
    }
    Err("This application is no longer available.".into())
}

pub(crate) fn open_with(files: &[PathBuf], app: &Path) -> Result<(), String> {
    let first = files.first().ok_or("Choose a file.")?;
    for file in files {
        super::existing_path(file)?;
        cloud::refuse_placeholder(file)?;
    }
    check_app(first, app)?;
    apps::open_with(files, app)
}

pub(crate) fn set_default(app: &Path, like: &Path) -> Result<(), String> {
    super::existing_path(like)?;
    check_app(like, app)?;
    apps::make_default(app, like)
}
