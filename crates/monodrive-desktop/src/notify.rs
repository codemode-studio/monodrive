//! System notifications on macOS (absent on Linux, as in GPUI): LocalSend
//! offers and results, and what Blood's look at storage finds worth saying
//! (`app/notify_data.blood`), whose dates are kept in `notified.json`.
//! Nothing posts while Monodrive is frontmost or unattended.

#[cfg(target_os = "macos")]
mod macos;

use crate::service::Sender;
use crate::settings;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Notifications are supported on macOS and absent on Linux.
pub(crate) const AVAILABLE: bool = cfg!(target_os = "macos");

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

fn title_for(kind: Kind) -> &'static str {
    match kind {
        Kind::LocalSendOffer | Kind::LocalSendEnded => "LocalSend",
        Kind::LowDisk | Kind::Worktrees => monodrive_core::APP_NAME,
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

/// What a look at storage may say, and when it last said each.
#[derive(Serialize)]
pub(crate) struct Watched {
    low_disk: bool,
    worktrees: bool,
    /// What clean worktrees take before that's worth saying, in GB.
    worktrees_over: u32,
    said: Said,
}

/// `None` when nothing it found would be said.
pub(crate) fn watched() -> Option<Watched> {
    let prefs = Prefs::load();
    let watched = Watched {
        low_disk: prefs.wanted(Kind::LowDisk),
        worktrees: prefs.wanted(Kind::Worktrees),
        worktrees_over: prefs.worktrees_over_gb,
        said: Said::read(),
    };
    (AVAILABLE && (watched.low_disk || watched.worktrees)).then_some(watched)
}

/// Says `body`. False when it wasn't shown, or macOS may have hidden it.
pub(crate) fn say(kind: Kind, tag: String, body: String) -> bool {
    post_with_prefs(&Prefs::load(), kind, tag, body, Vec::new()) && allowed()
}

pub(crate) fn run(task: Task) -> Result<crate::service::Event, String> {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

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
