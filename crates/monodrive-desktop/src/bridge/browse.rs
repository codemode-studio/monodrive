use super::{Answer, Run, json, search::Typed};
#[cfg(target_os = "macos")]
use crate::platform;
use monodrive_core::{
    archives,
    cloud::{self, Availability, CloudFolder},
    disk,
    entries::{self, Entry, Kind, Sort, groups::GroupBy},
    index::{Caps, LineMatch, Progress},
    places::Store,
    search::Query,
    sizes,
    volumes::Volume,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize)]
pub(super) enum Ask {
    NeedsConsent {
        path: PathBuf,
    },
    Free {
        path: PathBuf,
    },
    Folder {
        path: PathBuf,
        hidden: bool,
        sort: Sort,
        group: Option<GroupBy>,
        /// Patterns for the names an app's file dialog takes, which leaves the
        /// other files dimmed.
        takes: Option<Vec<String>>,
    },
    Trash {
        trash: PathBuf,
        volumes: Vec<Volume>,
        sort: Sort,
        group: Option<GroupBy>,
    },
    Recents {
        store: Store,
        group: Option<GroupBy>,
    },
    /// Names, or the files that have the text looked for with the lines that
    /// do. Starts the index if it may start, and says how far it is instead
    /// until it's ready.
    Search {
        search: Typed,
        limit: usize,
    },
    /// What `query` finds by name if the index runs already.
    Find {
        query: String,
        limit: usize,
    },
    ReportsSpace {
        folder: CloudFolder,
    },
    CloudSpace {
        folder: CloudFolder,
    },
    Open {
        path: PathBuf,
    },
}

/// The entries at `paths` that are there and take no consent to read.
fn existing(paths: impl Iterator<Item = PathBuf>) -> Vec<Entry> {
    paths
        .filter(|path| !sizes::needs_consent(path))
        .filter_map(|path| entries::entry_at(&path).ok())
        .collect()
}

/// What comes before a packed listing's rows; Blood has defaults for the rest.
#[derive(Default, Serialize)]
pub(super) struct Head {
    pub(super) heads: Vec<(usize, String)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) complete: Option<bool>,
    pub(super) lines: Vec<Vec<LineMatch>>,
    /// How far the index is, when a search has to wait for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) indexing: Option<Progress>,
    /// The folder a server resolved.
    pub(super) path: String,
    /// Why a server wouldn't list one: in a few words, and in full.
    pub(super) refused: Option<(&'static str, String)>,
}

pub(super) struct Row<'a> {
    pub(super) kind: Kind,
    pub(super) flags: u8,
    pub(super) size: u64,
    pub(super) modified: u64,
    pub(super) name: &'a str,
    /// Unless the listed folder and its name say it.
    pub(super) path: Option<&'a str>,
}

const PLACEHOLDER: u8 = 1 << 2;
/// Its path isn't text, so nothing can act on it.
const LOST: u8 = 1 << 3;
/// An app's file dialog doesn't take it.
const DIMMED: u8 = 64;
const ARCHIVE: u8 = 1 << 4;
const BUNDLE: u8 = 1 << 5;
const HAS_PATH: u8 = 1 << 7;

#[cfg(target_os = "linux")]
fn takes_name(glob: &str, entry: &Entry) -> bool {
    monodrive_core::apps::name_matches(glob, &entry.name)
}

/// Only Linux has other apps' file dialogs here.
#[cfg(not(target_os = "linux"))]
fn takes_name(_: &str, _: &Entry) -> bool {
    true
}

fn row(entry: &Entry, in_folder: bool) -> Row<'_> {
    let path = entry.path.to_str();
    let on = |flag: u8, is: bool| if is { flag } else { 0 };
    #[cfg(target_os = "macos")]
    let bundle = entry.kind == Kind::Dir && monodrive_core::info::package_by_extension(&entry.path);
    #[cfg(not(target_os = "macos"))]
    let bundle = false;
    Row {
        kind: entry.kind,
        flags: on(PLACEHOLDER, entry.availability == Availability::Placeholder)
            | on(LOST, path.is_none())
            | on(
                ARCHIVE,
                entry.kind == Kind::File && archives::named_archive(&entry.path),
            )
            | on(BUNDLE, bundle),
        size: entry.size,
        modified: entry.modified,
        name: &entry.name,
        path: path.filter(|_| !in_folder),
    }
}

/// A listing as Blood reads it, only the rows it draws: how long the head is
/// and how many rows follow, the head, where each row starts, then the rows.
pub(super) fn pack<'a>(head: &Head, rows: impl ExactSizeIterator<Item = Row<'a>>) -> Answer {
    let count = rows.len();
    let mut out = Vec::with_capacity(256 + count * 72);
    out.extend_from_slice(&[0; 8]);
    out.extend_from_slice(&(count as u64).to_le_bytes());
    serde_json::to_writer(&mut out, head).map_err(|e| e.to_string())?;
    let base = out.len();
    out[..8].copy_from_slice(&(base as u64).to_le_bytes());
    out.resize(base + 8 * count, 0);
    for (i, row) in rows.enumerate() {
        let start = out.len() as u64;
        out[base + 8 * i..][..8].copy_from_slice(&start.to_le_bytes());
        let kind = match row.kind {
            Kind::File => 0,
            Kind::Dir => 1,
            Kind::Link => 2,
            Kind::Other => 3,
        };
        let has_path = if row.path.is_some() { HAS_PATH } else { 0 };
        out.push(kind | row.flags | has_path);
        out.extend_from_slice(&row.size.to_le_bytes());
        out.extend_from_slice(&row.modified.to_le_bytes());
        for text in [Some(row.name), row.path].into_iter().flatten() {
            let len = u32::try_from(text.len()).map_err(|e| e.to_string())?;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(text.as_bytes());
        }
    }
    Ok(out)
}

fn listed(entries: Vec<Entry>, group: Option<GroupBy>) -> (Head, Vec<Entry>) {
    let Some(by) = group else {
        return (Head::default(), entries);
    };
    let grouped = by.arrange(entries, chrono::Local::now().date_naive());
    let head = Head {
        heads: grouped.heads,
        ..Head::default()
    };
    (head, grouped.order)
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        let desk = run.desk;
        match self {
            Self::NeedsConsent { path } => json(&sizes::needs_consent(&path)),
            Self::Free { path } => json(&disk::free(&path).ok()),
            Self::Folder {
                path,
                hidden,
                sort,
                group,
                takes,
            } => {
                let found = entries::list_dir(&path, hidden, sort)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                let (head, found) = listed(found, group);
                let dimmed = |entry: &Entry| {
                    entry.kind != Kind::Dir
                        && takes
                            .as_ref()
                            .is_some_and(|globs| !globs.iter().any(|glob| takes_name(glob, entry)))
                };
                let rows = found.iter().map(|entry| {
                    let mut row = row(entry, true);
                    row.flags |= if dimmed(entry) { DIMMED } else { 0 };
                    row
                });
                pack(&head, rows)
            }
            Self::Trash {
                trash,
                volumes,
                sort,
                group,
            } => {
                let items = super::plans::trash_items(&trash, &volumes)?;
                let mut found = existing(items.into_iter().map(|item| item.path));
                entries::sort(&mut found, sort);
                let (head, found) = listed(found, group);
                pack(&head, found.iter().map(|entry| row(entry, false)))
            }
            Self::Recents { store, group } => {
                let (head, found) = listed(existing(store.recents()?.into_iter()), group);
                pack(&head, found.iter().map(|entry| row(entry, false)))
            }
            Self::Search { search, limit } => {
                let (search, stored) = search.runnable()?;
                Query::parse(&stored)?.folder(&search.scope)?;
                let index = desk.gate.for_search()?;
                let progress = index.status().progress;
                if !matches!(progress, Progress::Ready { .. }) {
                    let head = Head {
                        indexing: Some(progress),
                        ..Head::default()
                    };
                    return pack(&head, std::iter::empty());
                }
                let found = index.run(&search, limit, Caps::default())?;
                let (entries, lines): (Vec<_>, Vec<_>) = found
                    .hits
                    .into_iter()
                    .map(|hit| (hit.entry, hit.lines))
                    .unzip();
                let head = Head {
                    complete: Some(found.complete),
                    lines,
                    ..Head::default()
                };
                pack(&head, entries.iter().map(|entry| row(entry, false)))
            }
            Self::Find { query, limit } => {
                let found = run.find(&query, limit).unwrap_or_default();
                pack(
                    &Head::default(),
                    found.iter().map(|entry| row(entry, false)),
                )
            }
            Self::ReportsSpace { folder } => json(&folder.reports_free_space()),
            Self::CloudSpace { folder } => json(&cloud::free_space(&folder)),
            Self::Open { path } => {
                #[cfg(target_os = "macos")]
                {
                    json(&platform::open(&path)?)
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = path;
                    Err("macOS only".into())
                }
            }
        }
    }
}
