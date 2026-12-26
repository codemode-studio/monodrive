//! What rules in Blood read off the disk, many paths at a time.

use super::{Answer, json};
use monodrive_core::{cloud, disk, paths, sizes};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

#[derive(Deserialize)]
pub(super) enum Ask {
    /// The folders directly in each of `dirs`, by name, without links.
    Folders { dirs: Vec<PathBuf> },
    /// What's at each path, links followed.
    Kinds { paths: Vec<PathBuf> },
    /// When the item at `path` last changed, in seconds since 1970.
    Modified { path: PathBuf },
    /// What each file says, when it's text.
    Texts { paths: Vec<PathBuf> },
    /// Whether each file starts with `text`.
    StartWith { paths: Vec<PathBuf>, text: String },
    /// Whether another process holds each file locked.
    Locked { paths: Vec<PathBuf> },
    /// Whether opening each path could show a privacy prompt. Touches nothing
    /// that could.
    NeedConsent { paths: Vec<PathBuf> },
    /// Each path with its links resolved, when it's downloaded.
    Resolve { paths: Vec<PathBuf> },
    /// Whether each path is itself a folder, and downloaded.
    LocalFolders { paths: Vec<PathBuf> },
    /// Whether anything is at each path itself, a link counting as one.
    Present { paths: Vec<PathBuf> },
    /// Each path with its folder's links resolved, and the item's size.
    Items { paths: Vec<PathBuf> },
    /// Why each name can't name an item, if it can't.
    NameProblems { names: Vec<String> },
    /// A file several processes change, and which write of it this is.
    Shared { path: PathBuf },
    /// Writes `text` over the write `was`, under the file's lock. False when
    /// another process has written since.
    Replace {
        path: PathBuf,
        was: Option<disk::Written>,
        text: String,
    },
}

#[derive(Serialize)]
enum Kind {
    Folder,
    File,
    Other,
}

#[derive(Serialize)]
struct Shared {
    text: String,
    written: disk::Written,
}

#[derive(Serialize)]
struct Item {
    path: String,
    size: u64,
}

fn item(path: &Path) -> Result<Item, String> {
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    let size = std::fs::symlink_metadata(path).map_err(fail)?.len();
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(format!("{}: not a file.", path.display()));
    };
    Ok(Item {
        path: paths::canonical(folder)
            .map_err(fail)?
            .join(name)
            .to_string_lossy()
            .into_owned(),
        size,
    })
}

fn kind(path: &Path) -> Option<Kind> {
    let meta = std::fs::metadata(path).ok()?;
    Some(if meta.is_dir() {
        Kind::Folder
    } else if meta.is_file() {
        Kind::File
    } else {
        Kind::Other
    })
}

fn modified(path: &Path) -> Option<u64> {
    let changed = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(changed.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

fn starts_with(path: &Path, text: &str) -> bool {
    use std::io::Read as _;
    let mut start = vec![0; text.len()];
    std::fs::File::open(path).is_ok_and(|mut file| file.read_exact(&mut start).is_ok())
        && start == text.as_bytes()
}

fn local_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_dir() && cloud::Availability::of(&meta).is_local())
}

/// Leaves out a path that isn't text, since nothing can act on what it
/// would cross as.
fn text(path: PathBuf) -> Option<String> {
    path.into_os_string().into_string().ok()
}

fn each<T: Serialize>(paths: &[PathBuf], look: impl Fn(&Path) -> T) -> Answer {
    json(&paths.iter().map(|path| look(path)).collect::<Vec<_>>())
}

impl Ask {
    pub(super) fn answer(self) -> Answer {
        match self {
            Self::Folders { dirs } => each(&dirs, |dir| {
                disk::folders_in(dir)
                    .iter()
                    .map(|folder| folder.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
            }),
            Self::Kinds { paths } => each(&paths, kind),
            Self::Modified { path } => json(&modified(&path)),
            Self::Texts { paths } => each(&paths, |path| std::fs::read_to_string(path).ok()),
            Self::StartWith { paths, text } => each(&paths, |path| starts_with(path, &text)),
            Self::Locked { paths } => each(&paths, disk::is_locked),
            Self::NeedConsent { paths } => each(&paths, sizes::needs_consent),
            Self::Resolve { paths } => each(&paths, |path| {
                cloud::refuse_placeholder(path).ok()?;
                text(paths::canonical(path).ok()?)
            }),
            Self::LocalFolders { paths } => each(&paths, local_folder),
            Self::Present { paths } => each(&paths, |path| path.symlink_metadata().is_ok()),
            Self::Items { paths } => {
                let items: Result<Vec<Item>, String> =
                    paths.iter().map(|path| item(path)).collect();
                json(&items?)
            }
            Self::NameProblems { names } => {
                let why = |name: &String| disk::check_name(name).err();
                json(&names.iter().map(why).collect::<Vec<_>>())
            }
            Self::Shared { path } => {
                json(&disk::read_shared(&path).map(|(bytes, written)| Shared {
                    text: String::from_utf8(bytes).unwrap_or_default(),
                    written,
                }))
            }
            Self::Replace { path, was, text } => {
                json(&disk::replace_shared(&path, was, text.as_bytes())?)
            }
        }
    }
}
