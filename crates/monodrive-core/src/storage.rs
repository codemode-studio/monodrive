//! Storage inspection: what takes up space under a folder the user picks,
//! and which files there are copies of each other. A scan reads metadata
//! the way `sizes` does, through its walk; finding duplicates reads file
//! contents, two files at a time. Both block and stop when asked, so
//! callers run them off the UI thread. Nothing here changes the disk: a
//! cleanup is a plan the operation owner checks again before it trashes
//! anything. docs/storage.md records why the numbers mean what they do.

mod compare;
#[cfg(feature = "rules")]
mod duplicates;

pub use compare::{Candidate, Compare, Looked, Read, Verified};
#[cfg(feature = "rules")]
pub use duplicates::{Cleanup, Duplicates, Group, Match, Member};

use crate::disk::{self, FileId, Stamp};
use crate::os_ext::{FileExt, MetadataExt};
use crate::sizes::{self, Met};
use crate::wire;
use serde::Serialize;
use std::ffi::OsString;
use std::fs::{File, Metadata};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

/// A scan stops after meeting this many files and folders, which bounds
/// what it holds: about 100 bytes each.
pub const MAX_ITEMS: usize = 500_000;
/// Files read at once while looking for duplicates.
const READERS: usize = 2;
/// How much of a file's start, middle and end the first look reads.
const SAMPLE: u64 = 64 * 1024;
const CHUNK: usize = 256 * 1024;
/// How often, in items met or bytes read, `Progress` calls its notify.
const NOTIFY_ITEMS: u64 = 4096;
const NOTIFY_BYTES: u64 = 64 * 1024 * 1024;

/// Shared with whoever runs a scan on another thread: `cancel` stops it,
/// and the counts are worth reading when `notify` says they've grown.
#[derive(Default)]
pub struct Progress {
    cancel: AtomicBool,
    items: AtomicU64,
    read: AtomicU64,
    notify: Option<Box<dyn Fn() + Send + Sync>>,
}

impl Progress {
    /// Calls `notify` on the scanning thread every few thousand items or
    /// tens of megabytes, so a view can redraw without polling.
    pub fn notifying(notify: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            notify: Some(Box::new(notify)),
            ..Self::default()
        }
    }

    /// Stops the scan at its next look.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Set once it's cancelled, for work that takes only a flag.
    pub fn flag(&self) -> &AtomicBool {
        &self.cancel
    }

    /// Files and folders the scan has met.
    pub fn items(&self) -> u64 {
        self.items.load(Ordering::Relaxed)
    }

    /// Bytes looking for duplicates has read.
    pub fn read(&self) -> u64 {
        self.read.load(Ordering::Relaxed)
    }

    fn met(&self) {
        self.add(&self.items, 1, NOTIFY_ITEMS);
    }

    fn reading(&self, bytes: u64) {
        self.add(&self.read, bytes, NOTIFY_BYTES);
    }

    fn add(&self, counter: &AtomicU64, n: u64, every: u64) {
        let before = counter.fetch_add(n, Ordering::Relaxed);
        if let Some(notify) = &self.notify
            && (before + n) / every != before / every
        {
            notify();
        }
    }

    pub(crate) fn stop(&self, deadline: Option<Instant>) -> Option<Stop> {
        if self.is_cancelled() {
            Some(Stop::Cancelled)
        } else if deadline.is_some_and(|end| Instant::now() >= end) {
            Some(Stop::Deadline)
        } else {
            None
        }
    }
}

/// Why a scan or a search for duplicates stopped before the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Stop {
    Cancelled,
    Deadline,
    /// It met `MAX_ITEMS`.
    Budget,
}

/// What files take up. Each hard-linked file counts once, in the first
/// folder it was met in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Their lengths, as Finder's Size.
    pub bytes: u64,
    /// The blocks they take up.
    pub on_disk: u64,
    /// The part of `on_disk` no APFS clone or snapshot shares: what
    /// trashing each file alone frees once the Trash is emptied. Where a
    /// volume doesn't say, all of `on_disk`.
    pub unshared: u64,
    /// Files, links and special files.
    pub files: u64,
    /// Files and folders that are cloud placeholders, counted without
    /// downloading: a file at its size on no blocks, a folder without its
    /// items.
    pub placeholders: u64,
}

impl Usage {
    fn add(&mut self, other: &Usage) {
        self.bytes += other.bytes;
        self.on_disk += other.on_disk;
        self.unshared += other.unshared;
        self.files += other.files;
        self.placeholders += other.placeholders;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    /// `None` for the folder scanned.
    pub parent: Option<usize>,
    /// Everything under it.
    pub usage: Usage,
    /// Folders directly inside it, most on disk first, then by path.
    pub children: Vec<usize>,
    /// It, or some of its items, couldn't be read, so its usage is short.
    pub unreadable: bool,
}

/// One of the largest files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Large {
    pub path: PathBuf,
    pub usage: Usage,
}

/// A regular file the scan met, kept small: its folder holds the path.
struct Record {
    folder: u32,
    name: OsString,
    usage: Usage,
    id: FileId,
    modified: (i64, i64),
    /// Reading it would download it, so looking for duplicates doesn't.
    placeholder: bool,
}

impl Record {
    /// Whether `meta` is still the file the scan met.
    fn same(&self, meta: &Metadata) -> bool {
        FileId::of(meta) == self.id
            && meta.len() == self.usage.bytes
            && (meta.mtime(), meta.mtime_nsec()) == self.modified
    }
}

pub struct Report {
    /// The folder scanned first, its links resolved; its usage is the total.
    pub folders: Vec<Folder>,
    /// Each folder or item that couldn't be read, with macOS's reason.
    pub unreadable: Vec<String>,
    /// `None` when it met everything.
    pub stopped: Option<Stop>,
    files: Vec<Record>,
}

/// The most folders a `Summary` names.
const SUMMARY_FOLDERS: usize = 12;

/// What's kept of a drive's scan: its total and its largest folders, largest
/// first.
#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub total: Taken,
    pub folders: Vec<Taken>,
}

/// What a folder takes up.
#[derive(Clone, Debug, Serialize)]
pub struct Taken {
    #[serde(serialize_with = "wire::path")]
    pub path: PathBuf,
    pub on_disk: u64,
    pub unshared: u64,
    /// False when some of it couldn't be read, or wasn't reached.
    pub complete: bool,
}

/// Scans `folder`: every file under it, without following links, added up
/// per folder. Stops early when cancelled, at `deadline` or after
/// `MAX_ITEMS`, keeping what it had met. Fails only when `folder` can't be
/// found or listed.
pub fn scan(
    folder: &Path,
    progress: &Progress,
    deadline: Option<Instant>,
) -> Result<Report, String> {
    let root = crate::paths::canonical(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut report = Report {
        folders: vec![Folder {
            path: root.clone(),
            parent: None,
            usage: Usage::default(),
            children: Vec::new(),
            unreadable: false,
        }],
        unreadable: Vec::new(),
        stopped: None,
        files: Vec::new(),
    };
    let met = std::cell::Cell::new(0usize);
    let mut stopped = None;
    let mut check = || {
        stopped = stopped
            .or_else(|| progress.stop(deadline))
            .or_else(|| (met.get() >= MAX_ITEMS).then_some(Stop::Budget));
        stopped.is_some()
    };
    let complete = sizes::walk(&root, &sizes::gated(), false, &mut check, &mut |event| {
        met.set(met.get() + 1);
        progress.met();
        match event {
            Met::Folder {
                parent,
                path,
                placeholder,
                ..
            } => report.folders.push(Folder {
                path: path.to_path_buf(),
                parent: Some(parent),
                usage: Usage {
                    placeholders: u64::from(placeholder),
                    ..Usage::default()
                },
                children: Vec::new(),
                unreadable: false,
            }),
            Met::Item {
                at,
                dir,
                name,
                meta,
                placeholder,
            } => {
                let usage = usage_of(&dir.join(&name), meta, placeholder);
                if meta.is_file() {
                    report.files.push(Record {
                        folder: at as u32,
                        name,
                        usage,
                        id: FileId::of(meta),
                        modified: (meta.mtime(), meta.mtime_nsec()),
                        placeholder,
                    });
                }
                report.folders[at].usage.add(&usage);
            }
            Met::Unreadable { at, path, why } => {
                report.folders[at].unreadable = true;
                report.unreadable.push(format!("{}: {why}", path.display()));
            }
        }
    })?;
    report.stopped = if complete { None } else { stopped };
    // A folder is numbered after the one holding it, so adding each to its
    // parent from the last makes every total whole.
    for at in (1..report.folders.len()).rev() {
        let Some(parent) = report.folders[at].parent else {
            continue;
        };
        let (usage, unreadable) = (report.folders[at].usage, report.folders[at].unreadable);
        report.folders[parent].usage.add(&usage);
        report.folders[parent].unreadable |= unreadable;
        report.folders[parent].children.push(at);
    }
    for at in 0..report.folders.len() {
        let mut children = std::mem::take(&mut report.folders[at].children);
        let folders = &report.folders;
        children.sort_by(|&x, &y| {
            let (x, y) = (&folders[x], &folders[y]);
            y.usage
                .on_disk
                .cmp(&x.usage.on_disk)
                .then(x.path.cmp(&y.path))
        });
        report.folders[at].children = children;
    }
    Ok(report)
}

/// What a folder holds, without anything per file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Total {
    pub usage: Usage,
    /// Some of it couldn't be read, so `usage` is short.
    pub unreadable: bool,
    /// `None` when it met everything.
    pub stopped: Option<Stop>,
}

/// Adds up `folder` as `scan` does, but keeps nothing per file, so it has no
/// item budget, and leaves out other volumes mounted inside it. Stops when
/// cancelled or at `deadline`. Fails only when `folder` can't be found or
/// listed.
pub fn total(
    folder: &Path,
    progress: &Progress,
    deadline: Option<Instant>,
) -> Result<Total, String> {
    let mut total = Total::default();
    let mut stopped = None;
    let mut check = || {
        stopped = stopped.or_else(|| progress.stop(deadline));
        stopped.is_some()
    };
    let complete = sizes::walk(folder, &sizes::gated(), true, &mut check, &mut |event| {
        progress.met();
        match event {
            Met::Folder { placeholder, .. } => total.usage.placeholders += u64::from(placeholder),
            Met::Item {
                dir,
                name,
                meta,
                placeholder,
                ..
            } => total
                .usage
                .add(&usage_of(&dir.join(&name), meta, placeholder)),
            Met::Unreadable { .. } => total.unreadable = true,
        }
    })?;
    total.stopped = if complete { None } else { stopped };
    Ok(total)
}

/// What the item at `path` takes up.
fn usage_of(path: &Path, meta: &Metadata, placeholder: bool) -> Usage {
    let on_disk = meta.blocks() * 512;
    let unshared = meta
        .is_file()
        .then(|| crate::disk::unshared(path))
        .flatten()
        .map_or(on_disk, |unshared| unshared.min(on_disk));
    Usage {
        bytes: meta.len(),
        on_disk,
        unshared,
        files: 1,
        placeholders: u64::from(placeholder),
    }
}

impl Report {
    /// The folder scanned.
    pub fn root(&self) -> &Folder {
        &self.folders[0]
    }

    pub fn summary(&self) -> Summary {
        let taken = |folder: &Folder, complete: bool| Taken {
            path: folder.path.clone(),
            on_disk: folder.usage.on_disk,
            unshared: folder.usage.unshared,
            complete: complete && !folder.unreadable,
        };
        let root = self.root();
        let largest = root.children.iter().take(SUMMARY_FOLDERS);
        Summary {
            total: taken(root, self.stopped.is_none()),
            folders: largest.map(|&at| taken(&self.folders[at], true)).collect(),
        }
    }

    /// The `n` files that take up the most on disk, largest first, then by
    /// length, then in the order the scan met them.
    pub fn largest(&self, n: usize) -> Vec<Large> {
        let mut order: Vec<usize> = (0..self.files.len()).collect();
        let key = |&i: &usize| {
            let usage = &self.files[i].usage;
            (std::cmp::Reverse((usage.on_disk, usage.bytes)), i)
        };
        if n < order.len() {
            order.select_nth_unstable_by_key(n, key);
            order.truncate(n);
        }
        order.sort_unstable_by_key(key);
        order
            .into_iter()
            .map(|i| Large {
                path: self.path(&self.files[i]),
                usage: self.files[i].usage,
            })
            .collect()
    }

    fn path(&self, file: &Record) -> PathBuf {
        self.folders[file.folder as usize].path.join(&file.name)
    }

    /// Hashes each of `picked`, `READERS` at a time, whole or its three
    /// samples, and says why it stopped if it did. What it hadn't read by
    /// then has no result.
    fn read(
        &self,
        picked: &[usize],
        whole: bool,
        progress: &Progress,
        deadline: Option<Instant>,
    ) -> (Hashes, Option<Stop>) {
        let next = AtomicUsize::new(0);
        let (picked, next) = (&picked, &next);
        let results: Vec<(Hashes, Option<Stop>)> = std::thread::scope(|scope| {
            let readers: Vec<_> = (0..READERS)
                .map(|_| {
                    scope.spawn(move || {
                        // A file evicted since the scan fails to read
                        // rather than downloading.
                        fsearch::no_materialize();
                        let mut done = Vec::new();
                        let mut buffer = vec![0; CHUNK];
                        while let Some(&i) = picked.get(next.fetch_add(1, Ordering::Relaxed)) {
                            let file = &self.files[i];
                            let path = self.path(file);
                            match digest(&path, file, whole, &mut buffer, progress, deadline) {
                                Ok(result) => done.push((i, result)),
                                Err(stop) => return (done, Some(stop)),
                            }
                        }
                        (done, None)
                    })
                })
                .collect();
            readers
                .into_iter()
                .map(|reader| reader.join().unwrap_or_default())
                .collect()
        });
        let stop = results.iter().find_map(|(_, stop)| *stop);
        (
            results.into_iter().flat_map(|(done, _)| done).collect(),
            stop,
        )
    }
}

/// Each file read, by its place in `Report::files`, with its hash or why
/// it has none.
type Hashes = Vec<(usize, Result<Hashed, String>)>;

/// One file's hash, and its stamp before it was read whole.
struct Hashed {
    hash: blake3::Hash,
    stamp: Option<(FileId, Stamp)>,
}

/// Reads `file` at `path`, whole or its three samples, into one hash.
/// `Err` once stopped; `Ok(Err)` when it can't be read or isn't the file
/// the scan met, with why.
fn digest(
    path: &Path,
    file: &Record,
    whole: bool,
    buffer: &mut [u8],
    progress: &Progress,
    deadline: Option<Instant>,
) -> Result<Result<Hashed, String>, Stop> {
    let fail = |e: std::io::Error| crate::cloud::read_error(path, &e);
    let changed = || format!("{} changed since the scan; scan again.", path.display());
    let size = file.usage.bytes;
    let whole = whole || size <= 3 * SAMPLE;
    if let Some(stop) = progress.stop(deadline) {
        return Err(stop);
    }
    // Taken first, so an edit while it's read shows as a change.
    let stamp = match whole.then(|| disk::stamp(path)).transpose() {
        Ok(stamp) => stamp,
        Err(e) => return Ok(Err(fail(e))),
    };
    let (mut f, meta) = match File::open(path).and_then(|f| Ok((f.metadata()?, f))) {
        Ok((meta, f)) => (f, meta),
        Err(e) => return Ok(Err(fail(e))),
    };
    if !file.same(&meta) || stamp.is_some_and(|(id, _)| file.id.known() && id != file.id) {
        return Ok(Err(changed()));
    }
    let mut hasher = blake3::Hasher::new();
    if whole {
        loop {
            if let Some(stop) = progress.stop(deadline) {
                return Err(stop);
            }
            let n = match f.read(buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Ok(Err(fail(e))),
            };
            hasher.update(&buffer[..n]);
            progress.reading(n as u64);
        }
    } else {
        let sample = &mut buffer[..SAMPLE as usize];
        for at in [0, size / 2 - SAMPLE / 2, size - SAMPLE] {
            if let Err(e) = f.read_exact_at(sample, at) {
                return Ok(Err(fail(e)));
            }
            hasher.update(sample);
            progress.reading(SAMPLE);
        }
    }
    match f.metadata() {
        Ok(now) if file.same(&now) => Ok(Ok(Hashed {
            hash: hasher.finalize(),
            stamp,
        })),
        Ok(_) => Ok(Err(changed())),
        Err(e) => Ok(Err(fail(e))),
    }
}

#[cfg(test)]
mod tests;
