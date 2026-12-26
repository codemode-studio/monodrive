//! Overview and Worktrees adapter over `monodrive_core`.
//! Reads volume metadata, saved totals and registered worktrees off the UI thread without starting the index.

use monodrive_core::Origin;
use monodrive_core::cloud::{self, CloudFolder};
use monodrive_core::disk;
use monodrive_core::index::Index;
use monodrive_core::ops;
use monodrive_core::overview::{
    self, Env, Evidence, Group, Kind, Location, LocationKind, Measured, Overview, Part,
};
use monodrive_core::paths;
use monodrive_core::places::{self, Availability, Registration};
use monodrive_core::sizes;
use monodrive_core::storage::Progress;
use monodrive_core::volumes::{self, Volume};
use monodrive_core::worktrees::{self, Git, Inventory, State, Worktree};
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const BUCKET_ROWS: usize = 12;
const UPDATE_BATCH: usize = 4;
const UPDATE_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) enum SpotAction {
    Open,
    Cleanup,
    EmptyTrash,
    Worktrees,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Storage {
    pub(crate) capacity: u64,
    pub(crate) free: u64,
    pub(crate) trash: u64,
    pub(crate) sections: Vec<Section>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Section {
    pub(crate) title: String,
    pub(crate) rows: Vec<Spot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Spot {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) detail: String,
    pub(crate) bytes: Option<u64>,
    pub(crate) action: SpotAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Tree {
    pub(crate) repo: String,
    pub(crate) common_dir: String,
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) branch: String,
    pub(crate) detail: String,
    pub(crate) removable: bool,
}

pub(crate) fn overview() -> Result<Storage, String> {
    let env = overview_env()?;
    let volumes = volumes::list();
    let cloud = cloud::folders(&env.home);
    Ok(overview_with(&env, &volumes, &cloud, overview::now()))
}

pub(crate) fn measure_overview(
    progress: &Progress,
    update: impl Fn(Storage),
) -> Result<(), String> {
    if progress.is_cancelled() {
        return Ok(());
    }
    let env = overview_env()?;
    let volumes = volumes::list();
    let cloud = cloud::folders(&env.home);
    measure_overview_with(
        &env,
        &volumes,
        &cloud,
        progress,
        sizes::needs_consent,
        overview::now,
        update,
    )
}

pub(crate) fn check_cleanup(path: &Path) -> Result<String, String> {
    check_cleanup_in(&overview_env()?, path)
}

pub(crate) fn clean(path: &Path, client: &mut ops::Client) -> Result<ops::Outcome, String> {
    clean_in(&overview_env()?, path, client)
}

pub(crate) fn worktrees() -> Result<Vec<Tree>, String> {
    let repos = user_store()?.repositories()?;
    if repos.is_empty() {
        return Ok(Vec::new());
    }
    let git = Git::find()?;
    Ok(worktrees_from(&git, &repos, home_dir().as_deref()))
}

pub(crate) fn register(folder: &Path) -> Result<(), String> {
    let store = user_store()?;
    let git = Git::find()?;
    worktrees::register(&git, &store, folder).map(|_| ())
}

fn user_store() -> Result<places::Store, String> {
    places::Store::user().ok_or_else(|| "Couldn't locate Monodrive's data folder.".to_string())
}

fn overview_env() -> Result<Env, String> {
    let home = home_dir().ok_or_else(|| "Couldn't locate the home folder.".to_string())?;
    let trash =
        disk::home_trash().ok_or_else(|| "Couldn't locate the Trash folder.".to_string())?;
    Ok(Env {
        root: paths::startup_disk(),
        ..Env::new(home, trash, user_store()?)
    })
}

fn require_absolute(path: &Path) -> Result<(), String> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(format!("{}: paths must be absolute.", path.display()))
    }
}

fn check_cleanup_in(env: &Env, path: &Path) -> Result<String, String> {
    require_absolute(path)?;
    match overview::check(env, path)? {
        Evidence::BuildOutput { project } => Ok(format!(
            "Move {project}'s build folder to the Trash. Tagged as a cache; the next build makes it again. Undo puts it back."
        )),
        Evidence::ToolCache { tool } => Ok(format!(
            "Move {tool}'s cache to the Trash. {tool} downloads it again when it needs it. Undo puts it back."
        )),
        Evidence::Worktrees { .. } => Err(format!(
            "{} must be removed from Worktrees.",
            path.display()
        )),
    }
}

fn clean_in(env: &Env, path: &Path, client: &mut ops::Client) -> Result<ops::Outcome, String> {
    require_absolute(path)?;
    let outcome = overview::clean(env, path, Origin::Window, client)?;
    if outcome.failures().next().is_none() {
        overview::forget(env, path);
    }
    Ok(outcome)
}

fn measure_overview_with(
    env: &Env,
    volumes: &[Volume],
    cloud: &[CloudFolder],
    progress: &Progress,
    needs_consent: impl Fn(&Path) -> bool,
    now: impl Fn() -> u64,
    update: impl Fn(Storage),
) -> Result<(), String> {
    if progress.is_cancelled() {
        return Ok(());
    }
    let initial_now = now();
    let initial = overview::read(env, volumes, cloud, &|_| false, initial_now);
    let mut seen = HashSet::new();
    let due: Vec<PathBuf> = initial
        .due
        .iter()
        .filter(|path| seen.insert((*path).clone()))
        .filter(|path| !is_gated_or_offline(path, volumes, &needs_consent))
        .cloned()
        .collect();

    if due.is_empty() {
        if !progress.is_cancelled() {
            update(storage_from(env, initial, initial_now));
        }
        return Ok(());
    }

    let mut emitted = 0usize;
    let mut pending = 0usize;
    let mut last_emit = Instant::now();

    for folder in &due {
        if progress.is_cancelled() {
            return Ok(());
        }
        let measured =
            cloud::without_downloads(|| overview::measure(env, folder, progress, None, now()));
        if measured.is_some() && !progress.is_cancelled() {
            pending += 1;
            if pending >= UPDATE_BATCH || last_emit.elapsed() >= UPDATE_INTERVAL {
                update(overview_with(env, volumes, cloud, now()));
                emitted += 1;
                pending = 0;
                last_emit = Instant::now();
            }
        }
    }
    if !progress.is_cancelled() {
        if pending > 0 {
            update(overview_with(env, volumes, cloud, now()));
        } else if emitted == 0 {
            update(storage_from(env, initial, initial_now));
        }
    }

    Ok(())
}

// Check consent and volume boundaries before canonicalizing so gated or network paths are never touched.
fn is_gated_or_offline(
    folder: &Path,
    volumes: &[Volume],
    needs_consent: &impl Fn(&Path) -> bool,
) -> bool {
    let off_startup =
        |path: &Path| volumes::holding(volumes, path).is_some_and(|v| !v.startup || v.network);
    if needs_consent(folder) || off_startup(folder) || cloud::refuse_placeholder(folder).is_err() {
        return true;
    }
    let Ok(real) = paths::canonical(folder) else {
        return true;
    };
    let Ok(meta) = std::fs::symlink_metadata(&real) else {
        return true;
    };
    if !meta.is_dir() || !cloud::Availability::of(&meta).is_local() {
        return true;
    }
    real != folder && (needs_consent(&real) || off_startup(&real))
}

fn overview_with(env: &Env, volumes: &[Volume], cloud: &[CloudFolder], now: u64) -> Storage {
    storage_from(
        env,
        overview::read(env, volumes, cloud, &|_| false, now),
        now,
    )
}

fn storage_from(env: &Env, about: Overview, now: u64) -> Storage {
    let capacity = about.headline.as_ref().map_or(0, |disk| disk.total);
    let free = about.headline.as_ref().map_or(0, |disk| disk.free);
    let trash_measured = about.headline.as_ref().and_then(|disk| disk.trash);
    let trash = trash_measured.map_or(0, |t| t.unshared);
    let mut sections = Vec::new();

    let mut free_rows = Vec::new();
    for suggestion in &about.suggestions {
        let (path, action) = match suggestion.trash() {
            Some(dir) => match utf8_path(dir) {
                Some(path) => (path, SpotAction::Cleanup),
                None => continue,
            },
            None => (String::new(), SpotAction::Worktrees),
        };
        free_rows.push(Spot {
            name: suggestion.title(),
            path,
            detail: with_measured(suggestion.why(), suggestion.size, now),
            bytes: Some(suggestion.size.unshared),
            action,
        });
    }
    if let Some(trash_size) = trash_measured.filter(|t| t.unshared > 0)
        && let Some(trash_path) = utf8_path(&env.trash)
    {
        free_rows.push(Spot {
            name: "Items in the Trash".to_string(),
            path: trash_path,
            detail: with_measured(
                "Emptying the Trash gives their space back.".to_string(),
                trash_size,
                now,
            ),
            bytes: Some(trash_size.unshared),
            action: SpotAction::EmptyTrash,
        });
    }
    if !free_rows.is_empty() {
        sections.push(Section {
            title: "Free up".to_string(),
            rows: free_rows,
        });
    }

    let part_totals = about.parts();
    let mut kind_sections: Vec<(Kind, Option<u64>, Section)> = Vec::new();
    for kind in [
        Kind::Documents,
        Kind::Projects,
        Kind::Pictures,
        Kind::Media,
        Kind::Cloud,
        Kind::Apps,
        Kind::Developer,
        Kind::System,
    ] {
        let mut rows = Vec::new();
        if kind == Kind::System
            && let Some(system_bytes) = about
                .headline
                .as_ref()
                .and_then(|disk| disk.system)
                .filter(|&bytes| bytes > 0)
        {
            rows.push(Spot {
                name: kind.name().to_string(),
                path: String::new(),
                detail: "System volumes".to_string(),
                bytes: Some(system_bytes),
                action: SpotAction::None,
            });
        }
        for group in about.stuff.iter().filter(|group| group.kind == kind) {
            push_group_spots(&mut rows, group, now);
        }
        if rows.is_empty() {
            continue;
        }
        rows.sort_by(|a, b| {
            b.bytes
                .cmp(&a.bytes)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.path.cmp(&b.path))
        });
        let total = part_totals
            .iter()
            .find_map(|(part, bytes)| (*part == Part::Kind(kind)).then_some(*bytes))
            .or_else(|| {
                rows.iter()
                    .filter_map(|row| row.bytes)
                    .reduce(|acc, bytes| acc.saturating_add(bytes))
            });
        kind_sections.push((
            kind,
            total,
            Section {
                title: kind.name().to_string(),
                rows,
            },
        ));
    }
    kind_sections.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    sections.extend(kind_sections.into_iter().map(|(_, _, section)| section));

    let location_rows: Vec<Spot> = about
        .locations
        .iter()
        .filter_map(|location| location_spot(location, now))
        .collect();
    if !location_rows.is_empty() {
        sections.push(Section {
            title: "Other locations".to_string(),
            rows: location_rows,
        });
    }

    Storage {
        capacity,
        free,
        trash,
        sections,
    }
}

fn push_group_spots(rows: &mut Vec<Spot>, group: &Group, now: u64) {
    let bucket = matches!(
        group.name.as_str(),
        "Applications" | "App data" | "Developer tools" | "Hidden folders" | "System files"
    );
    let limit = if bucket { BUCKET_ROWS } else { usize::MAX };
    for spot in group.spots.iter().take(limit) {
        let (path, action) = if spot.reachable {
            match utf8_path(&spot.path) {
                Some(path) => (path, SpotAction::Open),
                None => continue,
            }
        } else {
            (String::new(), SpotAction::None)
        };
        let name = if bucket {
            utf8_name(&spot.path).unwrap_or_else(|| group.name.clone())
        } else {
            group.name.clone()
        };
        let mut parts = vec![if bucket {
            group.name.clone()
        } else {
            spot.location.clone()
        }];
        if !spot.reachable {
            parts.push("not connected".to_string());
        }
        push_measurement_notes(&mut parts, spot.size, now);
        rows.push(Spot {
            name,
            path,
            detail: parts.join(" · "),
            bytes: spot.size.map(|size| size.on_disk),
            action,
        });
    }
}

fn location_spot(location: &Location, now: u64) -> Option<Spot> {
    let path = match &location.mount {
        Some(mount) => utf8_path(mount)?,
        None => String::new(),
    };
    let action = if location.connected && !path.is_empty() {
        SpotAction::Open
    } else {
        SpotAction::None
    };
    let kind = match &location.kind {
        LocationKind::Drive | LocationKind::Disconnected => "Drive",
        LocationKind::Share { .. } => "Network share",
        LocationKind::Sftp { .. } => "SFTP",
    };
    let mut parts = vec![kind.to_string()];
    if !location.connected {
        parts.push("not connected".to_string());
    } else if matches!(location.kind, LocationKind::Sftp { .. }) {
        parts.push("connected".to_string());
    }
    if let Some((total, free)) = location.capacity {
        parts.push(format!(
            "{} free of {}",
            format_bytes(free),
            format_bytes(total)
        ));
    }
    if let Some(scan) = &location.scan {
        parts.push("scanned".to_string());
        push_measurement_notes(&mut parts, Some(scan.total), now);
    }
    let bytes = location
        .scan
        .as_ref()
        .map(|scan| scan.total.on_disk)
        .or_else(|| {
            location
                .capacity
                .map(|(total, free)| total.saturating_sub(free))
        });
    Some(Spot {
        name: location.name.clone(),
        path,
        detail: parts.join(" · "),
        bytes,
        action,
    })
}

fn worktrees_from(git: &Git, repos: &[Registration], home: Option<&Path>) -> Vec<Tree> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for reg in repos {
        if !seen.insert(reg.common_dir.clone()) {
            continue;
        }
        match reg.resolve() {
            Availability::Unavailable(why) => rows.extend(unavailable_tree(reg, why)),
            Availability::Available(_) => match worktrees::list(git, &reg.common_dir) {
                Ok(inventory) => {
                    let repo = inventory_repo_name(&inventory, reg);
                    rows.extend(
                        inventory
                            .worktrees
                            .iter()
                            .filter_map(|wt| tree_of(&inventory, wt, &repo, home)),
                    );
                }
                Err(why) => rows.extend(unavailable_tree(reg, why)),
            },
        }
    }
    rows
}

fn unavailable_tree(reg: &Registration, why: String) -> Option<Tree> {
    let path = utf8_path(&reg.path)?;
    let name = utf8_name(&reg.path).unwrap_or_else(|| path.clone());
    let repo = repo_name_for(&reg.path, &reg.common_dir);
    Some(Tree {
        common_dir: utf8_path(&reg.common_dir)?,
        repo,
        path,
        name,
        branch: String::new(),
        detail: why,
        removable: false,
    })
}

fn tree_of(
    inventory: &Inventory,
    worktree: &Worktree,
    repo: &str,
    home: Option<&Path>,
) -> Option<Tree> {
    let path = utf8_path(&worktree.path)?;
    let name = utf8_name(&worktree.path).unwrap_or_else(|| path.clone());
    let branch = match (&worktree.branch, &worktree.head, worktree.bare) {
        (Some(branch), _, _) => branch.clone(),
        (None, _, true) => "bare".to_string(),
        (None, Some(head), false) => format!("detached at {}", short_oid(head)),
        (None, None, false) => "no commits".to_string(),
    };
    let removable_check = worktrees::removal_registration(inventory, worktree);
    let removable = removable_check.is_ok();

    let mut parts = Vec::new();
    if worktree.bare {
        parts.push("bare repository".to_string());
    } else if worktree.main {
        parts.push("main worktree".to_string());
    } else if let Some(parent) = worktree.path.parent().and_then(|p| abbreviate(p, home)) {
        parts.push(parent);
    }
    if let Some(reason) = &worktree.locked {
        if reason.is_empty() {
            parts.push("locked".to_string());
        } else {
            parts.push(format!("locked ({reason})"));
        }
    }
    match &worktree.state {
        State::Ok => {}
        State::Missing => parts.push("missing".to_string()),
        State::Stale => parts.push("stale".to_string()),
        State::Replaced => parts.push("replaced".to_string()),
        State::Unreadable(why) => parts.push(format!("unreadable: {why}")),
    }
    if let Err(reason) = removable_check
        && !worktree.main
        && !worktree.bare
        && worktree.locked.is_none()
        && worktree.state == State::Ok
    {
        parts.push(reason);
    }

    Some(Tree {
        common_dir: utf8_path(&inventory.common_dir)?,
        repo: repo.to_string(),
        path,
        name,
        branch,
        detail: parts.join(" · "),
        removable,
    })
}

fn inventory_repo_name(inventory: &Inventory, fallback: &Registration) -> String {
    let main = inventory
        .worktrees
        .iter()
        .find(|w| w.main)
        .or_else(|| inventory.worktrees.first())
        .map(|w| w.path.as_path())
        .unwrap_or(&fallback.path);
    repo_name_for(main, &inventory.common_dir)
}

fn repo_name_for(main: &Path, common_dir: &Path) -> String {
    utf8_name(main)
        .or_else(|| common_dir.parent().and_then(utf8_name))
        .or_else(|| utf8_name(common_dir))
        .unwrap_or_else(|| paths::name(main))
}

fn utf8_path(path: &Path) -> Option<String> {
    path.to_str().map(str::to_owned)
}

fn utf8_name(path: &Path) -> Option<String> {
    path.file_name()?.to_str().map(str::to_owned)
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let key = "USERPROFILE";
    #[cfg(not(windows))]
    let key = "HOME";
    std::env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn abbreviate(path: &Path, home: Option<&Path>) -> Option<String> {
    let shown = path.to_str()?;
    if let Some(home) = home
        && let Ok(rest) = path.strip_prefix(home)
    {
        if rest.as_os_str().is_empty() {
            return Some("~".to_string());
        }
        if let Some(rest) = rest.to_str() {
            return Some(format!("~/{rest}"));
        }
    }
    Some(shown.to_string())
}

fn with_measured(base: String, size: Measured, now: u64) -> String {
    let mut parts = vec![base];
    push_measurement_notes(&mut parts, Some(size), now);
    parts.join(" · ")
}

fn push_measurement_notes(parts: &mut Vec<String>, size: Option<Measured>, now: u64) {
    match size {
        Some(size) => {
            if !size.complete {
                parts.push("partial".to_string());
            }
            if let Some(age) = size.age(now) {
                parts.push(age);
            }
        }
        None => parts.push("not measured".to_string()),
    }
}

fn short_oid(head: &str) -> String {
    head.chars().take(7).collect()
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

/// Overview size worth reading at a glance, matching GPUI `overview::amount`.
fn overview_amount(bytes: u64) -> String {
    let n = bytes as f64;
    let (value, unit) = if n >= 1e12 {
        (n / 1e12, "TB")
    } else if n >= 1e9 {
        (n / 1e9, "GB")
    } else if n >= 1e6 {
        (n / 1e6, "MB")
    } else {
        (n / 1e3, "KB")
    };
    if value >= 100.0 || value.fract() < 0.05 {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

fn overview_percent(bytes: u64, of: u64) -> String {
    let share = bytes as f64 * 100.0 / of.max(1) as f64;
    if bytes > 0 && share < 1.0 {
        "<1%".to_string()
    } else {
        format!("{share:.0}%")
    }
}

fn part_key(part: Part) -> &'static str {
    match part {
        Part::Freeable => "freeable",
        Part::Kind(Kind::Documents) => "documents",
        Part::Kind(Kind::Projects) => "projects",
        Part::Kind(Kind::Pictures) => "pictures",
        Part::Kind(Kind::Media) => "media",
        Part::Kind(Kind::Cloud) => "cloud",
        Part::Kind(Kind::Apps) => "apps",
        Part::Kind(Kind::Developer) => "developer",
        Part::Kind(Kind::System) => "system",
        Part::Other => "other",
    }
}

fn kind_key(kind: Kind) -> &'static str {
    part_key(Part::Kind(kind))
}

fn part_described(part: Part) -> &'static str {
    match part {
        Part::Freeable => {
            "What the suggestions and the Trash give back. Each suggestion goes to the Trash first."
        }
        Part::Kind(Kind::Documents) => {
            "Desktop, Documents, Downloads and the other folders in Home."
        }
        Part::Kind(Kind::Projects) => concat!(
            "Git repositories on ",
            monodrive_core::this_computer!(),
            ". A copy on another drive lists under its project."
        ),
        Part::Kind(Kind::Pictures) => "Your Pictures folder.",
        Part::Kind(Kind::Media) if cfg!(target_os = "macos") => "Your Movies and Music folders.",
        Part::Kind(Kind::Media) => "Your Videos and Music folders.",
        Part::Kind(Kind::Cloud) => {
            "What cloud folders keep downloaded. Placeholders take no space."
        }
        Part::Kind(Kind::Apps) if cfg!(target_os = "macos") => {
            "Applications, and what apps keep in Library."
        }
        Part::Kind(Kind::Apps) => {
            "Installed apps, and what apps keep in Home's config and data folders."
        }
        Part::Kind(Kind::Developer) => {
            "Developer tools, and the hidden folders in Home, which are mostly theirs."
        }
        Part::Kind(Kind::System) if cfg!(target_os = "macos") => {
            "macOS's own volumes and the system's folders."
        }
        Part::Kind(Kind::System) => "The system's own folders.",
        Part::Other => "Used, and in none of the above or not measured yet.",
    }
}

const OVERVIEW_CHANGES_SINCE: u64 = 24 * 60 * 60;
const OVERVIEW_CHANGES_SHOWN: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct OverviewData {
    pub(crate) headline: Option<DiskHeadline>,
    pub(crate) bar_parts: Vec<BarPart>,
    pub(crate) parts: Vec<DiskPart>,
    pub(crate) free_total: String,
    pub(crate) suggestions: Vec<OverviewSuggestion>,
    pub(crate) trash_size: Option<String>,
    pub(crate) stuff: Vec<OverviewGroup>,
    pub(crate) locations: Vec<OverviewLocation>,
    pub(crate) changes: Vec<OverviewChange>,
    pub(crate) footer: String,
    pub(crate) measuring: bool,
    pub(crate) due: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DiskHeadline {
    pub(crate) name: String,
    pub(crate) total: u64,
    pub(crate) free: u64,
    pub(crate) low: bool,
    pub(crate) free_text: String,
    pub(crate) total_text: String,
    pub(crate) system: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct BarPart {
    pub(crate) key: &'static str,
    pub(crate) name: String,
    pub(crate) bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DiskPart {
    pub(crate) key: &'static str,
    pub(crate) name: String,
    pub(crate) bytes: Option<u64>,
    pub(crate) share: String,
    pub(crate) described: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct OverviewSuggestion {
    pub(crate) title: String,
    pub(crate) why: String,
    pub(crate) size_text: String,
    pub(crate) trash_path: Option<String>,
    pub(crate) worktrees: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct OverviewGroup {
    pub(crate) kind: &'static str,
    pub(crate) name: String,
    pub(crate) here: Option<u64>,
    pub(crate) freeable: u64,
    pub(crate) partial: bool,
    pub(crate) places: String,
    pub(crate) spots: Vec<OverviewSpot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct OverviewSpot {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) detail: String,
    pub(crate) location: String,
    pub(crate) reachable: bool,
    pub(crate) on_disk: Option<u64>,
    pub(crate) partial: bool,
    pub(crate) freeable: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct OverviewLocation {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) kind: &'static str,
    pub(crate) mount: Option<String>,
    pub(crate) can_connect: bool,
    pub(crate) connected: bool,
    pub(crate) takes_trash: bool,
    pub(crate) note: String,
    pub(crate) state: String,
    pub(crate) scan_rows: Vec<OverviewScanRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct OverviewScanRow {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) detail: String,
    pub(crate) on_disk: u64,
    pub(crate) partial: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct OverviewChange {
    pub(crate) client: String,
    pub(crate) detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct WorktreesData {
    pub(crate) repositories: Vec<RepoCard>,
    pub(crate) problems: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct RepoCard {
    pub(crate) common_dir: String,
    pub(crate) name: String,
    pub(crate) shown_path: String,
    pub(crate) registered: bool,
    pub(crate) worktrees: Vec<WorktreeRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct WorktreeRow {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) branch: String,
    pub(crate) detached: bool,
    pub(crate) main: bool,
    pub(crate) bare: bool,
    pub(crate) locked: bool,
    pub(crate) state: &'static str,
    pub(crate) state_reason: String,
    pub(crate) detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct WorktreeAsk {
    pub(crate) refused: bool,
    pub(crate) title: String,
    pub(crate) button: String,
    pub(crate) caution: bool,
    pub(crate) parts: Vec<AskPart>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct AskPart {
    pub(crate) code: bool,
    pub(crate) text: String,
    pub(crate) lines: Vec<String>,
}

pub(crate) fn overview_page() -> Result<OverviewData, String> {
    let env = overview_env()?;
    let volumes = volumes::list();
    let cloud = cloud::folders(&env.home);
    let now = overview::now();
    let about = overview::read(&env, &volumes, &cloud, &|_| false, now);
    let changes = read_agent_changes(now);
    Ok(overview_data_from(&about, &changes, None, now))
}

pub(crate) fn measure_overview_page(
    progress: &Progress,
    update: impl Fn(OverviewData),
) -> Result<(), String> {
    if progress.is_cancelled() {
        return Ok(());
    }
    let env = overview_env()?;
    let volumes = volumes::list();
    let cloud = cloud::folders(&env.home);
    let initial_now = overview::now();
    let initial = overview::read(&env, &volumes, &cloud, &|_| false, initial_now);
    let mut seen = HashSet::new();
    let due: Vec<PathBuf> = initial
        .due
        .iter()
        .filter(|path| seen.insert((*path).clone()))
        .filter(|path| !is_gated_or_offline(path, &volumes, &sizes::needs_consent))
        .cloned()
        .collect();
    let total = due.len();
    if due.is_empty() {
        let changes = read_agent_changes(initial_now);
        update(overview_data_from(&initial, &changes, None, initial_now));
        return Ok(());
    }
    let mut done = 0usize;
    let mut last_emit = Instant::now();
    let changes = read_agent_changes(initial_now);
    update(overview_data_from(
        &initial,
        &changes,
        Some((0, total)),
        initial_now,
    ));
    for folder in &due {
        if progress.is_cancelled() {
            return Ok(());
        }
        let _ = cloud::without_downloads(|| {
            overview::measure(&env, folder, progress, None, overview::now())
        });
        done += 1;
        if !progress.is_cancelled()
            && (done.is_multiple_of(UPDATE_BATCH)
                || last_emit.elapsed() >= UPDATE_INTERVAL
                || done == total)
        {
            let now = overview::now();
            let about = overview::read(&env, &volumes, &cloud, &|_| false, now);
            let changes = read_agent_changes(now);
            let run = (done < total).then_some((done, total));
            update(overview_data_from(&about, &changes, run, now));
            last_emit = Instant::now();
        }
    }
    Ok(())
}

pub(crate) fn scan_overview_location(
    mount: &Path,
    progress: &Progress,
) -> Result<OverviewData, String> {
    require_absolute(mount)?;
    let env = overview_env()?;
    let report = monodrive_core::storage::scan(mount, progress, None)?;
    if report.stopped != Some(monodrive_core::storage::Stop::Cancelled) {
        let volumes = volumes::list();
        let volume = overview::volume_at(&volumes, mount)
            .ok_or_else(|| format!("{} is no longer mounted.", mount.display()))?;
        let _ = overview::record_scan(&env, volume, &report, overview::now())?;
    }
    overview_page()
}

pub(crate) fn trash_overview_scan_row(
    path: &Path,
    client: &mut ops::Client,
) -> Result<ops::Outcome, String> {
    require_absolute(path)?;
    let env = overview_env()?;
    let outcome = client.submit(
        Origin::Window,
        ops::Request::Trash {
            paths: vec![path.to_path_buf()],
        },
    )?;
    if outcome.failures().next().is_none() {
        let _ = overview::forget_scan_row(&env, path);
    }
    Ok(outcome)
}

pub(crate) fn remove_overview_download(path: &Path) -> Result<String, String> {
    require_absolute(path)?;
    let env = overview_env()?;
    let _ = cloud::remove_download(path)?;
    overview::forget(&env, path);
    Ok(format!(
        "Removing the download of {}",
        crate::changes::quoted(path)
    ))
}

fn read_agent_changes(now: u64) -> Vec<ops::AgentChange> {
    let Some(paths) = ops::Paths::user() else {
        return Vec::new();
    };
    let since = now.saturating_sub(OVERVIEW_CHANGES_SINCE);
    ops::agent_changes(&paths, since, OVERVIEW_CHANGES_SHOWN)
}

fn overview_data_from(
    about: &Overview,
    agent_changes: &[ops::AgentChange],
    progress: Option<(usize, usize)>,
    now: u64,
) -> OverviewData {
    let raw_parts = about.parts();
    let used = about
        .headline
        .as_ref()
        .map_or(0, |disk| disk.total.saturating_sub(disk.free));
    let headline = about.headline.as_ref().map(|disk| DiskHeadline {
        name: disk.name.clone(),
        total: disk.total,
        free: disk.free,
        low: disk.low,
        free_text: format!("{} free", overview_amount(disk.free)),
        total_text: format!("of {} on {}", overview_amount(disk.total), disk.name),
        system: disk.system,
    });
    let bar_parts: Vec<BarPart> = raw_parts
        .iter()
        .map(|&(part, bytes)| BarPart {
            key: part_key(part),
            name: part.name().to_string(),
            bytes,
        })
        .collect();
    let mut listed: Vec<(Part, Option<u64>)> = Vec::new();
    if let Some(disk) = &about.headline {
        for &(part, bytes) in &raw_parts {
            if part == Part::Freeable || matches!(part, Part::Kind(_)) {
                listed.push((part, Some(bytes)));
            }
        }
        if disk.low
            && listed
                .first()
                .is_none_or(|(part, _)| *part != Part::Freeable)
        {
            listed.insert(0, (Part::Freeable, about.due.is_empty().then_some(0)));
        }
        for group in &about.stuff {
            let part = Part::Kind(group.kind);
            let spots: Vec<&overview::Spot> = group
                .spots
                .iter()
                .filter(|spot| spot.location == disk.name)
                .collect();
            if spots.is_empty() || listed.iter().any(|(p, _)| *p == part) {
                continue;
            }
            let measured = spots.iter().any(|spot| spot.size.is_some());
            listed.push((part, measured.then_some(0)));
        }
        for &(part, bytes) in &raw_parts {
            if part == Part::Other {
                listed.push((part, Some(bytes)));
            }
        }
    }
    let parts: Vec<DiskPart> = listed
        .iter()
        .map(|&(part, bytes)| DiskPart {
            key: part_key(part),
            name: part.name().to_string(),
            bytes,
            share: bytes
                .map(|b| format!("{} of used", overview_percent(b, used)))
                .unwrap_or_default(),
            described: part_described(part).to_string(),
        })
        .collect();
    let trash = about
        .headline
        .as_ref()
        .and_then(|disk| disk.trash)
        .filter(|t| t.unshared > 0);
    let mut free_sizes: Vec<Measured> = about.suggestions.iter().map(|s| s.size).collect();
    if let Some(t) = trash {
        free_sizes.push(t);
    }
    let mut free_total = overview_amount(free_sizes.iter().map(|s| s.unshared).sum());
    if free_sizes.iter().any(|s| !s.complete) {
        free_total.push('+');
    }
    let format_measured = |m: Measured| {
        let mut s = overview_amount(m.unshared);
        if !m.complete {
            s.push('+');
        }
        s
    };
    let suggestions = about
        .suggestions
        .iter()
        .map(|s| OverviewSuggestion {
            title: s.title(),
            why: s.why(),
            size_text: format_measured(s.size),
            trash_path: s.trash().and_then(utf8_path),
            worktrees: s.worktrees().iter().filter_map(|p| utf8_path(p)).collect(),
        })
        .collect();
    let trash_size = trash.map(format_measured);
    let startup = about.headline.as_ref().map(|disk| disk.name.as_str());
    let freeable_in = |spot: &overview::Spot| -> u64 {
        if Some(spot.location.as_str()) != startup {
            return 0;
        }
        about
            .suggestions
            .iter()
            .flat_map(|s| &s.folders)
            .filter(|(path, _)| path.starts_with(&spot.path))
            .map(|(_, size)| size.unshared)
            .sum()
    };
    let stuff = about
        .stuff
        .iter()
        .map(|group| {
            let here = group
                .spots
                .iter()
                .filter(|spot| Some(spot.location.as_str()) == startup)
                .filter_map(|spot| spot.size.map(|s| s.on_disk))
                .reduce(|a, b| a + b);
            let freeable = group.spots.iter().map(freeable_in).sum();
            let partial = group
                .spots
                .iter()
                .any(|spot| spot.size.is_none_or(|s| !s.complete));
            let (on_startup, elsewhere): (Vec<_>, Vec<_>) = group
                .spots
                .iter()
                .partition(|spot| Some(spot.location.as_str()) == startup);
            let places = if group.kind == Kind::Projects {
                on_startup
                    .iter()
                    .map(|spot| paths::abbreviate(&spot.path))
                    .chain(elsewhere.iter().map(|spot| match spot.size {
                        Some(size) => {
                            let mut s = overview_amount(size.on_disk);
                            if !size.complete {
                                s.push('+');
                            }
                            format!("{s} on {}", spot.location)
                        }
                        None => format!("Not measured on {}", spot.location),
                    }))
                    .collect::<Vec<_>>()
                    .join(" · ")
            } else {
                group
                    .spots
                    .iter()
                    .map(|spot| paths::name(&spot.path))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let shown_limit = match group.kind {
                Kind::Projects => group.spots.len(),
                _ => BUCKET_ROWS,
            };
            let spots = group
                .spots
                .iter()
                .take(shown_limit)
                .map(|spot| {
                    let name = if group.spots.len() == 1 {
                        group.name.clone()
                    } else if group.kind == Kind::Projects {
                        spot.location.clone()
                    } else {
                        paths::name(&spot.path)
                    };
                    let where_ = paths::abbreviate(&spot.path);
                    let age = spot.size.and_then(|s| s.age(now));
                    let on_disk_startup = startup == Some(spot.location.as_str());
                    let place = (name != spot.location && !on_disk_startup)
                        .then(|| format!("on {}", spot.location));
                    let detail = [Some(where_), place, age]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ");
                    OverviewSpot {
                        name,
                        path: spot.path.display().to_string(),
                        detail,
                        location: spot.location.clone(),
                        reachable: spot.reachable,
                        on_disk: spot.size.map(|s| s.on_disk),
                        partial: spot.size.is_some_and(|s| !s.complete),
                        freeable: freeable_in(spot),
                    }
                })
                .collect();
            OverviewGroup {
                kind: kind_key(group.kind),
                name: group.name.clone(),
                here,
                freeable,
                partial,
                places,
                spots,
            }
        })
        .collect();
    let locations = about
        .locations
        .iter()
        .map(|loc| {
            let key = match &loc.mount {
                Some(mount) => format!("on-{}", mount.display()),
                None => format!("named-{}", loc.name),
            };
            let kind = match &loc.kind {
                LocationKind::Drive => "drive",
                LocationKind::Disconnected => "disconnected",
                LocationKind::Share { .. } => "share",
                LocationKind::Sftp { .. } => "sftp",
            };
            let can_connect = matches!(
                (&loc.kind, &loc.mount),
                (LocationKind::Share { address: Some(_) }, None)
            );
            let note = match loc.capacity {
                _ if !loc.connected => "Not connected".to_string(),
                Some((_, free)) => format!("{} free", overview_amount(free)),
                None => String::new(),
            };
            let stands = match loc.capacity {
                _ if !loc.connected => Some("Not connected".to_string()),
                Some((_, free)) => Some(format!("{} free", overview_amount(free))),
                None => None,
            };
            let scan_note = match &loc.scan {
                Some(scan) => Some(match scan.total.age(now) {
                    Some(age) => format!("scanned {age}"),
                    None => "scanned just now".to_string(),
                }),
                None if loc.mount.is_some() => Some("not scanned".to_string()),
                None => None,
            };
            let mut state_joined = [stands, scan_note]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            if let Some(first) = state_joined.chars().next() {
                let rest = &state_joined[first.len_utf8()..];
                state_joined = format!("{}{rest}", first.to_uppercase());
            }
            let scan_rows = loc
                .scan
                .as_ref()
                .map(|scan| {
                    scan.rows
                        .iter()
                        .map(|row| {
                            let mut detail = if loc.mount.is_some() {
                                paths::abbreviate(&row.path)
                            } else {
                                "Not connected".to_string()
                            };
                            if let Some(age) = row.size.age(now) {
                                detail.push_str(&format!(" · scanned {age}"));
                            }
                            OverviewScanRow {
                                name: row.name.clone(),
                                path: row.path.display().to_string(),
                                detail,
                                on_disk: row.size.on_disk,
                                partial: !row.size.complete,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            OverviewLocation {
                key,
                name: loc.name.clone(),
                kind,
                mount: loc.mount.as_ref().and_then(|m| utf8_path(m)),
                can_connect,
                connected: loc.connected,
                takes_trash: loc.takes_trash,
                note,
                state: state_joined,
                scan_rows,
            }
        })
        .collect();
    let changes = agent_changes
        .iter()
        .map(|change| {
            let items = if change.items == 1 {
                "1 item".to_string()
            } else {
                format!("{} items", change.items)
            };
            let when = overview::age(change.at, now).unwrap_or_else(|| "just now".to_string());
            OverviewChange {
                client: change
                    .client
                    .clone()
                    .unwrap_or_else(|| "An agent".to_string()),
                detail: format!("{}, {items}, {when}", change.title),
            }
        })
        .collect();
    let footer = about
        .headline
        .as_ref()
        .map(|disk| {
            let oldest = about
                .stuff
                .iter()
                .flat_map(|group| &group.spots)
                .filter(|spot| spot.location == disk.name)
                .filter_map(|spot| spot.size.map(|s| s.at))
                .min();
            match oldest {
                _ if progress.is_some_and(|(_, of)| of > 0) => {
                    let (done, of) = progress.unwrap_or_default();
                    format!("Measuring {}, {done} of {of} folders…", disk.name)
                }
                _ if progress.is_some() => format!("Measuring {}…", disk.name),
                Some(at) => format!(
                    "{} measured {}",
                    disk.name,
                    overview::age(at, now).unwrap_or_else(|| "just now".to_string())
                ),
                None => format!("{} not measured yet", disk.name),
            }
        })
        .unwrap_or_default();
    OverviewData {
        headline,
        bar_parts,
        parts,
        free_total,
        suggestions,
        trash_size,
        stuff,
        locations,
        changes,
        footer,
        measuring: progress.is_some(),
        due: about.due.len() as u64,
    }
}

/// Reads every repository the index, `suggested` or the user's own list leads to.
pub(crate) fn worktrees_page(
    index: Option<&Index>,
    suggested: &[PathBuf],
) -> Result<WorktreesData, String> {
    let store = user_store()?;
    let registered: HashSet<PathBuf> = store
        .repositories()
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.common_dir)
        .collect();
    let home = home_dir();
    let found = match Git::find() {
        Ok(git) => worktrees::scan(&git, &store, |query, limit| {
            let mut found =
                index.map_or_else(|| Ok(Vec::new()), |index| index.find(query, limit))?;
            let own = suggested
                .iter()
                .map(|path| monodrive_core::entries::entry_at(&path.join(".git")));
            found.extend(own.flatten());
            Ok(found)
        }),
        Err(why) => worktrees::Found {
            problems: vec![why],
            ..worktrees::Found::default()
        },
    };
    let repositories = found
        .repositories
        .iter()
        .map(|inv| {
            let main_path = inv.worktrees.first().map(|w| w.path.as_path());
            let name = main_path
                .or_else(|| inv.common_dir.parent())
                .and_then(utf8_name)
                .unwrap_or_else(|| paths::name(&inv.common_dir));
            let shown_path = main_path
                .and_then(|p| abbreviate(p, home.as_deref()))
                .unwrap_or_default();
            let rows = inv
                .worktrees
                .iter()
                .filter_map(|wt| {
                    let path = utf8_path(&wt.path)?;
                    let wt_name = utf8_name(&wt.path).unwrap_or_else(|| path.clone());
                    let (branch, detached) = match (&wt.branch, &wt.head, wt.bare) {
                        (Some(b), _, _) => (b.clone(), false),
                        (None, _, true) => ("bare".to_string(), true),
                        (None, Some(head), false) => {
                            (format!("detached at {}", short_oid(head)), true)
                        }
                        (None, None, false) => ("no commits".to_string(), true),
                    };
                    let (state, state_reason) = match &wt.state {
                        State::Ok => ("ok", String::new()),
                        State::Missing => ("missing", String::new()),
                        State::Stale => ("stale", String::new()),
                        State::Replaced => ("replaced", String::new()),
                        State::Unreadable(why) => ("unreadable", why.clone()),
                    };
                    let parent_shown = if wt.main {
                        "main worktree".to_string()
                    } else {
                        wt.path
                            .parent()
                            .and_then(|p| abbreviate(p, home.as_deref()))
                            .unwrap_or_default()
                    };
                    Some(WorktreeRow {
                        path,
                        name: wt_name,
                        branch,
                        detached,
                        main: wt.main,
                        bare: wt.bare,
                        locked: wt.locked.is_some(),
                        state,
                        state_reason,
                        detail: parent_shown,
                    })
                })
                .collect();
            RepoCard {
                common_dir: inv.common_dir.display().to_string(),
                name,
                shown_path,
                registered: registered.contains(&inv.common_dir),
                worktrees: rows,
            }
        })
        .collect();
    Ok(WorktreesData {
        repositories,
        problems: found.problems,
    })
}

pub(crate) fn worktree_status_line(path: &Path) -> Result<String, String> {
    require_absolute(path)?;
    let git = Git::find()?;
    let status = worktrees::status(&git, path)?;
    let changed = status
        .paths
        .saturating_sub(status.untracked)
        .saturating_sub(status.conflicted);
    let mut parts: Vec<String> = [
        (changed, "changed"),
        (status.conflicted, "conflicted"),
        (status.untracked, "untracked"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    match status.ahead_behind {
        Some((0, 0)) | None => {}
        Some((ahead, behind)) => parts.push(format!("{ahead} ahead, {behind} behind")),
    }
    if parts.is_empty() {
        Ok("no changes".to_string())
    } else {
        Ok(parts.join(", "))
    }
}

pub(crate) fn ask_remove_worktree(repo: &Path, path: &Path) -> (WorktreeAsk, Option<ops::Request>) {
    let undo = if cfg!(target_os = "macos") {
        "⌘Z"
    } else {
        "Ctrl+Z"
    };
    let name = crate::changes::quoted(path);
    let git = match Git::find() {
        Ok(git) => git,
        Err(why) => {
            return (
                WorktreeAsk {
                    refused: true,
                    title: format!("{name} stays"),
                    button: "OK".into(),
                    caution: false,
                    parts: vec![AskPart {
                        code: false,
                        text: why,
                        lines: Vec::new(),
                    }],
                },
                None,
            );
        }
    };
    let removal = match worktrees::removal(&git, repo, path) {
        Ok(removal) => removal,
        Err(why) => {
            let why = why.replace(&path.display().to_string(), &name);
            return (
                WorktreeAsk {
                    refused: true,
                    title: format!("{name} stays"),
                    button: "OK".into(),
                    caution: false,
                    parts: vec![AskPart {
                        code: false,
                        text: why,
                        lines: Vec::new(),
                    }],
                },
                None,
            );
        }
    };
    let common_dir = removal
        .registration
        .parent()
        .and_then(Path::parent)
        .filter(|dir| dir.is_absolute())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| repo.to_path_buf());
    let worktree = &removal.worktree;
    let branch_stays = worktree
        .branch
        .as_ref()
        .map(|branch| format!("The branch {branch} stays."));
    let risk = &removal.risk;
    let missing = removal.folder.is_none();
    let gone = "Its folder isn't where Git expects it, maybe on a drive that isn't connected, so only Git's registration of it goes to the Trash.";
    let counted = |n: usize, what: &str| {
        if n == 1 {
            format!("1 {what}")
        } else {
            format!("{n} {what}s")
        }
    };
    let more = |shown: &[String], all: usize| {
        let mut lines = shown.to_vec();
        if all > shown.len() {
            lines.push(format!("and {} more", all - shown.len()));
        }
        lines
    };
    let ask = if missing && risk.is_empty() {
        WorktreeAsk {
            refused: false,
            title: format!("Forget {name}?"),
            button: "Forget".into(),
            caution: false,
            parts: vec![AskPart {
                code: false,
                text: format!("{gone} {undo} puts it back."),
                lines: Vec::new(),
            }],
        }
    } else if risk.is_empty() {
        let mut text = "The folder goes to the Trash and Git forgets the worktree.".to_string();
        if let Some(stays) = &branch_stays {
            text.push(' ');
            text.push_str(stays);
        }
        text.push_str(&format!(" {undo} puts both back."));
        WorktreeAsk {
            refused: false,
            title: format!("Move {name} to the Trash?"),
            button: "Move to Trash".into(),
            caution: false,
            parts: vec![AskPart {
                code: false,
                text,
                lines: Vec::new(),
            }],
        }
    } else {
        let mut parts = Vec::new();
        if missing {
            parts.push(AskPart {
                code: false,
                text: gone.into(),
                lines: Vec::new(),
            });
        }
        if risk.paths > 0 {
            parts.push(AskPart {
                code: false,
                text: format!(
                    "{} go to the Trash with it:",
                    counted(risk.paths, "uncommitted change")
                ),
                lines: Vec::new(),
            });
            parts.push(AskPart {
                code: true,
                text: String::new(),
                lines: more(&risk.files, risk.paths),
            });
        }
        if risk.unpushed > 0 {
            let commits = counted(risk.unpushed, "commit");
            let text = match &worktree.branch {
                Some(branch) => {
                    format!("{commits} on {branch} that no other branch, tag or remote has:")
                }
                None => {
                    let them = if risk.unpushed == 1 { "it" } else { "them" };
                    format!(
                        "{commits} on no branch, tag or remote. Git may drop {them} at its next cleanup, and {undo} can't bring {them} back after that:"
                    )
                }
            };
            parts.push(AskPart {
                code: false,
                text,
                lines: Vec::new(),
            });
            let commit_lines: Vec<String> = risk.commits.iter().map(ToString::to_string).collect();
            parts.push(AskPart {
                code: true,
                text: String::new(),
                lines: more(&commit_lines, risk.unpushed),
            });
        }
        let mut last = branch_stays.unwrap_or_default();
        if !last.is_empty() {
            last.push(' ');
        }
        last.push_str(&format!("{undo} puts it all back."));
        parts.push(AskPart {
            code: false,
            text: last,
            lines: Vec::new(),
        });
        WorktreeAsk {
            refused: false,
            title: format!("{name} holds work nothing else does"),
            button: if missing {
                "Forget Anyway".into()
            } else {
                "Move to Trash Anyway".into()
            },
            caution: true,
            parts,
        }
    };
    let request = ops::Request::RemoveWorktree {
        repo: common_dir,
        path: removal.worktree.path,
        confirmed: removal.risk,
        with_folder: removal.folder.is_some(),
    };
    (ask, Some(request))
}

#[cfg(test)]
mod tests {
    use super::*;
    use monodrive_core::volumes::VolumeId;
    use std::cell::{Cell, RefCell};
    #[cfg(target_os = "linux")]
    use std::ffi::OsStr;
    use std::process::Command;

    fn test_store(dir: &Path) -> places::Store {
        places::Store {
            places: dir.join("state/places.json"),
            recents: dir.join("state/recents.json"),
        }
    }

    fn test_env(root: &Path) -> Env {
        let home = root.join("home");
        let trash = root.join("trash");
        let disk_root = root.join("disk-root");
        for dir in [&home, &trash, &disk_root] {
            std::fs::create_dir_all(dir).expect("create env dir");
        }
        Env {
            root: disk_root,
            ..Env::new(home, trash, test_store(root))
        }
    }

    fn write_saved(env: &Env, saved: &serde_json::Value) {
        let path = env.store.places.with_file_name("overview.json");
        std::fs::create_dir_all(path.parent().expect("state dir")).expect("create state dir");
        std::fs::write(&path, serde_json::to_vec(saved).expect("json")).expect("write saved");
    }

    fn startup_volume(mount: &Path, total: u64, free: u64) -> Volume {
        Volume {
            name: "System Disk".to_string(),
            mount: mount.to_path_buf(),
            disk: Some(1),
            id: Some(VolumeId::Uuid("startup-uuid".to_string())),
            total,
            free,
            read_only: false,
            network: false,
            ejectable: false,
            removable: false,
            startup: true,
            system: None,
        }
    }

    fn external_volume(name: &str, mount: &Path, total: u64, free: u64) -> Volume {
        Volume {
            name: name.to_string(),
            mount: mount.to_path_buf(),
            disk: Some(2),
            id: Some(VolumeId::Uuid(format!("uuid-{name}"))),
            total,
            free,
            read_only: false,
            network: false,
            ejectable: true,
            removable: true,
            startup: false,
            system: None,
        }
    }

    fn spot_named(storage: &Storage, name: &str) -> Spot {
        storage
            .sections
            .iter()
            .flat_map(|s| &s.rows)
            .find(|r| r.name == name)
            .cloned()
            .unwrap_or_else(|| panic!("missing spot {name}"))
    }

    fn run_git(git: &Git, dir: &Path, args: &[&str]) {
        let out = Command::new(&git.program)
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_repo(git: &Git, dir: &Path) {
        std::fs::create_dir_all(dir).expect("create repo dir");
        run_git(git, dir, &["init", "-b", "main"]);
        std::fs::write(dir.join("README.md"), "hello\n").expect("write readme");
        run_git(git, dir, &["add", "README.md"]);
        run_git(git, dir, &["commit", "-m", "initial"]);
    }

    #[test]
    fn overview_surfaces_capacity_saved_measurements_suggestions_and_locations() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = paths::canonical(dir.path()).expect("canonical tempdir");
        let env = test_env(&root);
        let docs = env.home.join("Documents");
        let downloads = env.home.join("Downloads");
        let cache = env.home.join(".cargo/registry/cache");
        let external = root.join("mnt/Backup");
        for folder in [&docs, &downloads, &cache, &external] {
            std::fs::create_dir_all(folder).expect("create dir");
        }

        let now = overview::now().saturating_add(3600);
        write_saved(
            &env,
            &serde_json::json!({
                "version": 1,
                "totals": {
                    docs.to_str().expect("utf8"): { "on_disk": 500_000_000u64, "unshared": 500_000_000u64, "at": now, "complete": true },
                    env.trash.to_str().expect("utf8"): { "on_disk": 25_000_000u64, "unshared": 20_000_000u64, "at": now, "complete": true },
                    cache.to_str().expect("utf8"): { "on_disk": 90_000_000u64, "unshared": 90_000_000u64, "at": now, "complete": true }
                }
            }),
        );

        let volumes = vec![
            startup_volume(&root, 1_000_000_000, 100_000_000),
            external_volume("Backup", &external, 2_000_000_000, 1_500_000_000),
        ];
        let storage = overview_with(&env, &volumes, &[], now);

        assert_eq!(storage.capacity, 1_000_000_000);
        assert_eq!(storage.free, 100_000_000);
        assert_eq!(storage.trash, 20_000_000);

        let free_up = storage
            .sections
            .iter()
            .find(|s| s.title == "Free up")
            .expect("Free up section");
        let trash_row = free_up
            .rows
            .iter()
            .find(|r| r.path == env.trash.to_str().expect("utf8"))
            .expect("trash row");
        assert_eq!(trash_row.bytes, Some(20_000_000));
        assert_eq!(trash_row.action, SpotAction::EmptyTrash);

        let cache_row = free_up
            .rows
            .iter()
            .find(|r| r.path == cache.to_str().expect("utf8"))
            .expect("cache row");
        assert_eq!(cache_row.bytes, Some(90_000_000));
        assert_eq!(cache_row.action, SpotAction::Cleanup);

        let docs_section = storage
            .sections
            .iter()
            .find(|s| s.title == "Documents and folders")
            .expect("Documents section");
        let docs_row = docs_section
            .rows
            .iter()
            .find(|r| r.name == "Documents")
            .expect("Documents row");
        assert_eq!(docs_row.path, docs.to_str().expect("utf8"));
        assert_eq!(docs_row.bytes, Some(500_000_000));
        assert_eq!(docs_row.action, SpotAction::Open);

        let dl_row = docs_section
            .rows
            .iter()
            .find(|r| r.name == "Downloads")
            .expect("Downloads row");
        assert_eq!(dl_row.bytes, None);
        assert!(dl_row.detail.contains("not measured"));
        assert_eq!(dl_row.action, SpotAction::Open);

        let others = storage
            .sections
            .iter()
            .find(|s| s.title == "Other locations")
            .expect("Other locations section");
        assert_eq!(others.rows.len(), 1);
        assert_eq!(others.rows[0].name, "Backup");
        assert_eq!(others.rows[0].path, external.to_str().expect("utf8"));
        assert_eq!(others.rows[0].bytes, Some(500_000_000));
        assert_eq!(others.rows[0].action, SpotAction::Open);

        let json: serde_json::Value = serde_json::to_value(&storage).expect("serialize");
        assert_eq!(json["capacity"], 1_000_000_000);
        assert_eq!(json["free"], 100_000_000);
        assert_eq!(json["trash"], 20_000_000);
        assert!(json["sections"].is_array());
        assert_eq!(
            serde_json::to_value(cache_row).expect("spot json")["action"],
            "Cleanup"
        );
    }

    #[test]
    fn overview_assigns_actions_for_worktrees_system_and_disconnected_locations() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = paths::canonical(dir.path()).expect("canonical tempdir");
        let env = test_env(&root);
        let wt = env.home.join("wt-clean");
        std::fs::create_dir_all(&wt).expect("wt dir");

        let now = overview::now().saturating_add(3600);
        write_saved(
            &env,
            &serde_json::json!({
                "version": 1,
                "totals": {
                    wt.to_str().expect("utf8"): { "on_disk": 50_000_000u64, "unshared": 50_000_000u64, "at": now, "complete": true }
                },
                "worktrees": [
                    {
                        "path": wt.to_str().expect("utf8"),
                        "common_dir": env.home.join("repo/.git").to_str().expect("utf8"),
                        "repository": "repo"
                    }
                ],
                "scans": [
                    {
                        "volume": { "id": { "uuid": "offline-drive" } },
                        "name": "Offline Drive",
                        "total": { "on_disk": 120_000u64, "unshared": 120_000u64, "at": now, "complete": true },
                        "rows": []
                    }
                ]
            }),
        );

        let mut startup = startup_volume(&root, 1_000_000_000, 100_000_000);
        startup.system = Some(200_000_000);
        let storage = overview_with(&env, &[startup], &[], now);

        let free_up = storage
            .sections
            .iter()
            .find(|s| s.title == "Free up")
            .expect("Free up section");
        let wt_row = free_up
            .rows
            .iter()
            .find(|r| r.name.contains("clean worktree"))
            .expect("worktree suggestion");
        assert_eq!(wt_row.path, "");
        assert_eq!(wt_row.action, SpotAction::Worktrees);

        let system_row = storage
            .sections
            .iter()
            .flat_map(|s| &s.rows)
            .find(|r| r.detail == "System volumes")
            .expect("system row");
        assert_eq!(system_row.action, SpotAction::None);

        let offline_row = storage
            .sections
            .iter()
            .find(|s| s.title == "Other locations")
            .expect("Other locations")
            .rows
            .iter()
            .find(|r| r.name == "Offline Drive")
            .expect("offline drive row");
        assert_eq!(offline_row.path, "");
        assert_eq!(offline_row.action, SpotAction::None);

        let json: serde_json::Value = serde_json::to_value(wt_row).expect("serialize");
        assert_eq!(json["action"], "Worktrees");
    }

    #[test]
    fn measure_overview_measures_due_batches_updates_reuses_cache_and_gates_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = paths::canonical(dir.path()).expect("canonical tempdir");
        let env = test_env(&root);
        let external = root.join("mnt/Backup");
        let network = root.join("mnt/Share");
        let gated_dir = env.home.join("Desktop");
        let ext_target = external.join("RemotePictures");
        let net_target = network.join("NetMusic");
        let cargo_cache = env.home.join(".cargo/registry/cache");

        for folder in [&ext_target, &net_target, &gated_dir, &cargo_cache] {
            std::fs::create_dir_all(folder).expect("create dir");
        }
        let local_names = ["Documents", "Downloads", "Alpha", "Beta", "Gamma", "Delta"];
        for name in local_names {
            let folder = env.home.join(name);
            std::fs::create_dir_all(&folder).expect("create local dir");
            std::fs::write(folder.join("data.bin"), vec![b'a'; 8192]).expect("write local");
        }
        std::fs::write(gated_dir.join("secret.bin"), vec![b's'; 8192]).expect("write gated");
        std::fs::write(ext_target.join("ext.bin"), vec![b'e'; 8192]).expect("write ext");
        std::fs::write(net_target.join("net.bin"), vec![b'n'; 8192]).expect("write net");
        std::fs::write(cargo_cache.join("crate.crate"), vec![b'c'; 8192]).expect("write cache");

        // Known folders symlinked onto external/network volumes enter `due` and must be gated.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&ext_target, env.home.join("Pictures"))
                .expect("ext symlink");
            std::os::unix::fs::symlink(&net_target, env.home.join("Music")).expect("net symlink");
        }

        let mut net_vol = external_volume("Share", &network, 1_000_000_000, 500_000_000);
        net_vol.network = true;
        let volumes = vec![
            startup_volume(&root, 1_000_000_000, 100_000_000),
            external_volume("Backup", &external, 2_000_000_000, 1_000_000_000),
            net_vol,
        ];
        let now = overview::now().saturating_add(3600);
        let cancel = Progress::default();
        let updates = RefCell::new(Vec::new());

        measure_overview_with(
            &env,
            &volumes,
            &[],
            &cancel,
            |path| path == gated_dir,
            || now,
            |snapshot| updates.borrow_mut().push(snapshot),
        )
        .expect("measure_overview_with");

        let snapshots = updates.borrow();
        assert!(
            snapshots.len() >= 2 && snapshots.len() < local_names.len() + 2,
            "expected batched incremental snapshots, got {}",
            snapshots.len()
        );
        let latest = snapshots.last().expect("final snapshot");
        for name in local_names {
            let spot = spot_named(latest, name);
            assert!(
                spot.bytes.is_some_and(|b| b > 0),
                "expected {name} to be measured, got {spot:?}"
            );
            assert_eq!(spot.action, SpotAction::Open);
        }

        let gated_spot = spot_named(latest, "Desktop");
        assert_eq!(gated_spot.bytes, None);
        assert!(gated_spot.detail.contains("not measured"));

        #[cfg(unix)]
        for offline_name in ["Pictures", "Music"] {
            let spot = spot_named(latest, offline_name);
            assert_eq!(spot.bytes, None, "{offline_name} should stay unmeasured");
            assert!(spot.detail.contains("not measured"));
        }

        let free_up = latest
            .sections
            .iter()
            .find(|s| s.title == "Free up")
            .expect("Free up section");
        let cargo_row = free_up
            .rows
            .iter()
            .find(|r| r.path == cargo_cache.to_str().expect("utf8"))
            .expect("cargo cache suggestion");
        assert_eq!(cargo_row.action, SpotAction::Cleanup);
        assert!(cargo_row.bytes.is_some_and(|b| b > 0));

        let cached_docs_bytes = spot_named(latest, "Documents").bytes.expect("docs bytes");
        std::fs::write(env.home.join("Documents/extra.bin"), vec![b'z'; 65536])
            .expect("write extra");
        drop(snapshots);
        updates.borrow_mut().clear();

        measure_overview_with(
            &env,
            &volumes,
            &[],
            &cancel,
            |path| path == gated_dir,
            || now,
            |snapshot| updates.borrow_mut().push(snapshot),
        )
        .expect("cached measure_overview_with");

        let cached = updates.borrow();
        assert_eq!(cached.len(), 1);
        assert_eq!(
            spot_named(&cached[0], "Documents").bytes,
            Some(cached_docs_bytes)
        );
    }

    #[test]
    fn measure_overview_stops_on_cancellation_and_resumes_from_cache() {
        let pre_cancelled = Progress::default();
        pre_cancelled.cancel();
        let pre_calls = Cell::new(0usize);
        measure_overview(&pre_cancelled, |_| pre_calls.set(pre_calls.get() + 1))
            .expect("pre-cancelled measure_overview");
        assert_eq!(pre_calls.get(), 0);

        let dir = tempfile::tempdir().expect("tempdir");
        let root = paths::canonical(dir.path()).expect("canonical tempdir");
        let env = test_env(&root);
        let names = ["Alpha", "Beta", "Gamma", "Delta", "Epsilon", "Zeta"];
        for name in names {
            let folder = env.home.join(name);
            std::fs::create_dir_all(&folder).expect("folder");
            std::fs::write(folder.join("f.bin"), vec![b'x'; 8192]).expect("file");
        }
        let volumes = vec![startup_volume(&root, 1_000_000_000, 800_000_000)];
        let now = overview::now().saturating_add(3600);

        let cancel = Progress::default();
        let snapshots = RefCell::new(Vec::new());
        measure_overview_with(
            &env,
            &volumes,
            &[],
            &cancel,
            |_| false,
            || now,
            |snapshot| {
                snapshots.borrow_mut().push(snapshot);
                cancel.cancel();
            },
        )
        .expect("cancelled mid-run");

        assert_eq!(snapshots.borrow().len(), 1);
        let measured_count = |storage: &Storage| {
            names
                .iter()
                .filter(|&&name| {
                    storage
                        .sections
                        .iter()
                        .flat_map(|s| &s.rows)
                        .any(|r| r.name == name && r.bytes.is_some())
                })
                .count()
        };
        let partial = measured_count(&overview_with(&env, &volumes, &[], now));
        assert!(
            partial > 0 && partial < names.len(),
            "expected partial progress saved to cache, got {partial} of {}",
            names.len()
        );

        let resume_cancel = Progress::default();
        let resumed = RefCell::new(Vec::new());
        measure_overview_with(
            &env,
            &volumes,
            &[],
            &resume_cancel,
            |_| false,
            || now,
            |snapshot| resumed.borrow_mut().push(snapshot),
        )
        .expect("resume run");
        let final_snapshot = resumed.borrow().last().cloned().expect("final snapshot");
        assert_eq!(measured_count(&final_snapshot), names.len());
    }

    #[test]
    fn cleanup_check_and_clean_recheck_proof_and_cargo_lock() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = paths::canonical(dir.path()).expect("canonical tempdir");
        let env = test_env(&root);
        let project = env.home.join("demo");
        let target = project.join("target");
        let cargo_cache = env.home.join(".cargo/registry/cache");
        std::fs::create_dir_all(target.join("debug")).expect("target");
        std::fs::create_dir_all(&cargo_cache).expect("cache");
        std::fs::write(project.join("Cargo.toml"), "[package]\nname = \"demo\"\n").expect("toml");
        std::fs::write(
            target.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .expect("tag");

        let scratch_ops = ops::Paths {
            state: root.join("ops-state"),
            settings: root.join("settings.json"),
            trash: env.trash.clone(),
        };
        let mut client = ops::Client::new(scratch_ops, None);

        assert!(check_cleanup(Path::new("relative/target")).is_err());
        assert!(clean(Path::new("relative/target"), &mut client).is_err());

        let build_detail = check_cleanup_in(&env, &target).expect("valid build output");
        assert!(build_detail.contains("demo"));
        assert!(build_detail.contains("Trash"));

        let cache_detail = check_cleanup_in(&env, &cargo_cache).expect("valid tool cache");
        assert!(cache_detail.contains("Cargo"));
        assert!(cache_detail.contains("Trash"));

        let lock_path = target.join("debug/.cargo-lock");
        std::fs::write(&lock_path, "").expect("lock file");
        let held = std::fs::File::open(&lock_path).expect("open lock");
        held.lock().expect("lock");
        let check_err = check_cleanup_in(&env, &target).unwrap_err();
        assert!(check_err.contains("Cargo is building"), "{check_err}");
        let clean_err = clean_in(&env, &target, &mut client).unwrap_err();
        assert!(clean_err.contains("Cargo is building"), "{clean_err}");
        // Unlock explicitly before drop so child processes from parallel tests cannot inherit the lock.
        held.unlock().expect("unlock");
        drop(held);

        assert!(check_cleanup_in(&env, &target).is_ok());
        let owner_err = clean_in(&env, &target, &mut client).unwrap_err();
        assert!(
            !owner_err.contains("no longer safe") && !owner_err.contains("Cargo is building"),
            "{owner_err}"
        );

        std::fs::rename(target.join("CACHEDIR.TAG"), target.join("TAG.bak")).expect("move tag");
        let no_tag_check = check_cleanup_in(&env, &target).unwrap_err();
        assert!(no_tag_check.contains("no longer safe"), "{no_tag_check}");
        let no_tag_clean = clean_in(&env, &target, &mut client).unwrap_err();
        assert!(no_tag_clean.contains("no longer safe"), "{no_tag_clean}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn overview_omits_non_utf8_actionable_paths() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let root = paths::canonical(dir.path()).expect("canonical tempdir");
        let env = test_env(&root);
        let good = env.home.join("GoodFolder");
        let bad = env.home.join(OsStr::from_bytes(b"bad-\xff-folder"));
        std::fs::create_dir_all(&good).expect("good dir");
        std::fs::create_dir_all(&bad).expect("bad dir");

        let volumes = vec![startup_volume(&root, 1_000_000_000, 800_000_000)];
        let storage = overview_with(&env, &volumes, &[], overview::now());
        let all_paths: Vec<&str> = storage
            .sections
            .iter()
            .flat_map(|s| s.rows.iter().map(|r| r.path.as_str()))
            .collect();
        assert!(all_paths.contains(&good.to_str().expect("utf8")));
        assert!(all_paths.iter().all(|p| !p.contains('\u{FFFD}')));
        assert!(all_paths.iter().all(|p| !p.contains("bad-")));
    }

    #[test]
    fn worktrees_register_and_truthful_removability() {
        let Ok(git) = Git::find() else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let root = paths::canonical(dir.path()).expect("canonical tempdir");
        let store = test_store(&root);
        let main_repo = root.join("alpha");
        let linked = root.join("wt-linked");
        let locked = root.join("wt-locked");
        let missing = root.join("wt-missing");
        let replaced = root.join("wt-replaced");
        let nested_outer = root.join("wt-outer");
        let nested_inner = nested_outer.join("wt-inner");
        let with_submod = root.join("wt-submod");
        let gone_bin = root.join("moved-away");
        std::fs::create_dir_all(&gone_bin).expect("gone bin");

        init_repo(&git, &main_repo);
        run_git(
            &git,
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat",
                linked.to_str().expect("utf8"),
            ],
        );
        run_git(
            &git,
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "lock-br",
                locked.to_str().expect("utf8"),
            ],
        );
        run_git(
            &git,
            &main_repo,
            &[
                "worktree",
                "lock",
                "--reason",
                "busy",
                locked.to_str().expect("utf8"),
            ],
        );
        run_git(
            &git,
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "miss-br",
                missing.to_str().expect("utf8"),
            ],
        );
        std::fs::rename(&missing, gone_bin.join("missing")).expect("move missing");

        run_git(
            &git,
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "repl-br",
                replaced.to_str().expect("utf8"),
            ],
        );
        std::fs::rename(&replaced, gone_bin.join("replaced")).expect("move replaced");
        init_repo(&git, &replaced);

        run_git(
            &git,
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "outer-br",
                nested_outer.to_str().expect("utf8"),
            ],
        );
        run_git(
            &git,
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "inner-br",
                nested_inner.to_str().expect("utf8"),
            ],
        );
        run_git(
            &git,
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "sub-br",
                with_submod.to_str().expect("utf8"),
            ],
        );
        std::fs::create_dir_all(main_repo.join(".git/worktrees/wt-submod/modules"))
            .expect("create modules dir");

        worktrees::register(&git, &store, &linked).expect("register");
        let repos = store.repositories().expect("repos");
        assert_eq!(repos.len(), 1);

        let trees = worktrees_from(&git, &repos, Some(&root));
        let by_path = |p: &Path| -> &Tree {
            let s = p.to_str().expect("utf8");
            trees
                .iter()
                .find(|t| t.path == s)
                .unwrap_or_else(|| panic!("missing tree {s} in {trees:?}"))
        };

        for p in [
            &main_repo,
            &linked,
            &locked,
            &missing,
            &replaced,
            &nested_outer,
            &nested_inner,
            &with_submod,
        ] {
            let tree = by_path(p);
            let core_ok = worktrees::removal(&git, &main_repo, p).is_ok();
            assert_eq!(
                tree.removable,
                core_ok,
                "removability mismatch for {}: tree={tree:?}, core_ok={core_ok}",
                p.display()
            );
        }

        assert_eq!(by_path(&main_repo).repo, "alpha");
        assert_eq!(by_path(&main_repo).branch, "main");
        assert_eq!(by_path(&main_repo).detail, "main worktree");
        assert!(!by_path(&main_repo).removable);
        assert!(by_path(&linked).removable);
        assert!(!by_path(&locked).removable);
        assert!(by_path(&locked).detail.contains("locked (busy)"));
        assert!(!by_path(&locked).detail.ends_with(" · "));
        assert!(by_path(&missing).removable);
        assert!(by_path(&missing).detail.contains("missing"));
        assert!(!by_path(&replaced).removable);
        assert!(by_path(&replaced).detail.contains("replaced"));
        assert!(!by_path(&nested_outer).removable);
        assert!(by_path(&nested_inner).removable);
        assert!(!by_path(&with_submod).removable);
        assert!(by_path(&with_submod).detail.contains("has submodules"));

        let json: serde_json::Value = serde_json::to_value(by_path(&linked)).expect("serialize");
        assert_eq!(json["repo"], "alpha");
        assert_eq!(json["name"], "wt-linked");
        assert_eq!(json["branch"], "feat");
        assert_eq!(json["removable"], true);
        assert!(json["path"].is_string());
        assert!(json["detail"].is_string());
    }

    #[cfg(unix)]
    #[test]
    fn worktrees_handles_bare_detached_stale_and_symlinked() {
        let Ok(git) = Git::find() else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let root = paths::canonical(dir.path()).expect("canonical tempdir");
        let store = test_store(&root);
        let gone_bin = root.join("moved-away");
        std::fs::create_dir_all(&gone_bin).expect("gone bin");

        let seed = root.join("seed");
        init_repo(&git, &seed);
        let bare = root.join("bare.git");
        run_git(
            &git,
            &root,
            &[
                "clone",
                "--bare",
                seed.to_str().expect("utf8"),
                bare.to_str().expect("utf8"),
            ],
        );

        let detached = root.join("wt-detached");
        run_git(
            &git,
            &bare,
            &[
                "worktree",
                "add",
                "--detach",
                detached.to_str().expect("utf8"),
                "HEAD",
            ],
        );

        let stale = root.join("wt-stale");
        run_git(
            &git,
            &bare,
            &[
                "worktree",
                "add",
                "-b",
                "stale-br",
                stale.to_str().expect("utf8"),
            ],
        );
        std::fs::rename(stale.join(".git"), gone_bin.join("stale-dot-git")).expect("move .git");

        let symlinked = root.join("wt-symlink");
        let real_target = root.join("wt-real-target");
        run_git(
            &git,
            &bare,
            &[
                "worktree",
                "add",
                "-b",
                "sym-br",
                symlinked.to_str().expect("utf8"),
            ],
        );
        std::fs::rename(&symlinked, &real_target).expect("move target");
        std::os::unix::fs::symlink(&real_target, &symlinked).expect("symlink");

        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let non_utf8 = root.join(OsStr::from_bytes(b"wt-\xff-bad"));
            let status = Command::new(&git.program)
                .arg("-C")
                .arg(&bare)
                .arg("worktree")
                .arg("add")
                .arg("-b")
                .arg("nonutf8-br")
                .arg(&non_utf8)
                .output()
                .expect("git worktree add non-utf8");
            assert!(status.status.success());
        }

        worktrees::register(&git, &store, &bare).expect("register bare");
        let repos = store.repositories().expect("repos");
        let trees = worktrees_from(&git, &repos, Some(&root));

        let by_path = |p: &Path| -> &Tree {
            let s = p.to_str().expect("utf8");
            trees
                .iter()
                .find(|t| t.path == s)
                .unwrap_or_else(|| panic!("missing tree {s} in {trees:?}"))
        };

        assert_eq!(by_path(&bare).branch, "bare");
        assert!(!by_path(&bare).removable);
        assert!(by_path(&detached).branch.starts_with("detached at "));
        assert!(by_path(&detached).removable);
        assert_eq!(
            by_path(&stale).removable,
            worktrees::removal(&git, &bare, &stale).is_ok()
        );
        assert!(by_path(&stale).removable);
        assert!(!by_path(&symlinked).removable);
        assert_eq!(
            by_path(&symlinked).removable,
            worktrees::removal(&git, &bare, &symlinked).is_ok()
        );
        assert!(trees.iter().all(|t| !t.path.contains('\u{FFFD}')));
        #[cfg(target_os = "linux")]
        assert!(trees.iter().all(|t| t.branch != "nonutf8-br"));
    }

    #[test]
    fn worktrees_keeps_unavailable_registered_repo_without_failing_others() {
        let Ok(git) = Git::find() else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let root = paths::canonical(dir.path()).expect("canonical tempdir");
        let store = test_store(&root);
        let live = root.join("live-repo");
        init_repo(&git, &live);
        worktrees::register(&git, &store, &live).expect("register live");
        store
            .register_repository(Registration {
                common_dir: root.join("gone-repo/.git"),
                path: root.join("gone-repo"),
            })
            .expect("register gone");

        let repos = store.repositories().expect("repos");
        let trees = worktrees_from(&git, &repos, Some(&root));
        assert_eq!(trees.len(), 2);
        let gone = trees
            .iter()
            .find(|t| t.name == "gone-repo")
            .expect("gone row");
        assert!(!gone.removable);
        assert!(gone.detail.contains("no longer exists"));
        assert!(trees.iter().any(|t| t.name == "live-repo"));
    }
}
