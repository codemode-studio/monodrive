//! What finding copies in Blood asks of a scan, whose files it names by their
//! places in the report: which share a size, whether their contents match,
//! and what each is. Which files are copies and what may go to the Trash is
//! Blood's to say (`app/core_duplicates.blood`).

use super::{Progress, Report, Stop};
use crate::disk::{FileId, Stamp};
use crate::ops::Seen;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

/// A scan being looked through for copies, until `deadline`.
pub struct Compare {
    pub report: Report,
    deadline: Option<Instant>,
    /// Each file read whole: its contents, and what it was before that.
    whole: Mutex<HashMap<usize, Whole>>,
}

#[derive(Clone, Copy)]
struct Whole {
    contents: blake3::Hash,
    found: (FileId, Stamp),
}

/// A file read whole, as it was just before.
pub struct Verified {
    pub seen: Seen,
    /// The same for the same contents.
    pub contents: blake3::Hash,
}

/// A file as large as another in its scan.
pub struct Candidate {
    pub file: usize,
    pub size: u64,
    pub id: FileId,
    pub placeholder: bool,
}

/// What reading some files found, in the order they were asked about.
#[derive(Serialize)]
pub struct Read {
    /// The same number for the same contents. `None` for one that failed or
    /// wasn't reached.
    pub same: Vec<Option<usize>>,
    /// Whether all of the file was read, not only its samples.
    pub whole: Vec<bool>,
    /// The files that couldn't be read or changed since the scan, with why.
    pub failed: Vec<(usize, String)>,
    pub stopped: Option<Stop>,
}

pub struct Looked {
    pub path: PathBuf,
    pub on_disk: u64,
    pub unshared: u64,
}

impl Compare {
    pub fn new(report: Report, deadline: Option<Instant>) -> Self {
        Self {
            report,
            deadline,
            whole: Mutex::default(),
        }
    }

    /// The files whose size `wanted` takes and another file has too.
    pub fn same_size(&self, wanted: impl Fn(u64) -> bool) -> Vec<Candidate> {
        let files = &self.report.files;
        let mut sizes: HashMap<u64, usize> = HashMap::new();
        for file in files.iter().filter(|file| wanted(file.usage.bytes)) {
            *sizes.entry(file.usage.bytes).or_default() += 1;
        }
        files
            .iter()
            .enumerate()
            .filter(|(_, file)| sizes.get(&file.usage.bytes).is_some_and(|&n| n > 1))
            .map(|(i, file)| Candidate {
                file: i,
                size: file.usage.bytes,
                id: file.id,
                placeholder: file.placeholder,
            })
            .collect()
    }

    /// Reads `files`, whole or 64 KiB at each one's start, middle and end,
    /// and says which have the same contents. A file no larger than its
    /// samples is read whole.
    pub fn read(&self, files: &[usize], whole: bool, progress: &Progress) -> Read {
        let (read, stopped) = self.report.read(files, whole, progress, self.deadline);
        let mut numbers = HashMap::new();
        let mut said = HashMap::new();
        let mut failed = Vec::new();
        let mut stamps = self.whole.lock().unwrap_or_else(PoisonError::into_inner);
        for (file, result) in read {
            match result {
                Ok(read) => {
                    let next = numbers.len();
                    let same = *numbers.entry(read.hash).or_insert(next);
                    said.insert(file, (same, read.stamp.is_some()));
                    if let Some(found) = read.stamp {
                        let contents = read.hash;
                        stamps.insert(file, Whole { contents, found });
                    }
                }
                Err(why) => failed.push((file, why)),
            }
        }
        Read {
            same: files
                .iter()
                .map(|file| said.get(file).map(|(same, _)| *same))
                .collect(),
            whole: files
                .iter()
                .map(|file| said.get(file).is_some_and(|(_, whole)| *whole))
                .collect(),
            failed,
            stopped,
        }
    }

    /// What `files` are.
    pub fn look(&self, files: &[usize]) -> Vec<Looked> {
        let looked = |&file: &usize| {
            let file = &self.report.files[file];
            Looked {
                path: self.report.path(file),
                on_disk: file.usage.on_disk,
                unshared: file.usage.unshared,
            }
        };
        files.iter().map(looked).collect()
    }

    /// Those of `files` read whole, as they were just before, which is all a
    /// cleanup can be made of.
    pub fn verified(&self, files: &[usize]) -> HashMap<usize, Verified> {
        let whole = self.whole.lock().unwrap_or_else(PoisonError::into_inner);
        files
            .iter()
            .filter_map(|&file| {
                let Whole { contents, found } = *whole.get(&file)?;
                let path = self.report.path(&self.report.files[file]);
                let seen = Seen { path, found };
                Some((file, Verified { seen, contents }))
            })
            .collect()
    }
}
