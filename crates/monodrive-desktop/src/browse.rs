use crate::sidebar::{self, Location};
use chrono::{DateTime, Local};
use monodrive_core::{
    archives, cloud, disk,
    entries::{self, Entry, Sort},
    index::{Caps, Index},
    ops, paths, places,
    search::{Looks, Scope, Search},
    sizes, volumes,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
pub(crate) enum Page {
    Folder,
    Trash,
    Recents,
}

#[derive(Deserialize)]
pub(crate) struct Browse {
    pub(crate) page: Page,
    pub(crate) path: PathBuf,
    pub(crate) hidden: bool,
    pub(crate) sort: Sort,
    pub(crate) consent: bool,
    pub(crate) group: Option<entries::groups::GroupBy>,
    /// Folders open in place, whose files follow their row.
    #[serde(default)]
    pub(crate) expanded: Vec<PathBuf>,
}

#[derive(Serialize)]
pub(crate) struct Heading {
    at: usize,
    title: String,
}

#[derive(Serialize)]
pub(crate) struct Listing {
    #[serde(skip)]
    pub(crate) folder: Option<PathBuf>,
    heads: Vec<Heading>,
    pub(crate) rows: Vec<Row>,
    pub(crate) free: Option<u64>,
    pub(crate) complete: bool,
}

#[derive(Serialize)]
pub(crate) struct MatchSpan {
    start: usize,
    end: usize,
}

#[derive(Serialize)]
pub(crate) struct MatchLine {
    line: usize,
    text: String,
    matches: Vec<MatchSpan>,
}

#[derive(Serialize)]
pub(crate) struct Row {
    path: PathBuf,
    name: String,
    kind: entries::Kind,
    label: String,
    bytes: u64,
    modified: u64,
    date: String,
    cloud: bool,
    archive: bool,
    bundle: bool,
    dimmed: bool,
    detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    lines: Vec<MatchLine>,
}

pub(crate) fn date(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .filter(|s| *s > 0)
        .and_then(|s| DateTime::from_timestamp(s, 0))
        .map(|time| {
            time.with_timezone(&Local)
                .format(
                    if time.with_timezone(&Local).date_naive() == Local::now().date_naive() {
                        "Today at %H:%M"
                    } else {
                        "%-d %b %Y at %H:%M"
                    },
                )
                .to_string()
        })
        .unwrap_or_default()
}

impl Row {
    pub(crate) fn new(entry: Entry, detail: String) -> Self {
        let date = date(entry.modified);
        Self::at(entry, detail, date, false)
    }

    fn with_lines(entry: Entry, lines: Vec<MatchLine>) -> Self {
        let detail = lines
            .first()
            .map(|line| format!("{}  {}", line.line, line.text))
            .unwrap_or_default();
        let mut row = Self::new(entry, detail);
        row.lines = lines;
        row
    }

    fn at(entry: Entry, detail: String, date: String, dimmed: bool) -> Self {
        let label = entry.kind_label();
        Self {
            #[cfg(target_os = "macos")]
            bundle: entry.kind == entries::Kind::Dir
                && monodrive_core::info::package_by_extension(&entry.path),
            #[cfg(not(target_os = "macos"))]
            bundle: false,
            archive: entry.kind == entries::Kind::File && archives::named_archive(&entry.path),
            path: if entry.path.to_str().is_some() {
                entry.path
            } else {
                PathBuf::new()
            },
            name: entry.name,
            kind: entry.kind,
            bytes: entry.size,
            modified: entry.modified,
            date,
            cloud: entry.availability == cloud::Availability::Placeholder,
            dimmed,
            label,
            detail,
            lines: Vec::new(),
        }
    }
}

pub(crate) fn store() -> Result<places::Store, String> {
    places::Store::user().ok_or_else(|| "Couldn’t locate the Monodrive support folder.".into())
}

pub(crate) fn existing(paths: impl Iterator<Item = PathBuf>) -> Vec<Entry> {
    paths
        .filter(|path| !sizes::needs_consent(path))
        .filter_map(|path| entries::entry_at(&path).ok())
        .collect()
}

impl Browse {
    /// `entries` with the files of each expanded folder under it, named by
    /// their path from the folder listed, and `heads` where their first entry
    /// went. A folder that can't be read shows nothing.
    fn open_in_place(
        &self,
        entries: Vec<Entry>,
        heads: Vec<Heading>,
    ) -> (Vec<Entry>, Vec<Heading>) {
        let mut rows = Vec::with_capacity(entries.len());
        let mut heads = heads.into_iter().peekable();
        let mut placed = Vec::new();
        for (ix, entry) in entries.into_iter().enumerate() {
            while let Some(head) = heads.next_if(|head| head.at == ix) {
                placed.push(Heading {
                    at: rows.len(),
                    ..head
                });
            }
            self.with_contents(entry, &mut rows);
        }
        (rows, placed)
    }

    fn with_contents(&self, entry: Entry, rows: &mut Vec<Entry>) {
        let folder = entry.path.clone();
        rows.push(entry);
        if !self.expanded.contains(&folder) || sizes::needs_consent(&folder) {
            return;
        }
        for mut inside in entries::list_dir(&folder, self.hidden, self.sort).unwrap_or_default() {
            if let Some(name) = inside
                .path
                .strip_prefix(&self.path)
                .ok()
                .and_then(Path::to_str)
            {
                inside.name = name.to_owned();
            }
            self.with_contents(inside, rows);
        }
    }

    pub(crate) fn list(self) -> Result<Option<Listing>, String> {
        self.list_dimmed(None)
    }

    pub(crate) fn list_dimmed(
        self,
        dims: Option<&dyn Fn(&Entry) -> bool>,
    ) -> Result<Option<Listing>, String> {
        let mut free = None;
        let folder = matches!(self.page, Page::Folder).then(|| self.path.clone());
        let entries = match self.page {
            Page::Folder => {
                if !self.path.is_absolute() {
                    return Err("Choose an absolute folder path.".into());
                }
                if !self.consent && sizes::needs_consent(&self.path) {
                    return Ok(None);
                }
                let rows = entries::list_dir(&self.path, self.hidden, self.sort)
                    .map_err(|e| format!("{}: {e}", self.path.display()))?;
                free = disk::free(&self.path).ok();
                rows
            }
            Page::Recents => existing(store()?.recents()?.into_iter()),
            Page::Trash => {
                let trash = disk::home_trash().ok_or("Couldn’t locate the Trash.")?;
                let items = ops::trash_items(&ops::trashes(&trash, &volumes::list()))?;
                let mut rows = existing(items.into_iter().map(|item| item.path));
                entries::sort(&mut rows, self.sort);
                rows
            }
        };
        let (entries, heads) = if let Some(by) = self.group {
            let grouped = by.arrange(entries, Local::now().date_naive());
            let heads = grouped
                .heads
                .into_iter()
                .map(|(at, title)| Heading { at, title })
                .collect();
            (grouped.order, heads)
        } else {
            (entries, Vec::new())
        };
        let (entries, heads) = if folder.is_some() && !self.expanded.is_empty() {
            self.open_in_place(entries, heads)
        } else {
            (entries, heads)
        };
        let mut minute = None;
        let mut formatted = String::new();
        let rows = entries
            .into_iter()
            .map(|entry| {
                let current = entry.modified / 60;
                if minute != Some(current) {
                    minute = Some(current);
                    formatted = date(entry.modified);
                }
                let dimmed = dims.is_some_and(|f| f(&entry));
                Row::at(entry, String::new(), formatted.clone(), dimmed)
            })
            .collect();
        Ok(Some(Listing {
            folder,
            heads,
            rows,
            free,
            complete: true,
        }))
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Query {
    pub(crate) text: String,
    pub(crate) contents: bool,
    pub(crate) folder: Option<PathBuf>,
}

impl TryFrom<Query> for Search {
    type Error = String;

    fn try_from(q: Query) -> Result<Self, String> {
        if q.folder.as_ref().is_some_and(|path| !path.is_absolute()) {
            return Err("Search needs an absolute folder path.".into());
        }
        let search = Search {
            text: q.text.trim().to_owned(),
            looks: if q.contents {
                Looks::Contents
            } else {
                Looks::Names
            },
            scope: q.folder.map_or(Scope::Everywhere, Scope::Folder),
        };
        if search.stored()?.is_empty() {
            return Err("Enter a name, text or filter to search for.".into());
        }
        Ok(search)
    }
}

impl From<Search> for Query {
    fn from(search: Search) -> Self {
        Query {
            text: search.text,
            contents: search.looks == Looks::Contents,
            folder: match search.scope {
                Scope::Everywhere => None,
                Scope::Folder(path) => Some(path),
            },
        }
    }
}

pub(crate) fn search(index: &Index, query: &Search, limit: usize) -> Result<Listing, String> {
    let limit = limit.clamp(200, 2_000);
    let mut found = index.run(query, limit + 1, Caps::default())?;
    let complete = found.complete && found.hits.len() <= limit;
    found.hits.truncate(limit);
    let rows = found
        .hits
        .into_iter()
        .map(|hit| {
            let lines = hit
                .lines
                .into_iter()
                .take(5)
                .map(|line| {
                    let (text, ranges) = line.preview();
                    MatchLine {
                        line: line.line,
                        text,
                        matches: ranges
                            .into_iter()
                            .map(|r| MatchSpan {
                                start: r.start,
                                end: r.end,
                            })
                            .collect(),
                    }
                })
                .collect();
            Row::with_lines(hit.entry, lines)
        })
        .collect();
    Ok(Listing {
        folder: None,
        heads: Vec::new(),
        rows,
        free: None,
        complete,
    })
}

#[derive(Serialize)]
pub(crate) struct Place {
    name: String,
    path: PathBuf,
    available: bool,
    /// Why it isn't.
    reason: String,
}

#[derive(Serialize)]
pub(crate) struct RemoteSource {
    pub(crate) id: String,
    pub(crate) host: String,
    pub(crate) start: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct NamedSearch {
    name: String,
    query: Query,
}

#[derive(Serialize)]
pub(crate) struct Sidebar {
    #[cfg(target_os = "linux")]
    folders: std::collections::HashMap<String, String>,
    favorites: Vec<Place>,
    pub(crate) locations: Vec<Location>,
    hidden: Vec<sidebar::Hidden>,
    searches: Vec<NamedSearch>,
    recent: Vec<Query>,
    remotes: Vec<String>,
    remote_sources: Vec<RemoteSource>,
    shares: Vec<String>,
}

pub(crate) fn sidebar() -> Result<Sidebar, String> {
    let store = store()?;
    let volumes = volumes::list();
    let favorites = store
        .places(&volumes)?
        .into_iter()
        .map(|place| {
            let path = place.at().unwrap_or(&place.favorite.path);
            Place {
                name: paths::name(path),
                path: path.to_owned(),
                available: place.at().is_some(),
                reason: match &place.availability {
                    places::Availability::Available(_) => String::new(),
                    places::Availability::Unavailable(why) => why.clone(),
                },
            }
        })
        .collect();
    let searches = store
        .searches()?
        .into_iter()
        .map(|saved| NamedSearch {
            query: Search::from_stored(&saved.query, saved.scope).into(),
            name: saved.name,
        })
        .collect();
    let stored_remotes = store.remotes()?;
    let remotes = stored_remotes.iter().map(|s| s.id.clone()).collect();
    let remote_sources = stored_remotes
        .into_iter()
        .map(|s| RemoteSource {
            id: s.id,
            host: s.host,
            start: s.start,
        })
        .collect();
    Ok(Sidebar {
        #[cfg(target_os = "linux")]
        folders: disk::user_dirs(&monodrive_core::expand_home("~"))
            .into_iter()
            .filter_map(|(key, path)| Some((key, path.into_os_string().into_string().ok()?)))
            .collect(),
        favorites,
        locations: sidebar::locations()?,
        hidden: sidebar::hidden()?,
        searches,
        recent: store
            .recent_searches()?
            .into_iter()
            .map(|saved| Search::from_stored(&saved.query, saved.scope).into())
            .collect(),
        remotes,
        remote_sources,
        shares: store.servers()?,
    })
}

pub(crate) fn remote(mut page: monodrive_core::remote::Page, hidden: bool, sort: Sort) -> Listing {
    if !hidden {
        page.entries.retain(|entry| !entry.name.starts_with('.'));
    }
    entries::sort(&mut page.entries, sort);
    let rows = page
        .entries
        .into_iter()
        .map(|entry| Row {
            path: entry.path.path().into(),
            label: entries::kind_label(entry.kind, Path::new(&entry.name)),
            bytes: entry.size,
            kind: entry.kind,
            name: entry.name,
            modified: entry.modified,
            date: date(entry.modified),
            detail: String::new(),
            lines: Vec::new(),
            cloud: false,
            archive: false,
            bundle: false,
            dimmed: false,
        })
        .collect();
    Listing {
        folder: None,
        heads: Vec::new(),
        rows,
        free: None,
        complete: !page.more && page.left_out == 0,
    }
}

#[derive(Serialize)]
struct Folder<'a> {
    id: u64,
    folder: &'a Path,
    free: Option<u64>,
    count: usize,
    heads: &'a [Heading],
}

impl Listing {
    // Folder frames carry a JSON header and one little-endian offset per file.
    // The window reads only the rows it draws, even in a six-figure listing.
    pub(crate) fn frame(&self, id: u64) -> Option<Vec<u8>> {
        let folder = self.folder.as_deref()?;
        let mut bytes = Vec::with_capacity(128 + self.rows.len() * 96);
        bytes.push(1);
        bytes.extend_from_slice(&[0; 8]);
        serde_json::to_writer(
            &mut bytes,
            &Folder {
                id,
                folder,
                free: self.free,
                count: self.rows.len(),
                heads: &self.heads,
            },
        )
        .ok()?;
        let base = bytes.len();
        bytes[1..9].copy_from_slice(&(base as u64).to_le_bytes());
        bytes.resize(base + 8 * self.rows.len(), 0);
        for (i, row) in self.rows.iter().enumerate() {
            let at = base + 8 * i;
            let offset = bytes.len() as u64;
            bytes[at..at + 8].copy_from_slice(&offset.to_le_bytes());
            let kind = match row.kind {
                entries::Kind::File => 0,
                entries::Kind::Dir => 1,
                entries::Kind::Link => 2,
                entries::Kind::Other => 3,
            };
            bytes.push(
                kind | (u8::from(row.cloud) << 2)
                    | (u8::from(row.path.as_os_str().is_empty()) << 3)
                    | (u8::from(row.archive) << 4)
                    | (u8::from(row.bundle) << 5)
                    | (u8::from(row.dimmed) << 6),
            );
            bytes.extend_from_slice(&row.bytes.to_le_bytes());
            bytes.extend_from_slice(&row.modified.to_le_bytes());
            for text in [&row.name, &row.label, &row.date] {
                bytes.extend_from_slice(&u32::try_from(text.len()).ok()?.to_le_bytes());
                bytes.extend_from_slice(text.as_bytes());
            }
        }
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_runnable_queries_can_reach_the_index() {
        let query = |text: &str| Query {
            text: text.into(),
            contents: false,
            folder: Some("/projects".into()),
        };
        assert!(Search::try_from(query("  ")).is_err());
        assert!(Search::try_from(query("size:big")).is_err());
        let search = Search::try_from(query("  budget ext:pdf  ")).unwrap();
        assert_eq!(search.text, "budget ext:pdf");
        assert_eq!(search.scope, Scope::Folder("/projects".into()));
    }

    #[test]
    fn folders_open_in_place_under_their_row_and_move_the_headings_after_them() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("docs/old")).unwrap();
        std::fs::write(dir.path().join("docs/a.txt"), "a").unwrap();
        std::fs::write(dir.path().join("docs/old/b.txt"), "b").unwrap();
        std::fs::write(dir.path().join("notes.md"), "markdown").unwrap();
        let list = |expanded: &[&str]| {
            let listing = Browse {
                page: Page::Folder,
                path: dir.path().to_path_buf(),
                hidden: false,
                sort: Sort::default(),
                consent: true,
                group: Some(entries::groups::GroupBy::Kind),
                expanded: expanded.iter().map(|name| dir.path().join(name)).collect(),
            }
            .list()
            .unwrap()
            .unwrap();
            let names: Vec<String> = listing.rows.into_iter().map(|row| row.name).collect();
            let heads: Vec<usize> = listing.heads.iter().map(|head| head.at).collect();
            (names.join(" "), heads)
        };
        assert_eq!(list(&[]), ("docs notes.md".into(), vec![0, 1]));
        assert_eq!(
            list(&["docs", "docs/old"]),
            (
                "docs docs/old docs/old/b.txt docs/a.txt notes.md".into(),
                vec![0, 4]
            )
        );
        // What's open inside a closed folder waits for it.
        assert_eq!(list(&["docs/old"]).0, "docs notes.md");
    }

    #[test]
    fn dimmed_grouped_listing_keeps_files_visible_and_headings_in_bounds() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Design")).unwrap();
        std::fs::write(dir.path().join("alpha.txt"), "text").unwrap();
        std::fs::write(dir.path().join("notes.md"), "markdown").unwrap();
        std::fs::write(dir.path().join("photo.png"), "png").unwrap();

        let dims = |entry: &Entry| entry.kind != entries::Kind::Dir && !entry.name.ends_with(".md");
        let listing = Browse {
            page: Page::Folder,
            path: dir.path().to_path_buf(),
            hidden: false,
            sort: Sort::default(),
            consent: true,
            group: Some(entries::groups::GroupBy::Kind),
            expanded: Vec::new(),
        }
        .list_dimmed(Some(&dims))
        .unwrap()
        .unwrap();

        assert_eq!(listing.rows.len(), 4);
        assert!(
            listing
                .rows
                .iter()
                .find(|r| r.name == "Design")
                .is_some_and(|r| !r.dimmed)
        );
        assert!(
            listing
                .rows
                .iter()
                .find(|r| r.name == "notes.md")
                .is_some_and(|r| !r.dimmed)
        );
        assert!(
            listing
                .rows
                .iter()
                .find(|r| r.name == "alpha.txt")
                .is_some_and(|r| r.dimmed)
        );
        assert!(listing.heads.iter().all(|h| h.at < listing.rows.len()));
    }
}
