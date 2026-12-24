use monodrive_core::{
    disk,
    entries::{Sort, groups::GroupBy},
    support_dir,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    show_hidden: bool,
    extract_archives_on_open: bool,
    show_path_bar: bool,
    show_sidebar: bool,
    show_worktrees: bool,
    show_inspector: bool,
    sidebar_width: f32,
    theme: String,
    palette: String,
    view: String,
    folder_views: BTreeMap<String, String>,
    group: Option<GroupBy>,
    grid_icon: u32,
    thumbnails: bool,
    sort: Sort,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            show_hidden: false,
            extract_archives_on_open: false,
            show_path_bar: true,
            show_sidebar: true,
            show_worktrees: false,
            show_inspector: false,
            sidebar_width: 240.0,
            theme: "system".into(),
            palette: "blood".into(),
            view: "list".into(),
            folder_views: BTreeMap::new(),
            group: None,
            grid_icon: 72,
            thumbnails: true,
            sort: Sort::default(),
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Document {
    #[serde(flatten)]
    settings: Settings,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

fn file(name: &str) -> Result<PathBuf, String> {
    Ok(support_dir()
        .ok_or("Couldn’t locate the Monodrive support folder.")?
        .join(name))
}

fn read(path: &Path) -> Result<Document, String> {
    match fs::read(path) {
        Ok(json) => {
            serde_json::from_slice(&json).map_err(|err| format!("{}: {err}", path.display()))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Document::default()),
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
    let mut settings = read(&file("settings.json")?)?.settings;
    settings.grid_icon = settings.grid_icon.clamp(48, 160);
    Ok(settings)
}

pub(crate) fn save(settings: Settings) -> Result<(), String> {
    let path = file("settings.json")?;
    let document = Document {
        settings,
        ..read(&path)?
    };
    write(
        &path,
        &serde_json::to_vec_pretty(&document).map_err(|err| err.to_string())?,
    )
}

pub(crate) fn session() -> Option<String> {
    fs::read_to_string(file("blood-windows.json").ok()?).ok()
}

pub(crate) fn remember(windows: &str) -> Result<(), String> {
    write(&file("blood-windows.json")?, windows.as_bytes())
}
