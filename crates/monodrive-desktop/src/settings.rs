//! settings.json, which both desktops share. Blood edits the preferences it
//! knows by name; the rest stay in the file as they are.

use monodrive_core::{disk, support_dir};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Default, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct Settings(serde_json::Map<String, serde_json::Value>);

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
    read(&file("settings.json")?)
}

pub(crate) fn save(settings: Settings) -> Result<(), String> {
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
