//! Preview-before-commit plans for destructive and multi-item operations.
//! Each `prepare` reads the disk (or Git) without mutating anything and
//! returns a human-readable `Review` paired with the exact guarded
//! `monodrive_core::ops::Request` for the caller to hold until confirm/cancel.

use monodrive_core::disk;
use monodrive_core::ops::{self, Request, TrashItem, organize, rename};
use monodrive_core::paths;
use monodrive_core::sizes;
use monodrive_core::storage::{self, Duplicates, Match, Progress, Stop};
use monodrive_core::volumes::{self, Volume};
use monodrive_core::worktrees::{self, Git};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// A previewable operation whose commit request carries core's safety guards.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Plan {
    EmptyTrash,
    Organize {
        folder: PathBuf,
    },
    BatchRename {
        paths: Vec<PathBuf>,
        rule: rename::Rule,
        skip_problems: bool,
    },
    SuggestNames {
        paths: Vec<PathBuf>,
        #[serde(default)]
        sentence_case: bool,
    },
    RemoveWorktree {
        repo: PathBuf,
        path: PathBuf,
    },
}

/// What the UI shows before committing the paired `ops::Request`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Review {
    pub(crate) title: String,
    pub(crate) detail: String,
    pub(crate) confirm: String,
    pub(crate) items: Vec<String>,
    pub(crate) folders: Vec<Destination>,
    pub(crate) renames: Vec<RenameRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct RenameRow {
    path: PathBuf,
    result: String,
    skipped: bool,
}

/// One verified duplicate group with full unambiguous UTF-8 member paths.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DuplicateGroup {
    pub(crate) bytes: u64,
    pub(crate) members: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Destination {
    folder: PathBuf,
    heading: usize,
}

/// Find Duplicates page result matching GPUI's `DuplicatesPage`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DuplicatePageData {
    pub(crate) folder: String,
    pub(crate) smaller: bool,
    pub(crate) files: u64,
    pub(crate) stopped: String,
    pub(crate) unreadable: u64,
    pub(crate) cloud: u64,
    pub(crate) groups: Vec<DupGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DupGroup {
    pub(crate) bytes: u64,
    pub(crate) matched: &'static str,
    pub(crate) extra: u64,
    pub(crate) members: Vec<DupMember>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DupMember {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) folder_rel: String,
    pub(crate) unshared: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DupReviewData {
    pub(crate) moving: u64,
    pub(crate) frees: u64,
    pub(crate) groups: Vec<DupReviewGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DupReviewGroup {
    pub(crate) trash: Vec<String>,
    pub(crate) keep: Vec<String>,
}

/// Organize Folder page proposal matching GPUI's `rename::Review`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct OrganizeData {
    pub(crate) folder: String,
    pub(crate) unplaced: u64,
    pub(crate) groups: Vec<OrganizeGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct OrganizeGroup {
    pub(crate) folder: String,
    pub(crate) name: String,
    pub(crate) reason: String,
    pub(crate) items: Vec<String>,
    pub(crate) total: u64,
}

/// Batch rename live preview matching GPUI's `BatchRename::preview`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct BatchPreviewData {
    pub(crate) renames: u64,
    pub(crate) problems: u64,
    pub(crate) rows: Vec<BatchRowData>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct BatchRowData {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) renamed: bool,
    pub(crate) problem: bool,
    pub(crate) note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct SuggestedName {
    pub(crate) path: String,
    pub(crate) name: Option<String>,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct EmptyTrashData {
    pub(crate) count: u64,
    pub(crate) hidden: u64,
    pub(crate) message: String,
}

const DUPLICATES_FLOOR: u64 = 1_000_000;

/// Scans `folder` for Find Duplicates' pane page, keeping verified and unverified
/// groups, notices and progress, without mutating disk.
pub(crate) fn scan_duplicates_page(
    folder: &Path,
    smaller: bool,
    progress: &Progress,
    on_reading: impl Fn(),
) -> Result<(DuplicateScan, DuplicatePageData), String> {
    absolute(folder)?;
    if sizes::needs_consent(folder) {
        return Err("Open this folder to grant access first.".into());
    }
    let floor = if smaller { 1 } else { DUPLICATES_FLOOR };
    let report = storage::scan(folder, progress, None)?;
    on_reading();
    let mut duplicates = report.duplicates(&|size| size >= floor, progress, None);
    let stopped = report.stopped.or(duplicates.stopped);
    for group in &mut duplicates.groups {
        group
            .members
            .retain(|member| member.path.to_str().is_some());
    }
    duplicates.groups.retain(|group| group.members.len() > 1);
    let files = report.root().usage.files;
    let unreadable = (report.unreadable.len() + duplicates.unreadable.len()) as u64;
    let cloud = duplicates.not_downloaded.len() as u64;
    let stopped_str = match stopped {
        Some(Stop::Cancelled) => "cancelled".to_string(),
        Some(Stop::Budget) => "budget".to_string(),
        Some(Stop::Deadline) => "deadline".to_string(),
        None => String::new(),
    };
    let groups = duplicates
        .groups
        .iter()
        .map(|group| {
            let unshared_sum: u64 = group.members.iter().map(|m| m.unshared).sum();
            let most = group.members.iter().map(|m| m.unshared).max().unwrap_or(0);
            let extra = unshared_sum.saturating_sub(most);
            let matched = match group.matched {
                Match::Content => "content",
                Match::Sample => "sample",
                Match::Size => "size",
            };
            let members = group
                .members
                .iter()
                .filter_map(|member| {
                    let path_str = member.path.to_str()?.to_owned();
                    let name = paths::name(&member.path);
                    let folder_rel = member
                        .path
                        .parent()
                        .map(|parent| within(parent, folder))
                        .unwrap_or_default();
                    Some(DupMember {
                        path: path_str,
                        name,
                        folder_rel,
                        unshared: member.unshared,
                    })
                })
                .collect();
            DupGroup {
                bytes: group.size,
                matched,
                extra,
                members,
            }
        })
        .collect();
    let page = DuplicatePageData {
        folder: folder.display().to_string(),
        smaller,
        files,
        stopped: stopped_str,
        unreadable,
        cloud,
        groups,
    };
    Ok((DuplicateScan { duplicates }, page))
}

fn within(folder: &Path, looked: &Path) -> String {
    let level = |p: &Path| {
        if p == Path::new("/") {
            "/".to_string()
        } else {
            paths::name(p)
        }
    };
    match folder.strip_prefix(looked) {
        Ok(rest) => std::iter::once(level(looked))
            .chain(rest.iter().map(|part| part.to_string_lossy().into_owned()))
            .collect::<Vec<_>>()
            .join(" › "),
        Err(_) => paths::abbreviate(folder),
    }
}

pub(crate) fn propose_organize_page(folder: PathBuf) -> Result<(OrganizeData, Request), String> {
    absolute(&folder)?;
    let proposal = organize::propose(&folder)?;
    let groups = proposal
        .groups
        .iter()
        .map(|group| {
            let items = group
                .items
                .iter()
                .take(6)
                .filter_map(|item| item.path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .collect();
            OrganizeGroup {
                folder: group.folder.display().to_string(),
                name: group.name(),
                reason: group.reason.clone(),
                items,
                total: group.items.len() as u64,
            }
        })
        .collect();
    let data = OrganizeData {
        folder: folder.display().to_string(),
        unplaced: proposal.unplaced as u64,
        groups,
    };
    Ok((
        data,
        Request::Organize {
            groups: proposal.groups,
        },
    ))
}

pub(crate) fn preview_batch_rename(
    paths: &[PathBuf],
    rule: &rename::Rule,
    folder: &Path,
) -> Result<(BatchPreviewData, rename::Fingerprint), String> {
    for path in paths {
        absolute(path)?;
    }
    let plan = rename::Plan::new(paths, rule);
    let mut renames = 0u64;
    let mut problems = 0u64;
    let mut rows = Vec::with_capacity(plan.rows.len());
    for row in &plan.rows {
        let old = paths::name(&row.path);
        let name = if row.name.is_empty() {
            old.clone()
        } else {
            row.name.clone()
        };
        let (renamed, problem, note) = match &row.status {
            rename::Status::Ok => {
                renames += 1;
                (true, false, Some(old))
            }
            rename::Status::Unchanged => (false, false, None),
            rename::Status::Invalid(why) | rename::Status::Collision(why) => {
                problems += 1;
                (
                    false,
                    true,
                    Some(crate::changes::short_reason(why, [folder])),
                )
            }
        };
        rows.push(BatchRowData {
            path: row.path.display().to_string(),
            name,
            renamed,
            problem,
            note,
        });
    }
    let fingerprint = plan.fingerprint();
    Ok((
        BatchPreviewData {
            renames,
            problems,
            rows,
        },
        fingerprint,
    ))
}

pub(crate) fn suggest_batch_names(paths: &[PathBuf], sentence_case: bool) -> Vec<SuggestedName> {
    let style = if sentence_case {
        monodrive_core::naming::Style::Sentence
    } else {
        monodrive_core::naming::Style::Hyphens
    };
    paths
        .iter()
        .map(|path| match monodrive_core::naming::suggest(path, style) {
            Ok(name) => SuggestedName {
                path: path.display().to_string(),
                name: Some(name),
                error: None,
            },
            Err(why) => SuggestedName {
                path: path.display().to_string(),
                name: None,
                error: Some(why),
            },
        })
        .collect()
}

pub(crate) fn prepare_empty_trash_card() -> Result<(EmptyTrashData, Request), String> {
    let (review, request) = prepare_empty_trash()?;
    let Request::EmptyTrash { ref items } = request else {
        unreachable!()
    };
    let hidden = items.iter().filter(|item| is_hidden_trash(item)).count() as u64;
    let data = EmptyTrashData {
        count: items.len() as u64,
        hidden,
        message: review.detail,
    };
    Ok((data, request))
}

/// Cached duplicate scan held until the user selects copies for review.
pub(crate) struct DuplicateScan {
    duplicates: Duplicates,
}

/// Scans `folder` for content-verified duplicate copies and caches the scan
/// until `DuplicateScan::prepare` builds a guarded review and request.
pub(crate) fn find_duplicates(folder: &Path, progress: &Progress) -> Result<DuplicateScan, String> {
    find_duplicates_in(folder, progress, sizes::needs_consent)
}

fn find_duplicates_in(
    folder: &Path,
    progress: &Progress,
    needs_consent: impl Fn(&Path) -> bool,
) -> Result<DuplicateScan, String> {
    absolute(folder)?;
    if progress.is_cancelled() {
        return Err(stopped_scan(Stop::Cancelled));
    }
    if needs_consent(folder) {
        return Err("Open this folder to grant access first.".into());
    }
    let report = storage::scan(folder, progress, None)?;
    if report.stopped == Some(Stop::Cancelled) || progress.is_cancelled() {
        return Err(stopped_scan(Stop::Cancelled));
    }
    let mut duplicates = report.duplicates(&|_| true, progress, None);
    if duplicates.stopped == Some(Stop::Cancelled) || progress.is_cancelled() {
        return Err(stopped_scan(Stop::Cancelled));
    }
    for group in &mut duplicates.groups {
        if group.matched == Match::Content {
            group
                .members
                .retain(|member| member.path.to_str().is_some());
        }
    }
    duplicates.groups.retain(|group| group.members.len() > 1);
    Ok(DuplicateScan { duplicates })
}

impl DuplicateScan {
    /// Verified content-matched duplicate groups with full unambiguous UTF-8 paths.
    pub(crate) fn groups(&self) -> Vec<DuplicateGroup> {
        self.duplicates
            .groups
            .iter()
            .filter(|group| group.matched == Match::Content)
            .filter_map(|group| {
                let members: Vec<String> = group
                    .members
                    .iter()
                    .filter_map(|member| member.path.to_str().map(str::to_owned))
                    .collect();
                (members.len() > 1).then_some(DuplicateGroup {
                    bytes: group.size,
                    members,
                })
            })
            .collect()
    }

    /// Plans moving the explicit `trash` copies to the Trash from this cached
    /// scan without rescanning, preserving core's changed-file and last-copy guards.
    pub(crate) fn prepare(self, trash: Vec<PathBuf>) -> Result<(Review, Request), String> {
        if trash.is_empty() {
            return Err(
                "Select at least one verified duplicate copy to move to the Trash; Monodrive never chooses which copy to keep automatically."
                    .into(),
            );
        }
        for path in &trash {
            absolute(path)?;
        }
        let cleanup =
            self.duplicates
                .cleanup(&trash)
                .map_err(|why| match self.duplicates.stopped {
                    Some(stop) => format!("{why}\n{}", stopped_scan(stop)),
                    None => why,
                })?;
        let moving: usize = cleanup.groups.iter().map(|group| group.trash.len()).sum();
        if moving == 0 {
            return Err("No verified duplicate copies to move to the Trash.".into());
        }

        let title = if moving == 1 {
            "Move 1 copy to the Trash?".into()
        } else {
            format!("Move {moving} copies to the Trash?")
        };
        let detail = format!(
            "Frees at least {} once the Trash is emptied. A copy that changed since it was read stays. Undo puts them back.",
            format_bytes(cleanup.frees)
        );
        let mut items = Vec::new();
        for group in &cleanup.groups {
            for seen in &group.trash {
                items.push(format!("Trash: {}", seen.path.display()));
            }
            for seen in &group.keep {
                items.push(format!("Keep: {}", seen.path.display()));
            }
        }
        let review = Review {
            renames: Vec::new(),
            folders: Vec::new(),
            title,
            detail,
            confirm: "Move to Trash".into(),
            items,
        };
        Ok((review, cleanup.request()))
    }

    /// Builds the Review Duplicates card without consuming the scan so
    /// cancelling returns to choosing copies.
    pub(crate) fn review_card(
        &self,
        trash: &[PathBuf],
    ) -> Result<(DupReviewData, Request), String> {
        if trash.is_empty() {
            return Err("Select at least one verified duplicate copy to move to the Trash.".into());
        }
        for path in trash {
            absolute(path)?;
        }
        let cleanup =
            self.duplicates
                .cleanup(trash)
                .map_err(|why| match self.duplicates.stopped {
                    Some(stop) => format!("{why}\n{}", stopped_scan(stop)),
                    None => why,
                })?;
        let moving: usize = cleanup.groups.iter().map(|group| group.trash.len()).sum();
        if moving == 0 {
            return Err("No verified duplicate copies to move to the Trash.".into());
        }
        let groups = cleanup
            .groups
            .iter()
            .map(|group| DupReviewGroup {
                trash: group
                    .trash
                    .iter()
                    .map(|seen| crate::changes::short_reason(&seen.path.display().to_string(), []))
                    .collect(),
                keep: group
                    .keep
                    .iter()
                    .map(|seen| crate::changes::short_reason(&seen.path.display().to_string(), []))
                    .collect(),
            })
            .collect();
        let data = DupReviewData {
            moving: moving as u64,
            frees: cleanup.frees,
            groups,
        };
        Ok((data, cleanup.request()))
    }
}

/// Evaluates `plan` without changing anything on disk and returns the exact
/// review summary and guarded `ops::Request` to submit on confirmation.
pub(crate) fn prepare(plan: Plan) -> Result<(Review, Request), String> {
    match plan {
        Plan::EmptyTrash => prepare_empty_trash(),
        Plan::Organize { folder } => prepare_organize(folder),
        Plan::BatchRename {
            paths,
            rule,
            skip_problems,
        } => prepare_batch_rename(paths, rule, skip_problems),
        Plan::SuggestNames {
            paths,
            sentence_case,
        } => {
            let style = if sentence_case {
                monodrive_core::naming::Style::Sentence
            } else {
                monodrive_core::naming::Style::Hyphens
            };
            let names = paths
                .iter()
                .map(|path| monodrive_core::naming::suggest(path, style).unwrap_or_default())
                .collect::<Vec<_>>();
            if names.iter().all(String::is_empty) {
                return Err("No names could be suggested for these files.".into());
            }
            prepare_batch_rename(paths, rename::Rule::Names { names }, false)
        }
        Plan::RemoveWorktree { repo, path } => prepare_remove_worktree(repo, path),
    }
}

pub(crate) fn select_folders(request: &mut Request, folders: &[PathBuf]) -> Result<(), String> {
    let Request::Organize { groups } = request else {
        return if folders.is_empty() {
            Ok(())
        } else {
            Err("This review has no folder choices.".into())
        };
    };
    if folders.is_empty() {
        return Err("Select at least one folder to organize.".into());
    }
    let chosen: HashSet<_> = folders.iter().map(|folder| folder.as_os_str()).collect();
    if !chosen.iter().all(|folder| {
        groups
            .iter()
            .any(|group| group.folder.as_os_str() == *folder)
    }) {
        return Err("Choose only folders from this review.".into());
    }
    groups.retain(|group| chosen.contains(group.folder.as_os_str()));
    Ok(())
}

fn prepare_empty_trash() -> Result<(Review, Request), String> {
    let home = disk::home_trash().ok_or_else(|| "Couldn't locate the Trash.".to_string())?;
    let volumes = volumes::list();
    empty_trash_from(&home, &volumes)
}

fn empty_trash_from(home: &Path, volumes: &[Volume]) -> Result<(Review, Request), String> {
    let mut trashes = ops::trashes(home, volumes);
    match std::fs::symlink_metadata(home) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "{}: isn't the Trash folder it was, so nothing was erased.",
                home.display()
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            trashes.retain(|dir| dir != home);
        }
        Err(e) => {
            let why =
                if cfg!(target_os = "macos") && e.kind() == std::io::ErrorKind::PermissionDenied {
                    format!("{e}. Monodrive needs Full Disk Access to read the Trash.")
                } else {
                    e.to_string()
                };
            return Err(format!("{}: {why}", home.display()));
        }
    }
    let items = ops::trash_items(&trashes)?;
    if items.is_empty() {
        return Err("The Trash is empty.".into());
    }
    let total = count(items.len(), "item");
    let hidden = items.iter().filter(|item| is_hidden_trash(item)).count();
    let detail = match hidden {
        0 => format!("{total} will be erased for good."),
        n => format!("{total}, including {n} hidden, will be erased for good."),
    };
    let listed = items
        .iter()
        .map(|item| item.path.display().to_string())
        .collect();
    let review = Review {
        renames: Vec::new(),
        folders: Vec::new(),
        title: "Empty the Trash?".into(),
        detail,
        confirm: "Empty Trash".into(),
        items: listed,
    };
    Ok((review, Request::EmptyTrash { items }))
}

fn is_hidden_trash(item: &TrashItem) -> bool {
    item.path
        .file_name()
        .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
}

fn prepare_organize(folder: PathBuf) -> Result<(Review, Request), String> {
    absolute(&folder)?;
    let proposal = organize::propose(&folder)?;
    if proposal.groups.is_empty() {
        return Err(format!("No rule places anything in {}.", folder.display()));
    }
    let mut items = Vec::new();
    let mut folders = Vec::with_capacity(proposal.groups.len());
    for group in &proposal.groups {
        folders.push(Destination {
            folder: group.folder.clone(),
            heading: items.len(),
        });
        items.push(format!(
            "{} · {}",
            group.name(),
            count(group.items.len(), "item")
        ));
        for member in &group.items {
            let name = member.path.file_name().and_then(|s| s.to_str()).ok_or(
                "Some file names can’t be displayed safely. Rename them before organizing.",
            )?;
            items.push(name.to_owned());
        }
    }
    let review = Review {
        renames: Vec::new(),
        title: format!("Organize “{}”?", paths::name(&folder)),
        detail: String::new(),
        confirm: "Organize".into(),
        items,
        folders,
    };
    Ok((
        review,
        Request::Organize {
            groups: proposal.groups,
        },
    ))
}

fn prepare_batch_rename(
    paths: Vec<PathBuf>,
    rule: rename::Rule,
    skip_problems: bool,
) -> Result<(Review, Request), String> {
    for path in &paths {
        absolute(path)?;
    }
    let plan = rename::Plan::new(&paths, &rule);
    let mut renames = Vec::new();
    let mut kept = 0;
    let mut skipped = 0;
    for row in &plan.rows {
        let (result, problem) = match &row.status {
            rename::Status::Ok => (row.name.clone(), false),
            rename::Status::Unchanged => {
                kept += 1;
                continue;
            }
            rename::Status::Invalid(why) | rename::Status::Collision(why) => {
                if !skip_problems {
                    return Err(format!("{}: {why}", paths::name(&row.path)));
                }
                skipped += 1;
                (why.clone(), true)
            }
        };
        renames.push(RenameRow {
            path: row.path.clone(),
            result,
            skipped: problem,
        });
    }
    let changing = renames.len() - skipped;
    if changing == 0 {
        return Err("Nothing to rename.".into());
    }
    let mut detail = Vec::new();
    if kept != 0 {
        detail.push(format!("{} unchanged.", count(kept, "item")));
    }
    if skipped != 0 {
        detail.push(format!(
            "{} skipped due to problems.",
            count(skipped, "item")
        ));
    }
    let review = Review {
        title: format!("Rename {}?", count(changing, "item")),
        detail: detail.join(" "),
        confirm: if skipped == 0 {
            "Rename".into()
        } else {
            format!("Rename {changing}")
        },
        folders: Vec::new(),
        items: Vec::new(),
        renames,
    };
    let request = Request::RenameMany {
        paths,
        rule,
        preview: Some(plan.fingerprint()),
        skip_problems,
    };
    Ok((review, request))
}

fn prepare_remove_worktree(repo: PathBuf, path: PathBuf) -> Result<(Review, Request), String> {
    absolute(&repo)?;
    absolute(&path)?;
    let git = Git::find()?;
    let removal = worktrees::removal(&git, &repo, &path)?;
    let common_dir = removal
        .registration
        .parent()
        .and_then(Path::parent)
        .filter(|dir| dir.is_absolute())
        .map(Path::to_path_buf)
        .unwrap_or(repo);

    let name = format!("\"{}\"", paths::name(&removal.worktree.path));
    let missing = removal.folder.is_none();
    let risk = &removal.risk;
    let branch_stays = removal
        .worktree
        .branch
        .as_ref()
        .map(|branch| format!("The branch {branch} stays."));
    let gone = "Its folder isn't where Git expects it, maybe on a drive that isn't connected, so only Git's registration of it goes to the Trash.";

    let (title, detail, confirm) = if missing && risk.is_empty() {
        (
            format!("Forget {name}?"),
            format!("{gone} Undo puts it back."),
            "Forget".into(),
        )
    } else if risk.is_empty() {
        let mut detail = "The folder goes to the Trash and Git forgets the worktree.".to_string();
        if let Some(stays) = &branch_stays {
            detail.push(' ');
            detail.push_str(stays);
        }
        detail.push_str(" Undo puts both back.");
        (
            format!("Move {name} to the Trash?"),
            detail,
            "Move to Trash".into(),
        )
    } else {
        let mut parts = Vec::new();
        if missing {
            parts.push(gone.to_string());
        }
        if risk.paths > 0 {
            let verb = if risk.paths == 1 { "goes" } else { "go" };
            parts.push(format!(
                "{} {verb} to the Trash with it.",
                count(risk.paths, "uncommitted change")
            ));
        }
        if risk.unpushed > 0 {
            let commits = count(risk.unpushed, "commit");
            parts.push(match &removal.worktree.branch {
                Some(branch) => {
                    format!("{commits} on {branch} that no other branch, tag or remote has.")
                }
                None => {
                    let them = if risk.unpushed == 1 { "it" } else { "them" };
                    format!(
                        "{commits} on no branch, tag or remote. Git may drop {them} at its next cleanup, and Undo can't bring {them} back after that."
                    )
                }
            });
        }
        if let Some(stays) = branch_stays {
            parts.push(stays);
        }
        parts.push("Undo puts it all back.".into());
        (
            format!("{name} holds work nothing else does"),
            parts.join(" "),
            if missing {
                "Forget Anyway".into()
            } else {
                "Move to Trash Anyway".into()
            },
        )
    };

    let mut items = Vec::new();
    if let Some(folder) = &removal.folder {
        items.push(format!("Worktree: {}", folder.display()));
    }
    items.push(format!(
        "Git registration: {}",
        removal.registration.display()
    ));
    items.extend(risk.files.iter().cloned());
    if risk.paths > risk.files.len() {
        items.push(format!(
            "and {} more uncommitted changes",
            risk.paths - risk.files.len()
        ));
    }
    items.extend(risk.commits.iter().map(ToString::to_string));
    if risk.unpushed > risk.commits.len() {
        items.push(format!(
            "and {} more unpushed commits",
            risk.unpushed - risk.commits.len()
        ));
    }

    let review = Review {
        renames: Vec::new(),
        folders: Vec::new(),
        title,
        detail,
        confirm,
        items,
    };
    let request = Request::RemoveWorktree {
        repo: common_dir,
        path: removal.worktree.path,
        confirmed: removal.risk,
        with_folder: removal.folder.is_some(),
    };
    Ok((review, request))
}

fn absolute(path: &Path) -> Result<(), String> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(format!("{}: paths must be absolute.", path.display()))
    }
}

fn count(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

fn format_bytes(size: u64) -> String {
    let bytes = size as f64;
    match size {
        0..1_000 => format!("{size} bytes"),
        1_000..1_000_000 => format!("{:.0} KB", bytes / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes / 1e6),
        _ => format!("{:.2} GB", bytes / 1e9),
    }
}

fn stopped_scan(stop: Stop) -> String {
    match stop {
        Stop::Deadline => "Scan stopped at its deadline.".into(),
        Stop::Budget => format!(
            "Stopped after {} files and folders; scan a smaller folder.",
            storage::MAX_ITEMS
        ),
        Stop::Cancelled => "Scan was cancelled.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn temp_canonical() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = paths::canonical(dir.path()).unwrap();
        (dir, root)
    }

    #[test]
    fn empty_trash_snapshots_exact_items_and_rejects_empty_or_symlink() {
        let (_dir, root) = temp_canonical();
        let missing = root.join("missing");
        assert!(empty_trash_from(&missing, &[]).is_err());

        let trash = root.join("Trash");
        std::fs::create_dir(&trash).unwrap();
        std::fs::write(trash.join(".DS_Store"), "finder").unwrap();
        assert_eq!(
            empty_trash_from(&trash, &[]).unwrap_err(),
            "The Trash is empty."
        );

        let visible = trash.join("old.txt");
        let hidden = trash.join(".secret");
        std::fs::write(&visible, "a").unwrap();
        std::fs::write(&hidden, "b").unwrap();

        let (review, request) = empty_trash_from(&trash, &[]).unwrap();
        std::fs::write(trash.join("new.txt"), "c").unwrap();

        assert_eq!(review.title, "Empty the Trash?");
        assert_eq!(review.confirm, "Empty Trash");
        assert!(review.detail.contains("2 items, including 1 hidden"));
        assert_eq!(review.items.len(), 2);

        let Request::EmptyTrash { items } = request else {
            panic!("expected EmptyTrash request");
        };
        let paths: Vec<&Path> = items.iter().map(|i| i.path.as_path()).collect();
        assert_eq!(paths, [hidden.as_path(), visible.as_path()]);
        assert_eq!(items[0].id, disk::id(&hidden).unwrap());
        assert_eq!(items[1].id, disk::id(&visible).unwrap());

        #[cfg(unix)]
        {
            let link = root.join("trash-link");
            std::os::unix::fs::symlink(&trash, &link).unwrap();
            let err = empty_trash_from(&link, &[]).unwrap_err();
            assert!(err.contains("isn't the Trash folder"), "{err}");
        }
    }

    #[test]
    fn organize_proposes_nonempty_groups_without_mutating_disk() {
        let (_dir, root) = temp_canonical();
        assert!(
            prepare(Plan::Organize {
                folder: PathBuf::from("relative")
            })
            .is_err()
        );

        let empty = root.join("empty");
        std::fs::create_dir(&empty).unwrap();
        std::fs::write(empty.join("mystery.xyz"), "data").unwrap();
        assert!(prepare(Plan::Organize { folder: empty }).is_err());

        let folder = root.join("downloads");
        std::fs::create_dir(&folder).unwrap();
        let photo = folder.join("a.jpg");
        let doc = folder.join("notes.pdf");
        let unplaced = folder.join("mystery.xyz");
        std::fs::write(&photo, "img").unwrap();
        std::fs::write(&doc, "pdf").unwrap();
        std::fs::write(&unplaced, "raw").unwrap();

        let (review, request) = prepare(Plan::Organize {
            folder: folder.clone(),
        })
        .unwrap();
        assert_eq!(review.confirm, "Organize");
        assert!(photo.exists() && doc.exists() && !folder.join("Images").exists());

        let Request::Organize { groups } = &request else {
            panic!("expected Organize request");
        };
        assert_eq!(groups.len(), 2);
        assert!(review.items.iter().any(|line| line.contains("a.jpg")));
        assert!(review.items.iter().any(|line| line.contains("notes.pdf")));

        assert_eq!(review.folders.len(), 2);
        let documents = &review.folders[0];
        assert_eq!(documents.folder, folder.join("Documents"));
        assert!(review.items[documents.heading].starts_with("Documents"));
        let reviewed = groups[0].clone();
        std::fs::write(folder.join("late.pdf"), "new").unwrap();
        std::fs::write(&doc, "changed since review").unwrap();
        let mut selected = request;
        assert!(select_folders(&mut selected, &[]).is_err());
        assert!(select_folders(&mut selected, &[folder.join("Other")]).is_err());
        select_folders(&mut selected, std::slice::from_ref(&documents.folder)).unwrap();
        let Request::Organize { groups } = selected else {
            unreachable!()
        };
        assert_eq!(groups, vec![reviewed]);
    }

    #[test]
    fn duplicates_scan_caches_verified_groups_and_preserves_core_guards() {
        let (_dir, root) = temp_canonical();
        let folder = root.join("dups");
        std::fs::create_dir(&folder).unwrap();
        let a = folder.join("a.bin");
        let b = folder.join("b.bin");
        let unique = folder.join("unique.bin");
        let same_size_diff = folder.join("same-size-diff.bin");
        let hardlink = folder.join("hardlink.bin");
        std::fs::write(&a, b"same-content-12345").unwrap();
        std::fs::write(&b, b"same-content-12345").unwrap();
        std::fs::write(&unique, b"different-content").unwrap();
        std::fs::write(&same_size_diff, b"same-size-diff-xyz").unwrap();
        std::fs::write(folder.join("empty-a.bin"), b"").unwrap();
        std::fs::write(folder.join("empty-b.bin"), b"").unwrap();
        std::fs::hard_link(&a, &hardlink).unwrap();

        #[cfg(unix)]
        let link = {
            let link = folder.join("link.bin");
            std::os::unix::fs::symlink(&b, &link).unwrap();
            link
        };

        #[cfg(target_os = "linux")]
        let utf8_only = {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;
            let non_utf8_ab = folder.join(OsString::from_vec(vec![0xff, b'-', b'a', b'b']));
            std::fs::write(&non_utf8_ab, b"same-content-12345").unwrap();
            let utf8_only = folder.join("utf8-only.bin");
            let non_utf8_pair = folder.join(OsString::from_vec(vec![0xfe, b'-', b'p', b'a']));
            std::fs::write(&utf8_only, b"paired-with-non-utf8").unwrap();
            std::fs::write(&non_utf8_pair, b"paired-with-non-utf8").unwrap();
            utf8_only
        };

        let progress = Progress::default();
        let scan = find_duplicates(&folder, &progress).unwrap();
        let groups = scan.groups();
        // `a.bin` and `hardlink.bin` share an inode; depending on directory
        // iteration order either path is kept alongside `b.bin`, never both.
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].bytes, 18);
        assert_eq!(groups[0].members.len(), 2);
        let a_str = a.to_str().unwrap().to_owned();
        let b_str = b.to_str().unwrap().to_owned();
        let hardlink_str = folder.join("hardlink.bin").to_str().unwrap().to_owned();
        assert!(groups[0].members.contains(&b_str));
        let keeper = if groups[0].members.contains(&a_str) {
            assert!(!groups[0].members.contains(&hardlink_str));
            a.clone()
        } else {
            assert!(groups[0].members.contains(&hardlink_str));
            folder.join("hardlink.bin")
        };
        let json = serde_json::to_value(&groups).unwrap();
        assert_eq!(json[0]["bytes"], 18);
        assert_eq!(json[0]["members"].as_array().unwrap().len(), 2);

        assert!(scan.prepare(Vec::new()).is_err());

        let scan = find_duplicates(&folder, &progress).unwrap();
        assert!(scan.prepare(vec![PathBuf::from("b.bin")]).is_err());

        let scan = find_duplicates(&folder, &progress).unwrap();
        assert!(scan.prepare(vec![keeper, b.clone()]).is_err());

        let scan = find_duplicates(&folder, &progress).unwrap();
        assert!(scan.prepare(vec![unique]).is_err());

        let scan = find_duplicates(&folder, &progress).unwrap();
        assert!(scan.prepare(vec![same_size_diff]).is_err());

        #[cfg(unix)]
        {
            let scan = find_duplicates(&folder, &progress).unwrap();
            assert!(scan.prepare(vec![link]).is_err());
        }

        #[cfg(target_os = "linux")]
        {
            let scan = find_duplicates(&folder, &progress).unwrap();
            assert!(scan.prepare(vec![utf8_only]).is_err());
        }

        let scan = find_duplicates(&folder, &progress).unwrap();
        let keeper_name = scan.groups()[0]
            .members
            .iter()
            .find(|m| *m != &b_str)
            .cloned()
            .unwrap();
        let keeper_path = PathBuf::from(&keeper_name);
        let keeper_file = keeper_path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let scanned_keeper = disk::stamp(&keeper_path).unwrap();
        let scanned_b = disk::stamp(&b).unwrap();

        let late = folder.join("late.bin");
        std::fs::write(&late, b"same-content-12345").unwrap();
        assert!(
            find_duplicates(&folder, &progress).unwrap().groups()[0]
                .members
                .contains(&late.to_str().unwrap().to_owned())
        );

        let scan_before_late = scan;
        std::fs::write(&b, b"edited-after-scan-longer").unwrap();
        let after_edit_b = disk::stamp(&b).unwrap();
        assert_ne!(scanned_b, after_edit_b);

        let (review, request) = scan_before_late
            .prepare(vec![b.clone(), b.clone()])
            .unwrap();
        assert_eq!(review.title, "Move 1 copy to the Trash?");
        assert_eq!(review.confirm, "Move to Trash");
        assert!(b.exists() && a.exists());
        assert!(
            review
                .items
                .iter()
                .any(|line| line.starts_with("Trash: ") && line.ends_with("b.bin"))
        );
        assert!(
            review
                .items
                .iter()
                .any(|line| line.starts_with("Keep: ") && line.ends_with(&keeper_file))
        );

        let Request::TrashDuplicates { groups } = request else {
            panic!("expected TrashDuplicates request");
        };
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].trash.len(), 1);
        assert_eq!(groups[0].trash[0].path, b);
        assert_eq!(groups[0].trash[0].found, scanned_b);
        assert_eq!(groups[0].keep.len(), 1);
        assert_eq!(groups[0].keep[0].path, keeper_path);
        assert_eq!(groups[0].keep[0].found, scanned_keeper);

        let scan = find_duplicates(&folder, &progress).unwrap();
        let late_only = folder.join("after-second-scan.bin");
        std::fs::write(&late_only, b"same-content-12345").unwrap();
        assert!(scan.prepare(vec![late_only]).is_err());
    }

    #[test]
    fn find_duplicates_respects_consent_cancellation_and_unverified_matches() {
        let (_dir, root) = temp_canonical();
        let folder = root.join("gated");
        std::fs::create_dir(&folder).unwrap();
        let a = folder.join("a.bin");
        let b = folder.join("b.bin");
        std::fs::write(&a, b"duplicate-bytes").unwrap();
        std::fs::write(&b, b"duplicate-bytes").unwrap();

        assert!(find_duplicates(Path::new("relative"), &Progress::default()).is_err());

        let cancelled = Progress::default();
        cancelled.cancel();
        let Err(err) = find_duplicates(&folder, &cancelled) else {
            panic!("expected cancelled scan to error");
        };
        assert_eq!(err, "Scan was cancelled.");

        let Err(err) = find_duplicates_in(&folder, &Progress::default(), |path| {
            sizes::leads_into(path, std::slice::from_ref(&folder))
        }) else {
            panic!("expected consent-gated folder to error");
        };
        assert_eq!(err, "Open this folder to grant access first.");

        #[cfg(unix)]
        {
            let link = root.join("link-to-gated");
            std::os::unix::fs::symlink(&folder, &link).unwrap();
            let Err(err) = find_duplicates_in(&link, &Progress::default(), |path| {
                sizes::leads_into(path, std::slice::from_ref(&folder))
            }) else {
                panic!("expected symlink into consent-gated folder to error");
            };
            assert_eq!(err, "Open this folder to grant access first.");
        }

        let report = storage::scan(&folder, &Progress::default(), None).unwrap();
        let partial = report.duplicates(&|_| true, &cancelled, None);
        assert_eq!(partial.groups.len(), 1);
        assert_eq!(partial.groups[0].matched, Match::Size);
        let unverified = DuplicateScan {
            duplicates: partial,
        };
        assert!(unverified.groups().is_empty());
        let err = unverified.prepare(vec![b]).unwrap_err();
        assert!(
            err.contains("not a verified duplicate in this scan."),
            "{err}"
        );
        assert!(err.contains("Scan was cancelled."), "{err}");
    }

    #[test]
    fn batch_rename_carries_fingerprint_and_enforces_problems_guard() {
        let (_dir, root) = temp_canonical();
        let a = root.join("draft_1.txt");
        let b = root.join("draft_2.txt");
        let taken = root.join("final_2.txt");
        std::fs::write(&a, "one").unwrap();
        std::fs::write(&b, "two").unwrap();
        std::fs::write(&taken, "existing").unwrap();

        let replace = |find: &str, with: &str| rename::Rule::Replace {
            find: find.into(),
            with: with.into(),
            case_sensitive: false,
            extension: false,
        };

        assert!(
            prepare(Plan::BatchRename {
                paths: vec![a.clone()],
                rule: replace("nomatch", "x"),
                skip_problems: false,
            })
            .is_err()
        );

        let err = prepare(Plan::BatchRename {
            paths: vec![a.clone(), b.clone()],
            rule: replace("draft", "final"),
            skip_problems: false,
        })
        .unwrap_err();
        assert!(err.contains("final_2.txt already exists"), "{err}");

        let (review, request) = prepare(Plan::BatchRename {
            paths: vec![a.clone(), b.clone()],
            rule: replace("draft", "final"),
            skip_problems: true,
        })
        .unwrap();
        assert_eq!(review.title, "Rename 1 item?");
        assert_eq!(review.confirm, "Rename 1");
        assert!(review.detail.contains("1 item skipped due to problems"));
        assert!(
            review
                .renames
                .iter()
                .any(|r| r.result == "final_1.txt" && !r.skipped)
        );
        assert!(review.renames.iter().any(|r| r.skipped));
        assert!(a.exists() && !root.join("final_1.txt").exists());

        let Request::RenameMany {
            preview: Some(fp1),
            skip_problems: true,
            ..
        } = request
        else {
            panic!("expected fingerprinted RenameMany request");
        };

        std::fs::write(&a, "one-modified").unwrap();
        let (_, request2) = prepare(Plan::BatchRename {
            paths: vec![a, b],
            rule: replace("draft", "final"),
            skip_problems: true,
        })
        .unwrap();
        let Request::RenameMany {
            preview: Some(fp2), ..
        } = request2
        else {
            panic!("expected fingerprinted RenameMany request");
        };
        assert_ne!(fp1, fp2);
    }

    #[test]
    fn batch_rename_wire_shapes_support_case_extension_format_and_names() {
        let (_dir, root) = temp_canonical();
        let a = root.join("Draft.TXT");
        let b = root.join("notes.txt");
        std::fs::write(&a, "one").unwrap();
        std::fs::write(&b, "two").unwrap();

        let plan: Plan = serde_json::from_value(serde_json::json!({
            "BatchRename": {
                "paths": [a, b],
                "rule": {
                    "type": "replace",
                    "find": "TXT",
                    "with": "md",
                    "case_sensitive": true,
                    "extension": true
                },
                "skip_problems": false
            }
        }))
        .unwrap();
        let (review, _) = prepare(plan).unwrap();
        assert_eq!(review.renames.len(), 1);
        assert_eq!(review.renames[0].path, a);
        assert_eq!(review.renames[0].result, "Draft.md");

        let plan: Plan = serde_json::from_value(serde_json::json!({
            "BatchRename": {
                "paths": [a, b],
                "skip_problems": false,
                "rule": {
                    "type": "format",
                    "name": "Trip",
                    "start": 7,
                    "digits": 3,
                    "place": "before"
                }
            }
        }))
        .unwrap();
        let (review, _) = prepare(plan).unwrap();
        assert_eq!(review.renames.len(), 2);
        assert_eq!(review.renames[0].result, "007 Trip.TXT");
        assert_eq!(review.renames[1].result, "008 Trip.txt");

        let plan: Plan = serde_json::from_value(serde_json::json!({
            "BatchRename": {
                "paths": [a, b],
                "skip_problems": false,
                "rule": {
                    "type": "names",
                    "names": ["invoice-4471.txt", ""]
                }
            }
        }))
        .unwrap();
        let (review, _) = prepare(plan).unwrap();
        assert_eq!(review.renames.len(), 1);
        assert_eq!(review.renames[0].result, "invoice-4471.txt");
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn remove_worktree_honors_core_guards_and_captures_risk() {
        if Git::find().is_err() {
            return;
        }
        let (_dir, root) = temp_canonical();
        let main = root.join("repo");
        let linked = root.join("wt-feature");
        std::fs::create_dir(&main).unwrap();
        git_ok(&main, &["init", "-b", "main"]);
        std::fs::write(main.join("README.md"), "hello\n").unwrap();
        git_ok(&main, &["add", "README.md"]);
        git_ok(&main, &["commit", "-m", "initial"]);
        git_ok(
            &main,
            &["worktree", "add", "-b", "feature", linked.to_str().unwrap()],
        );

        assert!(
            prepare(Plan::RemoveWorktree {
                repo: main.clone(),
                path: main.clone(),
            })
            .is_err()
        );

        let (review, request) = prepare(Plan::RemoveWorktree {
            repo: main.clone(),
            path: linked.clone(),
        })
        .unwrap();
        assert_eq!(review.confirm, "Move to Trash");
        assert!(review.detail.contains("The branch feature stays."));
        let Request::RemoveWorktree {
            repo,
            path,
            confirmed,
            with_folder,
        } = request
        else {
            panic!("expected RemoveWorktree request");
        };
        assert_eq!(repo, main.join(".git"));
        assert_eq!(path, linked);
        assert!(confirmed.is_empty());
        assert!(with_folder);

        std::fs::write(linked.join("solo.txt"), "commit me\n").unwrap();
        git_ok(&linked, &["add", "solo.txt"]);
        git_ok(&linked, &["commit", "-m", "lone work"]);
        std::fs::write(linked.join("dirty.txt"), "untracked\n").unwrap();

        let (review, request) = prepare(Plan::RemoveWorktree {
            repo: main.clone(),
            path: linked.clone(),
        })
        .unwrap();
        assert_eq!(review.confirm, "Move to Trash Anyway");
        assert!(review.detail.contains("1 uncommitted change"));
        assert!(review.detail.contains("1 commit on feature"));
        assert!(review.items.iter().any(|l| l.contains("dirty.txt")));
        assert!(review.items.iter().any(|l| l.contains("lone work")));
        let Request::RemoveWorktree { confirmed, .. } = request else {
            panic!("expected RemoveWorktree request");
        };
        assert_eq!(confirmed.paths, 1);
        assert_eq!(confirmed.unpushed, 1);

        git_ok(
            &main,
            &[
                "worktree",
                "lock",
                "--reason",
                "busy",
                linked.to_str().unwrap(),
            ],
        );
        let err = prepare(Plan::RemoveWorktree {
            repo: main.clone(),
            path: linked.clone(),
        })
        .unwrap_err();
        assert!(err.contains("locked by Git: busy"), "{err}");
        git_ok(&main, &["worktree", "unlock", linked.to_str().unwrap()]);

        let parked = root.join("parked-away");
        std::fs::rename(&linked, &parked).unwrap();
        let (review, request) = prepare(Plan::RemoveWorktree {
            repo: main,
            path: linked,
        })
        .unwrap();
        assert_eq!(review.confirm, "Forget Anyway");
        let Request::RemoveWorktree {
            with_folder,
            confirmed,
            ..
        } = request
        else {
            panic!("expected RemoveWorktree request");
        };
        assert!(!with_folder);
        assert_eq!(confirmed.unpushed, 1);
    }
}
