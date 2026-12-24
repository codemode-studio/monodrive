//! System notifications on macOS (absent on Linux, as in GPUI): LocalSend
//! offers and results, startup disk running low, and clean Git worktrees past
//! the configured GB threshold, with a 7-day quiet period kept in
//! `notified.json`. Nothing posts while Monodrive is frontmost or unattended.

#[cfg(target_os = "macos")]
mod macos;

use crate::onboarding::IndexGate;
use crate::service::Sender;
use crate::settings;
use monodrive_core::cloud;
use monodrive_core::disk;
use monodrive_core::entries::Entry;
use monodrive_core::overview::{self, Env, Headline, Suggestion};
use monodrive_core::places::Store;
use monodrive_core::search::{Looks, Scope, Search};
use monodrive_core::storage;
use monodrive_core::volumes;
use monodrive_core::worktrees::Git;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Notifications are supported on macOS and absent on Linux.
pub(crate) const AVAILABLE: bool = cfg!(target_os = "macos");

/// A storage notice says so once, then keeps quiet this long (7 days).
const QUIET: u64 = 7 * 24 * 60 * 60;

pub(crate) const LOW_DISK: &str = "low-disk";
pub(crate) const WORKTREES: &str = "worktrees";

#[cfg(target_os = "macos")]
const NOTIFICATIONS_PANE: &str =
    "x-apple.systempreferences:com.apple.Notifications-Settings.extension";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(crate) enum Kind {
    LocalSendOffer,
    LocalSendEnded,
    LowDisk,
    Worktrees,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
pub(crate) struct Action {
    pub(crate) id: String,
    pub(crate) label: String,
}

#[derive(Deserialize)]
pub(crate) enum Task {
    Post {
        kind: Kind,
        tag: String,
        body: String,
        #[serde(default)]
        actions: Vec<Action>,
    },
    Dismiss {
        tag: String,
    },
    CheckStorage,
    OpenSettings,
    Status,
}

#[derive(Serialize)]
pub(crate) enum Event {
    Status {
        available: bool,
    },
    #[cfg(target_os = "macos")]
    Activated {
        tag: String,
        action: Option<String>,
    },
}

/// Whether an agent runs this dev build unattended.
fn unattended() -> bool {
    monodrive_core::DEV && std::env::var_os("MONODRIVE_UNATTENDED").is_some()
}

/// Preferences governing whether a notification kind is wanted.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Prefs {
    pub(crate) notifications: bool,
    pub(crate) localsend_offers: bool,
    pub(crate) localsend_ended: bool,
    pub(crate) low_disk: bool,
    pub(crate) worktrees: bool,
    pub(crate) worktrees_over_gb: u32,
}

impl Prefs {
    fn load() -> Self {
        let s = settings::load().unwrap_or_default();
        let flag = |key: &str| s.get::<Option<bool>>(key).unwrap_or(true);
        let over = s
            .get::<Option<u32>>("notify_worktrees_over")
            .unwrap_or(20)
            .clamp(5, 100);
        Self {
            notifications: flag("notifications"),
            localsend_offers: flag("notify_localsend_offers"),
            localsend_ended: flag("notify_localsend_ended"),
            low_disk: flag("notify_low_disk"),
            worktrees: flag("notify_worktrees"),
            worktrees_over_gb: over,
        }
    }

    pub(crate) fn wanted(&self, kind: Kind) -> bool {
        !unattended()
            && self.notifications
            && match kind {
                Kind::LocalSendOffer => self.localsend_offers,
                Kind::LocalSendEnded => self.localsend_ended,
                Kind::LowDisk => self.low_disk,
                Kind::Worktrees => self.worktrees,
            }
    }
}

/// When each storage notice was last said, in seconds since 1970, kept in
/// `notified.json` in the support folder so a relaunch doesn't say it again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Said {
    #[serde(default)]
    pub(crate) low_disk: Option<u64>,
    #[serde(default)]
    pub(crate) worktrees: Option<u64>,
}

impl Said {
    fn path() -> Option<PathBuf> {
        Some(monodrive_core::support_dir()?.join("notified.json"))
    }

    pub(crate) fn read_from(path: &std::path::Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub(crate) fn save_to(&self, path: &std::path::Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_vec(self) {
            let _ = std::fs::write(path, json);
        }
    }

    pub(crate) fn read() -> Self {
        Self::path()
            .map(|path| Self::read_from(&path))
            .unwrap_or_default()
    }

    pub(crate) fn save(&self) {
        if let Some(path) = Self::path() {
            self.save_to(&path);
        }
    }
}

pub(crate) struct Storage {
    pub(crate) low: Option<(Headline, u64)>,
    pub(crate) worktrees: Option<Suggestion>,
    pub(crate) said: Said,
    pub(crate) allowed: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Notice {
    kind: Kind,
    tag: &'static str,
    body: String,
}

fn title_for(kind: Kind) -> &'static str {
    match kind {
        Kind::LocalSendOffer | Kind::LocalSendEnded => "LocalSend",
        Kind::LowDisk | Kind::Worktrees => monodrive_core::APP_NAME,
    }
}

/// What's worth saying: a low disk, and clean worktrees past `over_gb`, each
/// unless it was said within the week.
fn notices(found: &Storage, over_gb: u32, said: &Said, now: u64) -> Vec<Notice> {
    let quiet = |last: Option<u64>| last.is_some_and(|last| now < last.saturating_add(QUIET));
    let mut notices = Vec::new();
    if let Some((disk, freeable)) = &found.low
        && !quiet(said.low_disk)
    {
        let free = format_bytes(disk.free);
        let body = match freeable {
            0 => format!("{} has {free} free.", disk.name),
            bytes => format!(
                "{} has {free} free. Monodrive found {} you can free in Overview.",
                disk.name,
                format_bytes(*bytes)
            ),
        };
        notices.push(Notice {
            kind: Kind::LowDisk,
            tag: LOW_DISK,
            body,
        });
    }
    if let Some(worktrees) = &found.worktrees
        && worktrees.size.unshared >= u64::from(over_gb) * 1_000_000_000
        && !quiet(said.worktrees)
    {
        let size = format_bytes(worktrees.size.unshared);
        let size = if worktrees.size.complete {
            size
        } else {
            format!("at least {size}")
        };
        notices.push(Notice {
            kind: Kind::Worktrees,
            tag: WORKTREES,
            body: format!(
                "{} take {size}. Git says they hold nothing their repositories don't.",
                count(worktrees.worktrees().len(), "clean worktree"),
            ),
        });
    }
    notices
}

fn format_bytes(size: u64) -> String {
    if size < 1_000 {
        return count(size as usize, "byte");
    }
    if size < 1_000_000 {
        return format!("{} KB", (size + 500) / 1_000);
    }
    if size < 1_000_000_000 {
        return format!("{:.1} MB", size as f64 / 1_000_000.0);
    }
    format!("{:.2} GB", size as f64 / 1_000_000_000.0)
}

fn count(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

/// Registers the macOS notification response delegate once the desktop service
/// attaches. No-op on Linux.
pub(crate) fn listen(tx: Sender) {
    #[cfg(target_os = "macos")]
    macos::listen(tx);
    #[cfg(not(target_os = "macos"))]
    let _ = tx;
}

fn post_with_prefs(
    prefs: &Prefs,
    kind: Kind,
    tag: String,
    body: String,
    actions: Vec<Action>,
) -> bool {
    if !AVAILABLE || !prefs.wanted(kind) {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        if macos::in_front() {
            return false;
        }
        macos::show(tag, title_for(kind).into(), body, actions);
        true
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (tag, body, actions, title_for(kind));
        false
    }
}

fn allowed() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::allowed()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

fn find_files(gate: &IndexGate, name: &str, limit: usize) -> Result<Vec<Entry>, String> {
    let index = gate.for_search()?;
    let query = Search {
        text: name.to_owned(),
        looks: Looks::Names,
        scope: Scope::Everywhere,
    };
    Ok(index
        .run(&query, limit, Default::default())?
        .hits
        .into_iter()
        .map(|hit| hit.entry)
        .collect())
}

fn look_at_storage(gate: &IndexGate, low: bool, worktrees: bool) -> Option<Storage> {
    let home = monodrive_core::expand_home("~");
    let trash = disk::home_trash()?;
    let store = Store::user()?;
    let cloud_folders = cloud::folders(&home);
    let env = Env::new(home, trash, store);
    let volumes = volumes::list();
    let now = overview::now();

    let clean = worktrees
        .then(|| {
            let git = Git::find().ok()?;
            let _ =
                overview::check_worktrees(&env, &git, |name, limit| find_files(gate, name, limit));
            let (_, due) = overview::clean_worktrees(&env, &volumes, now);
            let progress = storage::Progress::default();
            for folder in due {
                overview::measure(&env, &folder, &progress, None, overview::now());
            }
            overview::clean_worktrees(&env, &volumes, overview::now()).0
        })
        .flatten();

    let disk = low
        .then(|| {
            let about = overview::read(&env, &volumes, &cloud_folders, &|_| false, overview::now());
            let headline = about.headline.filter(|disk| disk.low)?;
            let trash_bytes = headline.trash.map_or(0, |trash| trash.unshared);
            let freeable = about
                .suggestions
                .iter()
                .map(|suggestion| suggestion.size.unshared)
                .sum::<u64>()
                + trash_bytes;
            Some((headline, freeable))
        })
        .flatten();

    Some(Storage {
        low: disk,
        worktrees: clean,
        said: Said::read(),
        allowed: allowed(),
    })
}

pub(crate) fn run(task: Task, gate: &IndexGate) -> Result<crate::service::Event, String> {
    match task {
        Task::Status => Ok(crate::service::Event::Notify {
            event: Event::Status {
                available: AVAILABLE,
            },
        }),
        Task::OpenSettings => {
            #[cfg(target_os = "macos")]
            crate::platform::open_url(NOTIFICATIONS_PANE)?;
            Ok(crate::service::Event::Done)
        }
        Task::Post {
            kind,
            tag,
            body,
            actions,
        } => {
            let prefs = Prefs::load();
            let _ = post_with_prefs(&prefs, kind, tag, body, actions);
            Ok(crate::service::Event::Done)
        }
        Task::Dismiss { tag } => {
            #[cfg(target_os = "macos")]
            macos::dismiss(&tag);
            #[cfg(not(target_os = "macos"))]
            let _ = tag;
            Ok(crate::service::Event::Done)
        }
        Task::CheckStorage => {
            if !AVAILABLE {
                return Ok(crate::service::Event::Done);
            }
            let prefs = Prefs::load();
            let low = prefs.wanted(Kind::LowDisk);
            let worktrees = prefs.wanted(Kind::Worktrees);
            if !low && !worktrees {
                return Ok(crate::service::Event::Done);
            }
            if let Some(found) = look_at_storage(gate, low, worktrees) {
                let now = overview::now();
                let to_post = notices(&found, prefs.worktrees_over_gb, &found.said, now);
                let mut said = found.said;
                let mut changed = false;
                for notice in to_post {
                    if post_with_prefs(&prefs, notice.kind, notice.tag.into(), notice.body, vec![])
                        && found.allowed
                    {
                        match notice.kind {
                            Kind::LowDisk => said.low_disk = Some(now),
                            _ => said.worktrees = Some(now),
                        }
                        changed = true;
                    }
                }
                if changed {
                    said.save();
                }
            }
            Ok(crate::service::Event::Done)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monodrive_core::overview::{Evidence, Measured};

    const NOW: u64 = 1_800_000_000;
    const GB: u64 = 1_000_000_000;

    fn found(free: u64, worktrees: u64) -> Storage {
        let disk = Headline {
            name: "Macintosh HD".into(),
            total: 500 * GB,
            free,
            trash: None,
            system: None,
            low: true,
        };
        let size = Measured {
            on_disk: worktrees,
            unshared: worktrees,
            at: NOW,
            complete: true,
        };
        Storage {
            low: Some((disk, 12 * GB)),
            worktrees: Some(Suggestion {
                evidence: Evidence::Worktrees {
                    worktrees: vec!["/a".into(), "/b".into()],
                    repositories: vec!["app".into()],
                },
                folders: Vec::new(),
                size,
            }),
            said: Said::default(),
            allowed: true,
        }
    }

    #[test]
    fn storage_is_said_past_its_line_then_not_again_for_a_week() {
        let kinds = |notices: Vec<Notice>| notices.iter().map(|n| n.kind).collect::<Vec<_>>();
        let said = Said::default();
        let first = notices(&found(40 * GB, 24 * GB), 20, &said, NOW);
        assert_eq!(
            first[0].body,
            "Macintosh HD has 40.00 GB free. Monodrive found 12.00 GB you can free in Overview."
        );
        assert_eq!(
            first[1].body,
            "2 clean worktrees take 24.00 GB. Git says they hold nothing their repositories don't."
        );
        assert_eq!(
            kinds(notices(&found(40 * GB, 19 * GB), 20, &said, NOW)),
            [Kind::LowDisk],
            "under the line it picked"
        );

        let said = Said {
            low_disk: Some(NOW),
            worktrees: Some(NOW),
        };
        let day = 24 * 60 * 60;
        assert!(notices(&found(40 * GB, 24 * GB), 20, &said, NOW + 6 * day).is_empty());
        assert_eq!(
            kinds(notices(&found(40 * GB, 24 * GB), 20, &said, NOW + 7 * day)),
            [Kind::LowDisk, Kind::Worktrees]
        );
    }

    #[test]
    fn notified_json_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notified.json");
        assert_eq!(Said::read_from(&path), Said::default());
        let saved = Said {
            low_disk: Some(NOW),
            worktrees: Some(NOW + 10),
        };
        saved.save_to(&path);
        assert_eq!(Said::read_from(&path), saved);
    }
}
