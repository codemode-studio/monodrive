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
        .map(|app| Handler {
            name: app.name,
            path: app.path,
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
