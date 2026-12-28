//! Open With: the apps for a file, opening files with one, and which is its
//! type's default.

use super::{Answer, json};
use monodrive_core::{
    apps::{self, App},
    cloud,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
pub(super) enum Ask {
    /// The apps that open all of `files`, the default first.
    Offered {
        files: Vec<PathBuf>,
    },
    OpenWith {
        files: Vec<PathBuf>,
        app: PathBuf,
    },
    /// Makes `app` open every file of `like`'s type.
    MakeDefault {
        app: PathBuf,
        like: PathBuf,
    },
    Installed {
        id: String,
    },
}

#[derive(Serialize)]
struct Handlers {
    apps: Vec<Handler>,
    has_default: bool,
    /// The files the default is for, in words.
    kind: String,
}

#[derive(Serialize)]
struct Handler {
    name: String,
    path: PathBuf,
    icon: Option<PathBuf>,
}

impl Ask {
    pub(super) fn answer(self) -> Answer {
        match self {
            Self::Offered { files } => json(&offered(&files)?),
            Self::OpenWith { files, app } => {
                let first = here(&files)?;
                for file in &files {
                    cloud::refuse_placeholder(file)?;
                }
                still_offered(&app, first)?;
                apps::open_with(&files, &app)?;
                json(&())
            }
            Self::MakeDefault { app, like } => {
                still_offered(&app, here(std::slice::from_ref(&like))?)?;
                apps::make_default(&app, &like)?;
                json(&())
            }
            Self::Installed { id } => json(&apps::with_bundle_id(&id).is_some()),
        }
    }
}

/// The first of `files`, once they're all there.
fn here(files: &[PathBuf]) -> Result<&Path, String> {
    for file in files {
        std::fs::metadata(file).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    files
        .first()
        .map(PathBuf::as_path)
        .ok_or_else(|| "Choose a file.".into())
}

fn still_offered(app: &Path, file: &Path) -> Result<(), String> {
    if apps::can_open(file)
        .iter()
        .any(|offered| offered.path == app)
    {
        Ok(())
    } else {
        Err("This application is no longer available.".into())
    }
}

fn offered(files: &[PathBuf]) -> Result<Handlers, String> {
    let first = here(files)?;
    let offered = apps::offered(files, apps::can_open, apps::default_for);
    let kind = match first.extension() {
        Some(extension) => format!(".{} files", extension.to_string_lossy()),
        None => {
            let name = first.file_name().unwrap_or_default();
            format!("files like “{}”", name.to_string_lossy())
        }
    };
    Ok(Handlers {
        apps: offered
            .apps
            .into_iter()
            .map(|app| Handler {
                icon: icon(&app),
                name: app.name,
                path: app.path,
            })
            .collect(),
        has_default: offered.has_default,
        kind,
    })
}

/// A picture of the app, on macOS the app's own, which the window draws from
/// its path.
#[cfg(target_os = "macos")]
fn icon(_: &App) -> Option<PathBuf> {
    None
}

#[cfg(target_os = "linux")]
fn icon(app: &App) -> Option<PathBuf> {
    let name = apps::desktop_icon(&app.path)?;
    let file = format!("{name}.png");
    let themed = ["32x32", "48x48"].map(|size| format!("icons/hicolor/{size}/apps"));
    let more = ["24x24", "16x16"].map(|size| format!("/usr/share/icons/hicolor/{size}/apps"));
    let own = std::env::home_dir()
        .unwrap_or_default()
        .join(".local/share");
    let dirs = [own, "/usr/share".into()]
        .into_iter()
        .flat_map(|share| themed.each_ref().map(|dir| share.join(dir)))
        .chain(more.map(PathBuf::from))
        .chain(["/usr/share/pixmaps".into()]);
    // Joining an absolute name gives the name itself.
    std::iter::once(PathBuf::from(&name))
        .filter(|named| named.is_absolute())
        .chain(dirs.map(|dir| dir.join(&file)))
        .find(|file| file.is_file())
}
