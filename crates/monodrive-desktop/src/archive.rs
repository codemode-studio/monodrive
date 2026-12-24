use monodrive_core::{
    archives::{self, Archive as CoreArchive, Refusal},
    cloud, disk,
    entries::{self, Kind, Sort},
    ops::{Conflict, Request},
    paths, sizes,
};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs::File,
    path::{Path, PathBuf},
};

#[derive(Serialize)]
pub(crate) struct Archive {
    path: PathBuf,
    folder: String,
    parent: Option<String>,
    warning: String,
    can_extract: bool,
    stamp: String,
    entries: Vec<Member>,
}

#[derive(Serialize)]
struct Member {
    name: String,
    entry: Option<String>,
    folder: Option<String>,
    bytes: u64,
    detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ArchivePageData {
    pub(crate) archive: String,
    pub(crate) folder: String,
    pub(crate) stamp: String,
    pub(crate) claimed: u64,
    pub(crate) listed: u64,
    pub(crate) total: u64,
    pub(crate) refusal_kind: &'static str,
    pub(crate) refusal_count: u64,
    pub(crate) refusal_text: String,
    pub(crate) entries: Vec<ArchiveRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ArchiveRow {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) inside: String,
    pub(crate) kind: entries::Kind,
    pub(crate) label: String,
    pub(crate) bytes: u64,
    pub(crate) modified: u64,
    pub(crate) date: String,
    pub(crate) problem: Option<String>,
}

fn stamp(path: &Path) -> Result<String, String> {
    cloud::refuse_placeholder(path)?;
    cloud::without_downloads(|| {
        let file = File::open(path).map_err(|e| cloud::read_error(path, &e))?;
        let id = disk::stamp_open(&file).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::to_string(&id).map_err(|e| e.to_string())
    })
}

pub(crate) fn list_page(path: &Path, folder: &str, sort: Sort) -> Result<ArchivePageData, String> {
    if !path.is_absolute() || path.to_str().is_none() {
        return Err("Choose an archive with an absolute UTF-8 path.".into());
    }
    if sizes::needs_consent(path) {
        return Err("Open this folder to grant access first.".into());
    }
    let parts = if folder.is_empty() {
        Vec::new()
    } else {
        archives::parts(folder)?
    };
    let folder = parts.join("/");
    let parent = (!parts.is_empty()).then(|| parts[..parts.len() - 1].join("/"));
    let before = stamp(path)?;
    let open = CoreArchive::open(path)?;
    if stamp(path)? != before {
        return Err(format!(
            "{} changed while it was being read.",
            path.display()
        ));
    }
    let mut level = open.level(&folder);
    if let Some(parent) = &parent
        && level.entries.is_empty()
    {
        let target = path.join(&folder);
        let upper = open.level(parent);
        if !upper
            .entries
            .iter()
            .any(|e| e.kind == Kind::Dir && e.path == target)
            || upper.problems.contains_key(&target)
        {
            return Err(format!(
                "{} isn’t a folder in the archive.",
                archives::printable(&folder)
            ));
        }
    }
    entries::sort(&mut level.entries, sort);
    let refusal = if open.too_large() {
        Some(Refusal::TooLarge)
    } else {
        open.refusal()
    };
    let (refusal_kind, refusal_count, refusal_text) = match refusal {
        Some(Refusal::TooMany) => (
            "too_many",
            open.total,
            format!(
                "Shows {} of its {} entries, too many to extract.",
                open.listed(),
                open.total
            ),
        ),
        Some(Refusal::TooLarge) => (
            "too_large",
            0,
            "Claims to expand more than 1,100 times its size, as zip bombs do.".into(),
        ),
        Some(Refusal::Unextractable(1)) => (
            "unextractable",
            1,
            "1 entry can't be extracted, so Extract All won't run.".into(),
        ),
        Some(Refusal::Unextractable(n)) => (
            "unextractable",
            n as u64,
            format!("{n} entries can't be extracted, so Extract All won't run."),
        ),
        None => ("", 0, String::new()),
    };
    let mut minute = None;
    let mut date = String::new();
    let mut entries = Vec::with_capacity(level.entries.len());
    for row in level.entries {
        let problem = level.problems.get(&row.path).cloned();
        let inside = row
            .path
            .strip_prefix(path)
            .ok()
            .and_then(Path::to_str)
            .unwrap_or("")
            .to_owned();
        let formatted_date = if row.modified == 0 {
            "--".to_string()
        } else {
            if minute != Some(row.modified / 60) {
                minute = Some(row.modified / 60);
                date = crate::browse::date(row.modified);
            }
            date.clone()
        };
        let label = row.kind_label();
        entries.push(ArchiveRow {
            name: row.name,
            path: row.path.display().to_string(),
            inside,
            kind: row.kind,
            label,
            bytes: row.size,
            modified: row.modified,
            date: formatted_date,
            problem,
        });
    }
    Ok(ArchivePageData {
        archive: path.display().to_string(),
        folder,
        stamp: before,
        claimed: open.claimed(),
        listed: open.listed() as u64,
        total: open.total,
        refusal_kind,
        refusal_count,
        refusal_text,
        entries,
    })
}

pub(crate) fn read(path: &Path, folder: &str) -> Result<Archive, String> {
    if !path.is_absolute() || path.to_str().is_none() {
        return Err("Choose an archive with an absolute UTF-8 path.".into());
    }
    if sizes::needs_consent(path) {
        return Err("Open this folder to grant access first.".into());
    }
    let parts = if folder.is_empty() {
        Vec::new()
    } else {
        archives::parts(folder)?
    };
    let folder = parts.join("/");
    let parent = (!parts.is_empty()).then(|| parts[..parts.len() - 1].join("/"));
    let before = stamp(path)?;
    let open = CoreArchive::open(path)?;
    if stamp(path)? != before {
        return Err(format!(
            "{} changed while it was being read.",
            path.display()
        ));
    }
    let mut level = open.level(&folder);
    if let Some(parent) = &parent
        && level.entries.is_empty()
    {
        let target = path.join(&folder);
        let upper = open.level(parent);
        if !upper
            .entries
            .iter()
            .any(|e| e.kind == Kind::Dir && e.path == target)
            || upper.problems.contains_key(&target)
        {
            return Err(format!(
                "{} isn’t a folder in the archive.",
                archives::printable(&folder)
            ));
        }
    }
    entries::sort(&mut level.entries, Sort::default());
    let refusal = if open.too_large() {
        Some(Refusal::TooLarge)
    } else {
        open.refusal()
    };
    let blocked = matches!(refusal, Some(Refusal::TooLarge | Refusal::TooMany));
    let (warning, can_extract) = summary(refusal, open.listed(), open.total, level.problems.len());
    let mut partial = HashSet::new();
    if matches!(refusal, Some(Refusal::Unextractable(_))) || !level.problems.is_empty() {
        for item in open.under(&folder) {
            if item.problem().is_some()
                && let Ok(inner) = archives::parts(&item.name)
                && inner.len() > parts.len() + 1
            {
                partial.insert(inner[parts.len()]);
            }
        }
    }
    let mut entries = Vec::with_capacity(level.entries.len());
    let mut minute = None;
    let mut date = String::new();
    for row in level.entries {
        let own = level.problems.get(&row.path);
        let inside = row
            .path
            .strip_prefix(path)
            .ok()
            .and_then(Path::to_str)
            .filter(|_| own.is_none());
        let directory = row.kind == Kind::Dir;
        let incomplete = directory
            && inside.is_some_and(|p| partial.contains(p.rsplit('/').next().unwrap_or("")));
        let detail = if let Some(why) = own {
            format!("Can’t extract: {why}")
        } else if incomplete {
            "Contains entries that can’t be extracted".into()
        } else if row.modified == 0 {
            row.kind_label()
        } else {
            if minute != Some(row.modified / 60) {
                minute = Some(row.modified / 60);
                date = crate::browse::date(row.modified);
            }
            format!("{} · {date}", row.kind_label())
        };
        entries.push(Member {
            name: row.name,
            entry: inside
                .filter(|_| !blocked && !incomplete)
                .map(str::to_owned),
            folder: inside.filter(|_| directory).map(str::to_owned),
            bytes: row.size,
            detail,
        });
    }
    Ok(Archive {
        path: path.to_owned(),
        folder,
        parent,
        warning,
        can_extract,
        stamp: before,
        entries,
    })
}

pub(crate) fn extract(
    archive: PathBuf,
    into: PathBuf,
    entries: Vec<String>,
    expected: Option<String>,
) -> Result<Request, String> {
    if !archive.is_absolute() || !into.is_absolute() {
        return Err("Extraction requires absolute paths.".into());
    }
    if sizes::needs_consent(&archive) || sizes::needs_consent(&into) {
        return Err("Open this folder to grant access first.".into());
    }
    if disk::home_trash().is_some_and(|trash| is_in_trash(&into, &trash)) {
        return Err("Nothing is extracted into the Trash.".into());
    }
    if let Some(expected) = expected {
        if stamp(&archive)? != expected {
            return Err(format!(
                "{} changed. Reopen the archive before extracting.",
                archive.display()
            ));
        }
    } else if !entries.is_empty() {
        return Err("Reopen the archive before extracting selected items.".into());
    }
    for item in &entries {
        archives::parts(item)?;
    }
    Ok(Request::Extract {
        archive,
        entries,
        into,
        conflict: Conflict::Stop,
    })
}

fn is_in_trash(into: &Path, trash: &Path) -> bool {
    let tidied_into = paths::tidy(into);
    let tidied_trash = paths::tidy(trash);
    if tidied_into.starts_with(&tidied_trash) {
        return true;
    }
    match (into.canonicalize(), trash.canonicalize()) {
        (Ok(real_into), Ok(real_trash)) => real_into.starts_with(&real_trash),
        _ => false,
    }
}

fn summary(
    refusal: Option<Refusal>,
    listed: usize,
    total: u64,
    level_problems: usize,
) -> (String, bool) {
    match refusal {
        Some(Refusal::TooMany) => (
            format!("Shows {listed} of its {total} entries, too many to extract."),
            false,
        ),
        Some(Refusal::TooLarge) => (
            "Claims to expand more than 1,100 times its size, as zip bombs do.".into(),
            false,
        ),
        Some(Refusal::Unextractable(1)) => (
            "1 entry can't be extracted, so Extract All won't run.".into(),
            false,
        ),
        Some(Refusal::Unextractable(n)) => (
            format!("{n} entries can't be extracted, so Extract All won't run."),
            false,
        ),
        None if listed == 0 => ("Nothing to extract.".into(), false),
        None if level_problems == 1 => ("1 entry in this folder can't be extracted.".into(), true),
        None if level_problems > 1 => (
            format!("{level_problems} entries in this folder can't be extracted."),
            true,
        ),
        None => (String::new(), true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn patch_central(path: &Path, name: &str, change: impl FnOnce(&mut [u8])) {
        let mut bytes = std::fs::read(path).unwrap();
        let mut at = 0;
        loop {
            let found = bytes[at..]
                .windows(4)
                .position(|w| w == b"PK\x01\x02")
                .expect("entry missing from central directory");
            at += found;
            let name_len = u16::from_le_bytes([bytes[at + 28], bytes[at + 29]]) as usize;
            if &bytes[at + 46..at + 46 + name_len] == name.as_bytes() {
                change(&mut bytes[at..at + 46]);
                break;
            }
            at += 4;
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn browsing_an_implicit_folder_never_extracts_its_members() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("docs.zip");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        zip.start_file("docs/file.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"inside").unwrap();
        zip.add_directory("empty/", SimpleFileOptions::default())
            .unwrap();
        zip.finish().unwrap();

        let root = read(&path, "").unwrap();
        assert!(root.can_extract);
        assert_eq!(root.entries[0].folder.as_deref(), Some("docs"));
        assert_eq!(root.entries[0].entry.as_deref(), Some("docs"));
        let docs = read(&path, "docs").unwrap();
        assert_eq!(docs.parent.as_deref(), Some(""));
        assert_eq!(docs.entries[0].name, "file.txt");
        assert_eq!(docs.entries[0].entry.as_deref(), Some("docs/file.txt"));
        assert_eq!(docs.entries[0].bytes, 6);
        assert!(read(&path, "empty").unwrap().entries.is_empty());
        for invalid in ["../docs", "/docs", "missing", "docs/file.txt"] {
            assert!(read(&path, invalid).is_err());
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn a_traversal_member_has_no_navigation_target_or_extract_action() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unsafe.zip");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        zip.start_file("../escape", SimpleFileOptions::default())
            .unwrap();
        zip.finish().unwrap();

        let root = read(&path, "").unwrap();
        assert!(!root.can_extract);
        assert!(!root.warning.is_empty());
        assert!(root.entries[0].folder.is_none());
        assert!(root.entries[0].entry.is_none());
        assert!(root.entries[0].detail.contains("extract"));
    }

    #[test]
    fn selective_extraction_builds_guarded_request_and_enforces_stamp_and_safe_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundle.zip");

        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        zip.start_file("docs/a.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"alpha").unwrap();
        zip.start_file("docs/sub/b.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"beta").unwrap();
        zip.start_file("docs/tab\tname.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"tab").unwrap();
        zip.add_directory("docs/empty/", SimpleFileOptions::default())
            .unwrap();
        zip.finish().unwrap();

        let docs = read(&path, "docs").unwrap();
        let tab = docs
            .entries
            .iter()
            .find(|m| m.entry.as_deref() == Some("docs/tab\tname.txt"))
            .unwrap();
        assert_eq!(tab.name, "tab\\tname.txt");

        let out = dir.path().to_path_buf();
        let names = vec![tab.entry.clone().unwrap()];
        let request = extract(
            path.clone(),
            out.clone(),
            names.clone(),
            Some(docs.stamp.clone()),
        )
        .unwrap();
        assert!(matches!(request, Request::Extract { entries, .. } if entries == names));
        assert!(
            extract(
                path.clone(),
                out.clone(),
                vec!["../escape".into()],
                Some(docs.stamp.clone())
            )
            .is_err()
        );
        std::fs::write(&path, b"replaced").unwrap();
        let why = extract(path, out, names, Some(docs.stamp)).unwrap_err();
        assert!(why.contains("changed"));
    }

    #[test]
    fn partial_folder_and_mixed_archive_allow_only_healthy_selective_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.zip");

        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        zip.start_file("docs/ok.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"ok").unwrap();
        zip.start_file("docs/secret.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"shh").unwrap();
        zip.start_file("../escape", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"bad").unwrap();
        zip.finish().unwrap();
        patch_central(&path, "docs/secret.txt", |fixed| fixed[8] |= 1);

        let root = read(&path, "").unwrap();
        assert!(!root.can_extract);
        let docs_row = root.entries.iter().find(|m| m.name == "docs").unwrap();
        assert_eq!(docs_row.folder.as_deref(), Some("docs"));
        assert!(docs_row.entry.is_none());

        let docs = read(&path, "docs").unwrap();
        let entries: Vec<_> = docs
            .entries
            .iter()
            .filter_map(|m| m.entry.as_deref())
            .collect();
        assert_eq!(entries, ["docs/ok.txt"]);
        patch_central(&path, "docs/ok.txt", |fixed| {
            fixed[24..28].copy_from_slice(&500_000_000u32.to_le_bytes());
        });
        let docs = read(&path, "docs").unwrap();
        assert!(docs.warning.contains("1,100"));
        assert!(docs.entries.iter().all(|m| m.entry.is_none()));
    }

    #[test]
    fn list_page_reports_claimed_size_and_per_row_problems() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("site.zip");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        zip.start_file("index.html", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"hello world").unwrap();
        zip.start_file("fonts/a.woff", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"1234").unwrap();
        zip.finish().unwrap();

        let root = list_page(&path, "", Sort::default()).unwrap();
        assert_eq!(root.claimed, 15);
        assert_eq!(root.listed, 2);
        assert!(root.refusal_text.is_empty());
        assert_eq!(root.entries.len(), 2);
        assert_eq!(root.entries[0].name, "fonts");
        assert_eq!(root.entries[0].kind, Kind::Dir);
        assert_eq!(root.entries[1].name, "index.html");
        assert_eq!(root.entries[1].inside, "index.html");

        let fonts = list_page(&path, "fonts", Sort::default()).unwrap();
        assert_eq!(fonts.folder, "fonts");
        assert_eq!(fonts.entries.len(), 1);
        assert_eq!(fonts.entries[0].name, "a.woff");
    }
}
