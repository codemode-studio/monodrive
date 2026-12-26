use super::{Answer, Run, absolute, json};
use crate::storage;
use monodrive_core::{
    cloud::{self, CloudFolder},
    ops,
    overview::{self, Env, Overview, Part},
    sizes,
    storage::Stop,
    volumes::{self, Volume},
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize)]
pub(super) enum Ask {
    Env,
    Volumes,
    CloudFolders,
    Read {
        env: Env,
        volumes: Vec<Volume>,
        cloud: Vec<CloudFolder>,
        now: u64,
    },
    Measurable {
        due: Vec<PathBuf>,
        volumes: Vec<Volume>,
    },
    Measure {
        env: Env,
        folder: PathBuf,
        now: u64,
    },
    Scan {
        env: Env,
        mount: PathBuf,
        now: u64,
    },
    AgentChanges {
        since: u64,
        limit: usize,
    },
}

/// An `Overview`, and what its methods say about it, which the `overview`
/// tool says too.
#[derive(Serialize)]
struct Read {
    parts: Vec<(Part, u64)>,
    suggested: Vec<Suggested>,
    about: Overview,
}

#[derive(Serialize)]
struct Suggested {
    title: String,
    why: String,
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Env => json(&storage::overview_env()?),
            Self::Volumes => json(&volumes::list()),
            Self::CloudFolders => {
                json(&storage::home_dir().map_or_else(Vec::new, |home| cloud::folders(&home)))
            }
            Self::Read {
                env,
                volumes,
                cloud,
                now,
            } => {
                let about = overview::read(&env, &volumes, &cloud, &|_| false, now);
                json(&Read {
                    parts: about.parts(),
                    suggested: about
                        .suggestions
                        .iter()
                        .map(|suggestion| Suggested {
                            title: suggestion.title(),
                            why: suggestion.why(),
                        })
                        .collect(),
                    about,
                })
            }
            Self::Measurable { due, volumes } => json(
                &overview::measurable(&due, &volumes, sizes::needs_consent)
                    .iter()
                    .map(|folder| folder.to_string_lossy())
                    .collect::<Vec<_>>(),
            ),
            Self::Measure { env, folder, now } => json(&cloud::without_downloads(|| {
                overview::measure(&env, &folder, &run.progress, None, now)
            })),
            // The report lists every folder on the drive, so what's kept of it
            // is recorded here instead of crossing.
            Self::Scan { env, mount, now } => {
                let report = monodrive_core::storage::scan(absolute(&mount)?, &run.progress, None)?;
                if report.stopped == Some(Stop::Cancelled) {
                    return json(&None::<overview::Scan>);
                }
                let volumes = volumes::list();
                let volume = overview::volume_at(&volumes, &mount)
                    .ok_or_else(|| format!("{} is no longer mounted.", mount.display()))?;
                json(&Some(overview::record_scan(&env, volume, &report, now)?))
            }
            Self::AgentChanges { since, limit } => json(
                &ops::Paths::user()
                    .map_or_else(Vec::new, |paths| ops::agent_changes(&paths, since, limit)),
            ),
        }
    }
}
