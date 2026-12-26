//! What the Overview and Worktrees pages change: cleaning up a suggestion,
//! trashing a scanned folder, removing a download and adding a repository.

use monodrive_core::Origin;
use monodrive_core::cloud;
use monodrive_core::disk;
use monodrive_core::ops;
use monodrive_core::overview::{self, Env, Evidence};
use monodrive_core::paths;
use monodrive_core::places;
use monodrive_core::worktrees::{self, Git};
use std::path::{Path, PathBuf};

pub(crate) fn check_cleanup(path: &Path) -> Result<String, String> {
    check_cleanup_in(&overview_env()?, path)
}

pub(crate) fn clean(path: &Path, client: &mut ops::Client) -> Result<ops::Outcome, String> {
    clean_in(&overview_env()?, path, client)
}

pub(crate) fn register(folder: &Path) -> Result<(), String> {
    let store = user_store()?;
    let git = Git::find()?;
    worktrees::register(&git, &store, folder).map(|_| ())
}

fn user_store() -> Result<places::Store, String> {
    places::Store::user().ok_or_else(|| "Couldn't locate Monodrive's data folder.".to_string())
}

pub(crate) fn overview_env() -> Result<Env, String> {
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

pub(crate) fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let key = "USERPROFILE";
    #[cfg(not(windows))]
    let key = "HOME";
    std::env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
