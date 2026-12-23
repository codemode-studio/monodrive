use super::{Entry, Kind};
use chrono::{DateTime, Datelike, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::path::Path;

/// What a folder's files are grouped under, as Finder's Group By.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupBy {
    Name,
    Modified,
    Size,
    Kind,
}

pub struct Grouped<T> {
    pub order: Vec<T>,
    pub heads: Vec<(usize, String)>,
}

impl GroupBy {
    /// Keeps the original entries in place for views that collapse groups.
    pub fn indices(self, entries: &[Entry], today: NaiveDate) -> Grouped<usize> {
        group(
            entries
                .iter()
                .enumerate()
                .map(|(i, entry)| (key(entry, self, today), i))
                .collect(),
        )
    }

    /// Arranges an owned listing for delivery to a window.
    pub fn arrange(self, entries: Vec<Entry>, today: NaiveDate) -> Grouped<Entry> {
        group(
            entries
                .into_iter()
                .map(|entry| (key(&entry, self, today), entry))
                .collect(),
        )
    }
}

type Key = (u32, Cow<'static, str>);

fn group<T>(mut keyed: Vec<(Key, T)>) -> Grouped<T> {
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    let mut heads = Vec::new();
    let mut previous = None;
    let order = keyed
        .into_iter()
        .enumerate()
        .map(|(at, (key, item))| {
            if previous.as_ref() != Some(&key) {
                heads.push((at, key.1.to_string()));
                previous = Some(key);
            }
            item
        })
        .collect();
    Grouped { order, heads }
}

fn key(entry: &Entry, by: GroupBy, today: NaiveDate) -> Key {
    const KB: u64 = 1_000;
    const MB: u64 = 1_000 * KB;
    const GB: u64 = 1_000 * MB;
    match (by, entry.kind) {
        (GroupBy::Name, _) => match entry.name.chars().next().filter(|c| c.is_alphabetic()) {
            Some(first) => (1, first.to_uppercase().collect::<String>().into()),
            None => (0, "#".into()),
        },
        (GroupBy::Modified, _) => modified(entry.modified, today),
        (GroupBy::Size | GroupBy::Kind, Kind::Dir) => (0, "Folders".into()),
        (GroupBy::Size, Kind::File) => match entry.size {
            size if size >= GB => (1, "Over 1 GB".into()),
            size if size >= 100 * MB => (2, "100 MB to 1 GB".into()),
            size if size >= MB => (3, "1 MB to 100 MB".into()),
            size if size >= 100 * KB => (4, "100 KB to 1 MB".into()),
            _ => (5, "Under 100 KB".into()),
        },
        (GroupBy::Size, _) => (6, "Other".into()),
        (GroupBy::Kind, Kind::Link) => (1, "Aliases".into()),
        (GroupBy::Kind, Kind::File) => match Path::new(&entry.name).extension() {
            Some(extension) => (
                1,
                format!("{} Files", extension.to_string_lossy().to_uppercase()).into(),
            ),
            None => (1, "Documents".into()),
        },
        (GroupBy::Kind, Kind::Other) => (2, "Other".into()),
    }
}

/// Finder's dates: the last days by name, then this year's months, then years.
fn modified(secs: u64, today: NaiveDate) -> Key {
    let date = i64::try_from(secs)
        .ok()
        .and_then(|secs| DateTime::from_timestamp(secs, 0))
        .map_or(today, |time| time.with_timezone(&Local).date_naive());
    match (today - date).num_days() {
        ..=0 => (0, "Today".into()),
        1 => (1, "Yesterday".into()),
        2..=7 => (2, "Previous 7 Days".into()),
        8..=30 => (3, "Previous 30 Days".into()),
        _ if date.year() == today.year() => {
            (16 - date.month(), date.format("%B").to_string().into())
        }
        _ => (
            16 + today.year().abs_diff(date.year()),
            date.year().to_string().into(),
        ),
    }
}
