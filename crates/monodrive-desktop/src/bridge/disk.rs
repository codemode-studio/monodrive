//! What rules in Blood read off the disk, many paths at a time.

use super::{Answer, Run, json};
use monodrive_core::{agents, disk, paths, sizes};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Write as _},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
pub(super) enum Ask {
    /// What's at each path, links followed.
    Kinds { paths: Vec<PathBuf> },
    /// What's at each path, without following links.
    SymlinkKinds { paths: Vec<PathBuf> },
    /// Whether each path is a folder, another item, missing, or failed to stat.
    FolderStates { paths: Vec<PathBuf> },
    /// Canonical path for each path, or the error string.
    Canonical { paths: Vec<PathBuf> },
    /// Metadata kind and symlink status for each path.
    Probe { paths: Vec<PathBuf> },
    /// Immediate entry paths inside `dir`, keeping the OS error.
    DirEntries { dir: PathBuf },
    /// What each file says, when it's text.
    Texts { paths: Vec<PathBuf> },
    /// Reads one file strictly: `None` only when missing, `Err` on I/O or non-UTF-8.
    ReadStrict { path: PathBuf },
    /// Writes `text` in place (keeping symlinks and existing file permissions).
    WriteInPlace { path: PathBuf, text: String },
    /// Whether each file starts with `text`.
    StartWith { paths: Vec<PathBuf>, text: String },
    /// Whether opening each path could show a privacy prompt. Touches nothing
    /// that could.
    NeedConsent { paths: Vec<PathBuf> },
    /// What's at each path: its identity and stamp, a folder walked whole.
    Look { paths: Vec<PathBuf> },
    /// Moves an item to its volume's Trash.
    Trash { path: PathBuf },
    /// Whether anything is at each path itself, a link counting as one.
    Present { paths: Vec<PathBuf> },
    /// `path` if nothing's there, else the next free name for it.
    FreeName { path: PathBuf },
    /// Why each name can't name an item, if it can't.
    NameProblems { names: Vec<String> },
    /// Like `Shared`, but distinguishes missing from unreadable.
    SharedStrict { path: PathBuf },
    /// Writes `text` over the write `was`, under the file's lock. False when
    /// another process has written since.
    Replace {
        path: PathBuf,
        was: Option<disk::Written>,
        text: String,
    },
    /// Replaces `path` with `text` under the file's lock, even if it didn't read.
    OverwriteShared { path: PathBuf, text: String },
    /// Writes carried bytes (`Ask::Carry`) to `path` (truncating or appending).
    WriteBytes { path: PathBuf, append: bool },
    /// Whether each TOML text has `key` in `table`.
    TomlHave {
        texts: Vec<String>,
        table: String,
        key: String,
    },
    /// Volume / device identifier for each path, if readable.
    Volumes { paths: Vec<PathBuf> },
}

#[derive(Serialize)]
enum Kind {
    Folder,
    File,
    Other,
}

#[derive(Serialize)]
enum FolderState {
    Folder,
    NotFolder,
    NotFound,
    Error { message: String },
}

#[derive(Serialize)]
enum Canonical {
    Ok { path: String },
    Err { message: String },
}

#[derive(Serialize)]
enum ProbeKind {
    Folder,
    File,
    Other,
    Missing { message: String },
    Err { message: String },
}

#[derive(Serialize)]
struct Probed {
    kind: ProbeKind,
    symlink: bool,
}

#[derive(Serialize)]
struct Shared {
    text: String,
    written: disk::Written,
}

fn kind_of(meta: std::fs::Metadata) -> Kind {
    if meta.is_dir() {
        Kind::Folder
    } else if meta.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

fn kind(path: &Path) -> Option<Kind> {
    std::fs::metadata(path).ok().map(kind_of)
}

fn symlink_kind(path: &Path) -> Option<Kind> {
    std::fs::symlink_metadata(path).ok().map(kind_of)
}

fn folder_state(path: &Path) -> FolderState {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => FolderState::Folder,
        Ok(_) => FolderState::NotFolder,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => FolderState::NotFound,
        Err(e) => FolderState::Error {
            message: e.to_string(),
        },
    }
}

fn canonical(path: &Path) -> Canonical {
    match paths::canonical(path) {
        Ok(real) => Canonical::Ok {
            path: real.to_string_lossy().into_owned(),
        },
        Err(e) => Canonical::Err {
            message: format!("{}: {e}", path.display()),
        },
    }
}

fn probe_one(path: &Path) -> Probed {
    let symlink = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink());
    let kind = match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => ProbeKind::Folder,
        Ok(meta) if meta.is_file() => ProbeKind::File,
        Ok(_) => ProbeKind::Other,
        Err(e) if e.kind() == io::ErrorKind::NotFound => ProbeKind::Missing {
            message: e.to_string(),
        },
        Err(e) => ProbeKind::Err {
            message: e.to_string(),
        },
    };
    Probed { kind, symlink }
}

fn read_strict(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Couldn't read {}: {e}", path.display())),
    }
}

fn write_in_place(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Couldn't create {}: {e}", path.display()))?;
    }
    // Written in place rather than renamed over, so a config that links into
    // a dotfiles repo stays a link and keeps its permissions.
    std::fs::write(path, text).map_err(|e| format!("Couldn't write {}: {e}", path.display()))
}

fn starts_with(path: &Path, text: &str) -> bool {
    use std::io::Read as _;
    let mut start = vec![0; text.len()];
    std::fs::File::open(path).is_ok_and(|mut file| file.read_exact(&mut start).is_ok())
        && start == text.as_bytes()
}

fn each<T: Serialize>(paths: &[PathBuf], look: impl Fn(&Path) -> T) -> Answer {
    json(&paths.iter().map(|path| look(path)).collect::<Vec<_>>())
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Kinds { paths } => each(&paths, kind),
            Self::SymlinkKinds { paths } => each(&paths, symlink_kind),
            Self::FolderStates { paths } => each(&paths, folder_state),
            Self::Canonical { paths } => each(&paths, canonical),
            Self::Probe { paths } => each(&paths, probe_one),
            Self::DirEntries { dir } => {
                let entries = std::fs::read_dir(&dir)
                    .map_err(|e| format!("{}: {e}", dir.display()))?
                    .flatten()
                    .map(|entry| entry.path().to_string_lossy().into_owned())
                    .collect::<Vec<_>>();
                json(&entries)
            }
            Self::Texts { paths } => each(&paths, |path| std::fs::read_to_string(path).ok()),
            Self::ReadStrict { path } => json(&read_strict(&path)?),
            Self::WriteInPlace { path, text } => {
                write_in_place(&path, &text)?;
                json(&true)
            }
            Self::StartWith { paths, text } => each(&paths, |path| starts_with(path, &text)),
            Self::NeedConsent { paths } => each(&paths, sizes::needs_consent),
            Self::Look { paths } => {
                each(&paths, |path| disk::stamp(path).map_err(|e| e.to_string()))
            }
            Self::Trash { path } => json(&disk::trash(&path)?),
            Self::Present { paths } => each(&paths, |path| path.symlink_metadata().is_ok()),
            Self::FreeName { path } => json(&disk::free_name(&path)),
            Self::NameProblems { names } => {
                let why = |name: &String| disk::check_name(name).err();
                json(&names.iter().map(why).collect::<Vec<_>>())
            }
            Self::SharedStrict { path } => {
                let found = disk::read_shared_strict(&path)?;
                let shared = match found {
                    None => None,
                    Some((bytes, written)) => {
                        let text = String::from_utf8(bytes)
                            .map_err(|e| format!("{}: {e}", path.display()))?;
                        Some(Shared { text, written })
                    }
                };
                json(&shared)
            }
            Self::Replace { path, was, text } => {
                json(&disk::replace_shared(&path, was, text.as_bytes())?)
            }
            Self::OverwriteShared { path, text } => {
                disk::overwrite_shared(&path, text.as_bytes())?;
                json(&true)
            }
            Self::WriteBytes { path, append } => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                }
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .write(true)
                    .append(append)
                    .truncate(!append)
                    .open(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                file.write_all(run.bytes)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                json(&true)
            }
            Self::TomlHave { texts, table, key } => json(
                &texts
                    .iter()
                    .map(|text| agents::toml_has(text, &table, &key))
                    .collect::<Vec<_>>(),
            ),
            Self::Volumes { paths } => json(
                &paths
                    .iter()
                    .map(|path| disk::volume(path).ok())
                    .collect::<Vec<_>>(),
            ),
        }
    }
}
