//! In-app updates for the Blood desktop: checks GitHub for newer `v*-blood.*`
//! releases, downloads and verifies them through `monodrive_core::updates`,
//! and restarts into the installed copy. Only a release copy that can replace
//! itself reaches the network; debug and dev builds never do.

use chrono::{DateTime, Utc};
use monodrive_core::updates::{self, Change, Channel, Release};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

/// The most releases the popover lists.
const SHOWN: usize = 5;
/// The most changes listed per release.
const CHANGES: usize = 7;

#[derive(Deserialize)]
pub(crate) enum Task {
    Check {
        #[serde(default)]
        #[expect(
            dead_code,
            reason = "Blood Alpha accepts the channel field for Settings parity while isolating updates to v*-blood.*."
        )]
        channel: Channel,
    },
    Install,
    Restart,
    OpenUrl {
        url: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct ChangeInfo {
    pub(crate) title: Option<String>,
    pub(crate) text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct ReleaseInfo {
    pub(crate) version: String,
    pub(crate) published: String,
    pub(crate) age: String,
    pub(crate) highlights: Option<String>,
    pub(crate) changes: Vec<ChangeInfo>,
    pub(crate) more: Option<String>,
    pub(crate) stats: Option<String>,
    pub(crate) page: String,
}

#[derive(Serialize)]
pub(crate) enum Event {
    Checked {
        can_update: bool,
        cant_reason: String,
        version: String,
        releases: Vec<ReleaseInfo>,
        error: Option<String>,
    },
    Progress {
        fraction: f32,
    },
    Installed,
    Failed {
        error: String,
    },
    Restarting,
}

#[derive(Default)]
struct Inner {
    /// Cached result of `installed_app()`: `None` until checked once, `Some(None)`
    /// when this copy can't update itself.
    app: Option<Option<PathBuf>>,
    pending: Vec<Release>,
    restart_path: Option<PathBuf>,
}

#[derive(Default)]
pub(crate) struct State(Mutex<Inner>);

impl State {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn run(
        &self,
        id: u64,
        task: Task,
        tx: &crate::service::Sender,
    ) -> Result<crate::service::Event, String> {
        match task {
            Task::Check { channel: _ } => {
                let app = {
                    let known = self.lock().app.clone();
                    match known {
                        Some(app) => app,
                        None => {
                            let app = updates::installed_app();
                            self.lock().app = Some(app.clone());
                            app
                        }
                    }
                };
                let (releases, error) = match app {
                    Some(_) => match updates::pending_blood() {
                        Ok(found) => {
                            let now = Utc::now();
                            let infos: Vec<ReleaseInfo> = found
                                .iter()
                                .take(SHOWN)
                                .map(|release| release_info(release, now))
                                .collect();
                            self.lock().pending = found;
                            (infos, None)
                        }
                        Err(error) => (Vec::new(), Some(error)),
                    },
                    None => (Vec::new(), None),
                };
                Ok(crate::service::Event::Updates {
                    event: Event::Checked {
                        can_update: app.is_some(),
                        cant_reason: if app.is_some() {
                            String::new()
                        } else {
                            cant_update().into()
                        },
                        version: monodrive_core::VERSION.into(),
                        releases,
                        error,
                    },
                })
            }
            Task::Install => {
                let (release, app) = {
                    let guard = self.lock();
                    (guard.pending.first().cloned(), guard.app.clone().flatten())
                };
                let (Some(release), Some(app)) = (release, app) else {
                    return Ok(crate::service::Event::Updates {
                        event: Event::Failed {
                            error: cant_update().into(),
                        },
                    });
                };
                let restart_into = updates::restart_into(&app);
                let progress_tx = tx.clone();
                let result = updates::install(&release, &app, |fraction| {
                    progress_tx.post(
                        id,
                        crate::service::Event::Updates {
                            event: Event::Progress { fraction },
                        },
                    );
                });
                match result {
                    Ok(()) => {
                        self.lock().restart_path = restart_into.or(Some(app));
                        Ok(crate::service::Event::Updates {
                            event: Event::Installed,
                        })
                    }
                    Err(error) => Ok(crate::service::Event::Updates {
                        event: Event::Failed { error },
                    }),
                }
            }
            Task::Restart => {
                let path = self.lock().restart_path.clone();
                crate::platform::relaunch(path.as_deref())?;
                Ok(crate::service::Event::Updates {
                    event: Event::Restarting,
                })
            }
            Task::OpenUrl { url } => {
                crate::platform::open_url(&url)?;
                Ok(crate::service::Event::Done)
            }
        }
    }
}

/// Why this copy can't update itself.
pub(crate) fn cant_update() -> &'static str {
    if cfg!(target_os = "macos") {
        "This copy isn't a signed release, so it can't update itself."
    } else if monodrive_core::DEV {
        "This is a dev build, so it can't update itself."
    } else {
        "Update this copy the way you installed it."
    }
}

/// How long ago `published` was, as "2h ago".
pub(crate) fn age(published: &str, now: DateTime<Utc>) -> Option<String> {
    let published = DateTime::parse_from_rfc3339(published).ok()?;
    let minutes = (now - published.with_timezone(&Utc)).num_minutes().max(0);
    Some(match minutes {
        0..60 => format!("{minutes}m ago"),
        60..1440 => format!("{}h ago", minutes / 60),
        _ => format!("{}d ago", minutes / 1440),
    })
}

fn release_info(release: &Release, now: DateTime<Utc>) -> ReleaseInfo {
    format_release(
        &release.version.to_string(),
        &release.published,
        &release.notes,
        &release.page,
        now,
    )
}

fn format_release(
    version: &str,
    published: &str,
    notes: &updates::Notes,
    page: &str,
    now: DateTime<Utc>,
) -> ReleaseInfo {
    ReleaseInfo {
        version: version.to_owned(),
        published: published.to_owned(),
        age: age(published, now).unwrap_or_default(),
        highlights: notes.highlights.clone(),
        changes: notes
            .changes
            .iter()
            .take(CHANGES)
            .map(|change: &Change| ChangeInfo {
                title: change.title.clone(),
                text: change.text.clone(),
            })
            .collect(),
        more: notes.more.clone(),
        stats: notes.stats.clone(),
        page: page.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monodrive_core::updates::Notes;

    #[test]
    fn age_counts_minutes_hours_and_days() {
        let now = DateTime::parse_from_rfc3339("2026-10-31T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let ago = |at: &str| age(at, now);
        assert_eq!(ago("2026-10-31T11:58:00Z").as_deref(), Some("2m ago"));
        assert_eq!(ago("2026-10-31T10:00:00Z").as_deref(), Some("2h ago"));
        assert_eq!(ago("2026-10-29T12:00:00Z").as_deref(), Some("2d ago"));
        assert_eq!(ago(""), None);
    }

    #[test]
    fn release_info_caps_changes_and_formats_age() {
        let now = DateTime::parse_from_rfc3339("2026-12-24T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let changes = (0..10)
            .map(|i| Change {
                title: Some(format!("Item {i}.")),
                text: format!("Detail {i}."),
            })
            .collect();
        let notes = Notes {
            highlights: Some("Highlights".into()),
            changes,
            more: Some("Plus 3 more bug fixes and improvements.".into()),
            stats: Some("10 changes from 2 contributors".into()),
        };
        let info = format_release(
            "0.2.1-blood.3",
            "2026-12-24T10:00:00Z",
            &notes,
            "https://github.com/donnes/monodrive/releases/tag/v0.2.1-blood.3",
            now,
        );
        assert_eq!(info.version, "0.2.1-blood.3");
        assert_eq!(info.age, "2h ago");
        assert_eq!(info.changes.len(), CHANGES);
        assert_eq!(info.changes[0].title.as_deref(), Some("Item 0."));
    }

    #[test]
    fn dev_build_never_contacts_the_network_on_check() {
        let state = State::default();
        let tx = crate::service::Sender::new(|_, _| {});
        let event = state
            .run(
                1,
                Task::Check {
                    channel: Channel::Stable,
                },
                &tx,
            )
            .unwrap();
        let crate::service::Event::Updates {
            event:
                Event::Checked {
                    can_update,
                    cant_reason,
                    releases,
                    error,
                    ..
                },
        } = event
        else {
            panic!("expected Updates::Checked");
        };
        assert!(!can_update);
        assert!(!cant_reason.is_empty());
        assert!(releases.is_empty());
        assert!(error.is_none());
    }
}
