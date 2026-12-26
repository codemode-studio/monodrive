//! The overview tool. `app/mcp_overview.blood` is the Blood desktop's.

use super::space::deadline;
use super::{Call, bytes};
use crate::cloud;
use crate::mcp::contract::{Reply, ToolError, shown};
use crate::mcp::session::Session;
use crate::overview::{self, LocationKind};
use crate::storage::{self, Report};
use crate::worktrees::Git;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::time::Instant;

/// Keeps `report` as its volume's last scan, when it's of a whole drive.
pub(super) fn keep_scan(session: &Session, report: &Report) {
    let volumes = (session.volumes)();
    if let Some(volume) = overview::volume_at(&volumes, &report.root().path) {
        let _ = overview::record_scan(&session.overview_env(), volume, report, overview::now());
    }
}

const fn overview_timeout() -> u64 {
    5
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Overview {
    #[serde(default = "overview_timeout")]
    timeout_seconds: u64,
}

#[derive(Serialize, JsonSchema)]
pub struct Disk {
    pub name: String,
    pub free: u64,
    pub total: u64,
    pub low: bool,
    /// What emptying the Trash would free, once measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trash: Option<u64>,
    /// What its used space is made of, as the window's bar shows it; Other
    /// holds what isn't measured yet.
    pub used_by: Vec<UsedBy>,
}

#[derive(Serialize, JsonSchema)]
pub struct UsedBy {
    pub kind: String,
    pub on_disk: u64,
}

#[derive(Serialize, JsonSchema)]
pub struct Suggestion {
    /// The folder to move to the Trash. Empty for clean worktrees, which
    /// `worktrees` lists.
    pub path: String,
    /// What trashing it frees once the Trash is emptied, at least.
    pub frees: u64,
    pub title: String,
    pub why: String,
    /// Clean worktrees, to remove one at a time with remove_worktree.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub worktrees: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct Spot {
    pub group: String,
    pub path: String,
    pub location: String,
    /// Absent until measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_disk: Option<u64>,
}

#[derive(Serialize, JsonSchema)]
pub struct Location {
    pub name: String,
    /// drive, share or sftp.
    pub kind: String,
    pub connected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// On disk at its last scan; absent when never scanned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scanned: Option<u64>,
}

#[derive(Serialize, JsonSchema)]
pub struct Overviewed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk: Option<Disk>,
    pub suggestions: Vec<Suggestion>,
    pub stuff: Vec<Spot>,
    pub locations: Vec<Location>,
    /// Some folders aren't measured yet; ask again with a longer timeout.
    pub partial: bool,
}

impl Call for Overview {
    type Out = Overviewed;

    fn run(self, session: &mut Session) -> Result<Reply<Overviewed>, ToolError> {
        let env = session.overview_env();
        let end = deadline(self.timeout_seconds);
        let progress = storage::Progress::default();
        let volumes = (session.volumes)();
        let read = |now| {
            let connected = |id: &str| session.remote.is_connected(id);
            overview::read(&env, &volumes, &cloud::folders(&env.home), &connected, now)
        };
        // Only an index this session already started: looking at the
        // Overview must never start one.
        let index = session.started_index();
        let git = Git::find().ok();
        if let Some(index) = index {
            let _ = overview::discover(&env, git.as_ref(), |name, limit| index.find(name, limit));
        }
        // Worktrees are worth asking Git about only when suggestions show.
        // Without the index, those registered or clean last time are asked
        // about again.
        let low = read(overview::now()).headline.is_some_and(|disk| disk.low);
        if let (true, Some(git)) = (low, &git) {
            let _ = overview::check_worktrees(&env, git, |name, limit| match index {
                Some(index) => index.find(name, limit),
                None => Err("The index isn't running.".to_string()),
            });
        }
        let now = overview::now();
        for folder in read(now).due {
            if end.is_some_and(|end| Instant::now() >= end) {
                break;
            }
            overview::measure(&env, &folder, &progress, end, now);
        }
        let about = read(now);
        let text = overview_text(&about, now);
        let measured = |size: &Option<overview::Measured>| size.as_ref().map(|size| size.on_disk);
        let data = Overviewed {
            disk: about.headline.as_ref().map(|disk| Disk {
                name: disk.name.clone(),
                free: disk.free,
                total: disk.total,
                low: disk.low,
                trash: disk.trash.map(|trash| trash.unshared),
                used_by: about
                    .parts()
                    .into_iter()
                    .map(|(part, on_disk)| UsedBy {
                        kind: part.name().to_string(),
                        on_disk,
                    })
                    .collect(),
            }),
            suggestions: about
                .suggestions
                .iter()
                .map(|suggestion| Suggestion {
                    path: suggestion.trash().map_or_else(String::new, shown),
                    frees: suggestion.size.unshared,
                    title: suggestion.title(),
                    why: suggestion.why(),
                    worktrees: suggestion
                        .worktrees()
                        .iter()
                        .map(|path| shown(path))
                        .collect(),
                })
                .collect(),
            stuff: about
                .stuff
                .iter()
                .flat_map(|group| {
                    group.spots.iter().map(|spot| Spot {
                        group: group.name.clone(),
                        path: shown(&spot.path),
                        location: spot.location.clone(),
                        on_disk: measured(&spot.size),
                    })
                })
                .collect(),
            locations: about
                .locations
                .iter()
                .map(|location| Location {
                    name: location.name.clone(),
                    kind: location_kind(&location.kind).into(),
                    connected: location.connected,
                    free: location.capacity.map(|(_, free)| free),
                    total: location.capacity.map(|(total, _)| total),
                    scanned: location.scan.as_ref().map(|scan| scan.total.on_disk),
                })
                .collect(),
            partial: !about.due.is_empty(),
        };
        Ok(Reply::new(text, data))
    }
}

fn location_kind(kind: &LocationKind) -> &'static str {
    match kind {
        LocationKind::Drive | LocationKind::Disconnected => "drive",
        LocationKind::Share { .. } => "share",
        LocationKind::Sftp { .. } => "sftp",
    }
}

/// The Overview in lines: the startup disk, then each section that has anything.
fn overview_text(about: &overview::Overview, now: u64) -> String {
    let mut out = String::new();
    let aged = |size: &overview::Measured| {
        let short = if size.complete { "" } else { " at least" };
        match size.age(now) {
            Some(age) => format!("{short} {} on disk, {age}", bytes(size.on_disk)),
            None => format!("{short} {} on disk", bytes(size.on_disk)),
        }
    };
    if let Some(disk) = &about.headline {
        let _ = write!(
            out,
            "{}: {} free of {}",
            disk.name,
            bytes(disk.free),
            bytes(disk.total)
        );
        if disk.low {
            out.push_str(", low");
        }
        if let Some(trash) = disk.trash.filter(|trash| trash.unshared >= 1_000_000) {
            let short = if trash.complete { "" } else { "at least " };
            let _ = write!(
                out,
                ", {short}{} more after emptying the Trash",
                bytes(trash.unshared)
            );
            if let Some(age) = trash.age(now) {
                let _ = write!(out, " ({age})");
            }
        }
        out.push('\n');
        let parts: Vec<String> = about
            .parts()
            .into_iter()
            .map(|(part, on_disk)| format!("{} {}", part.name(), bytes(on_disk)))
            .collect();
        if !parts.is_empty() {
            let _ = writeln!(out, "used by: {}", parts.join(", "));
        }
    }
    if !about.suggestions.is_empty() {
        out.push_str("suggestions:\n");
    }
    for suggestion in &about.suggestions {
        let short = if suggestion.size.complete {
            ""
        } else {
            "at least "
        };
        let age = suggestion
            .size
            .age(now)
            .map_or(String::new(), |age| format!(", {age}"));
        let what = suggestion.trash().map_or_else(
            || "worktrees".to_string(),
            |path| path.display().to_string(),
        );
        let _ = writeln!(
            out,
            "frees {short}{}{age} {what}: {}. {}",
            bytes(suggestion.size.unshared),
            suggestion.title(),
            suggestion.why()
        );
        for worktree in suggestion.worktrees() {
            let _ = writeln!(out, "  {}", worktree.display());
        }
    }
    if !about.stuff.is_empty() {
        out.push_str("stuff:\n");
    }
    for group in &about.stuff {
        for spot in &group.spots {
            let size = spot.size.as_ref().map_or(" not measured".to_string(), aged);
            let _ = writeln!(
                out,
                "{}/ ({}, on {}):{size}",
                spot.path.display(),
                group.name,
                spot.location
            );
        }
    }
    if !about.locations.is_empty() {
        out.push_str("locations:\n");
    }
    for location in &about.locations {
        let state = if location.connected {
            "connected"
        } else {
            "not connected"
        };
        let _ = write!(
            out,
            "{} ({}): {state}",
            location.name,
            location_kind(&location.kind)
        );
        if let Some((total, free)) = location.capacity {
            let _ = write!(out, ", {} free of {}", bytes(free), bytes(total));
        }
        match &location.scan {
            Some(scan) => {
                let _ = writeln!(out, ", last scan{}", aged(&scan.total));
                for row in &scan.rows {
                    let _ = writeln!(out, "{}/:{}", row.path.display(), aged(&row.size));
                }
            }
            None if location.mount.is_some() => out.push_str(", not scanned\n"),
            None => out.push('\n'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn clean_worktrees_print_each_path_for_remove_worktree() {
        let size = overview::Measured {
            on_disk: 3_000_000_000,
            unshared: 3_000_000_000,
            at: 0,
            complete: false,
        };
        let worktrees = vec![PathBuf::from("/w/app-a"), PathBuf::from("/w/lib-b")];
        let about = overview::Overview {
            suggestions: vec![overview::Suggestion {
                evidence: overview::Evidence::Worktrees {
                    worktrees: worktrees.clone(),
                    repositories: vec!["app".into(), "lib".into()],
                },
                folders: vec![(worktrees[0].clone(), size)],
                size,
            }],
            ..overview::Overview::default()
        };
        assert_eq!(
            overview_text(&about, 0),
            "suggestions:\n\
             frees at least 3.0 GB worktrees: Remove 2 clean worktrees. Measured 1 of 2. No changes or commits only they hold. In app and lib.\n  \
             /w/app-a\n  /w/lib-b\n"
        );
    }
}
