//! What the Overview page shows, measures and cleans up, which
//! `monodrive_core::overview` decides.

use super::{Answer, Run, absolute, json, worktrees};
use crate::storage as user;
use monodrive_core::{
    Origin,
    cloud::{self, CloudFolder},
    ops::Client,
    overview::{self, Env, Group, Headline, Location, Measured, Part, Suggestion},
    sizes, storage,
    volumes::Volume,
};
use serde::{Deserialize, Serialize};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
pub(super) enum Ask {
    Env,
    Volumes,
    CloudFolders,
    /// What's saved, walking nothing.
    Read {
        env: Env,
        volumes: Vec<Volume>,
        cloud: Vec<CloudFolder>,
    },
    /// Looks for projects and caches where the index says some are, and with
    /// `worktrees` asks Git which worktrees are clean.
    Discover {
        env: Env,
        worktrees: bool,
    },
    /// Those of `due` that may be measured without asking the user.
    Measurable {
        due: Vec<PathBuf>,
        volumes: Vec<Volume>,
    },
    Measure {
        env: Env,
        folder: PathBuf,
    },
    /// Scans the drive mounted at `mount` and keeps its totals.
    Scan {
        env: Env,
        volumes: Vec<Volume>,
        mount: PathBuf,
    },
    /// Checks a suggestion again and moves its folder to the Trash.
    Clean {
        env: Env,
        path: PathBuf,
    },
    /// Moves a row of a drive's scan to the Trash.
    TrashScanned {
        env: Env,
        path: PathBuf,
    },
    /// Has the total for `path` measured again.
    Forget {
        env: Env,
        path: PathBuf,
    },
    /// The clean worktrees, asked about and measured again first.
    CleanWorktrees {
        env: Env,
        volumes: Vec<Volume>,
    },
}

#[derive(Serialize)]
struct Page {
    headline: Option<Headline>,
    suggestions: Vec<Suggested>,
    parts: Vec<(Part, u64)>,
    stuff: Vec<Group>,
    locations: Vec<Location>,
    due: Vec<String>,
}

#[derive(Serialize)]
struct Suggested {
    title: String,
    why: String,
    size: Measured,
    folders: Vec<(String, Measured)>,
    trash: Option<String>,
    worktrees: Vec<String>,
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl From<&Suggestion> for Suggested {
    fn from(suggestion: &Suggestion) -> Self {
        let folders = suggestion.folders.iter();
        Self {
            title: suggestion.title(),
            why: suggestion.why(),
            size: suggestion.size,
            folders: folders.map(|(path, size)| (shown(path), *size)).collect(),
            trash: suggestion.trash().map(shown),
            worktrees: suggestion
                .worktrees()
                .iter()
                .map(|path| shown(path))
                .collect(),
        }
    }
}

fn device(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|meta| meta.dev())
}

/// Keeps no totals when the drive went away while it was read, which would
/// replace those of its last whole scan.
fn scan(env: &Env, volumes: &[Volume], mount: &Path, run: &Run) -> Result<(), String> {
    let gone = || format!("{} is no longer mounted.", mount.display());
    let volume = overview::volume_at(volumes, mount).ok_or_else(gone)?;
    let on = device(mount);
    let report = storage::scan(mount, &run.progress, None)?;
    if run.progress.is_cancelled() {
        return Ok(());
    }
    if on.is_none() || device(mount) != on {
        return Err(gone());
    }
    overview::record_scan(env, volume, &report, overview::now())?;
    Ok(())
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        let now = overview::now();
        match self {
            Self::Env => {
                let home = user::home_dir().ok_or("Couldn't locate the home folder.")?;
                let trash = monodrive_core::disk::home_trash()
                    .ok_or("Couldn't locate the Trash folder.")?;
                json(&Env::new(home, trash, user::user_store()?))
            }
            Self::Volumes => {
                #[cfg(target_os = "macos")]
                {
                    json(&monodrive_core::volumes::list())
                }
                #[cfg(not(target_os = "macos"))]
                {
                    json(&Vec::<Volume>::new())
                }
            }
            Self::CloudFolders => {
                json(&user::home_dir().map_or_else(Vec::new, |home| cloud::folders(&home)))
            }
            Self::Read {
                env,
                volumes,
                cloud,
            } => {
                let about = overview::read(&env, &volumes, &cloud, &|_| false, now);
                json(&Page {
                    parts: about.parts(),
                    suggestions: about.suggestions.iter().map(Suggested::from).collect(),
                    due: about.due.iter().map(|path| shown(path)).collect(),
                    headline: about.headline,
                    stuff: about.stuff,
                    locations: about.locations,
                })
            }
            Self::Discover { env, worktrees } => {
                let search = |name: &str, limit| run.find(name, limit);
                let git = worktrees::git(run).ok();
                let _ = overview::discover(&env, git.as_ref(), search);
                if let (true, Some(git)) = (worktrees, git) {
                    let _ = overview::check_worktrees(&env, &git, search);
                }
                json(&())
            }
            Self::Measurable { due, volumes } => {
                let ready = overview::measurable(&due, &volumes, sizes::needs_consent);
                json(&ready.iter().map(|path| shown(path)).collect::<Vec<_>>())
            }
            Self::Measure { env, folder } => {
                overview::measure(&env, &folder, &run.progress, None, now);
                json(&())
            }
            Self::Scan {
                env,
                volumes,
                mount,
            } => {
                scan(&env, &volumes, &mount, run)?;
                json(&())
            }
            Self::Clean { env, path } => {
                absolute(&path)?;
                let clean = |ops: &mut Client| overview::clean(&env, &path, Origin::Window, ops);
                json(&run.with_client(clean)?)
            }
            Self::TrashScanned { env, path } => {
                absolute(&path)?;
                let trash =
                    |ops: &mut Client| overview::trash_scan_row(&env, &path, Origin::Window, ops);
                json(&run.with_client(trash)?)
            }
            Self::Forget { env, path } => {
                overview::forget(&env, &path);
                json(&())
            }
            Self::CleanWorktrees { env, volumes } => {
                let search = |name: &str, limit| run.find(name, limit);
                let _ = overview::check_worktrees(&env, &worktrees::git(run)?, search);
                for folder in overview::clean_worktrees(&env, &volumes, now).1 {
                    overview::measure(&env, &folder, &run.progress, None, now);
                }
                let (found, _) = overview::clean_worktrees(&env, &volumes, now);
                json(&found.as_ref().map(Suggested::from))
            }
        }
    }
}
