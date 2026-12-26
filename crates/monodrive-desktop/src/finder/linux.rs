//! Linux's default file browser: `mimeapps.list` for `inode/directory`,
//! `org.freedesktop.FileManager1` activation and session-bus ownership, and
//! `xdg-desktop-portal` FileChooser dialogs.

use super::{Blocked, Status, Viewer};
use crate::chooser;
use monodrive_core::apps;
use std::path::{Path, PathBuf};

/// Blood installs beside Monodrive, and each says for itself whether it opens folders.
const DESKTOP_ID: &str = "monodrive-blood.desktop";
const NAME: &str = "Monodrive Blood";
const APP_ID: &str = if monodrive_core::DEV {
    "monodrive-dev"
} else {
    "monodrive"
};
const FILE_MANAGER: &str = "org.freedesktop.FileManager1";

pub(crate) const GROUP: &str = "File Browser";
pub(crate) const OFFER: &str = "Folders other apps open, open here.";

fn home() -> PathBuf {
    monodrive_core::expand_home("~")
}

pub(crate) fn is_default() -> bool {
    viewer() == Viewer::Monodrive
}

pub(crate) fn status() -> Status {
    let viewer = viewer();
    let dialogs = match viewer {
        Viewer::Monodrive => chooser::registered(),
        _ => chooser::reachable(),
    };
    let blocked = (viewer != Viewer::Monodrive).then(blocker).flatten();
    Status {
        viewer,
        blocked,
        failed: None,
        dialogs,
    }
}

fn desktop_entry() -> Option<apps::App> {
    apps::with_bundle_id(DESKTOP_ID)
        .or_else(|| monodrive_core::appimage().and_then(|_| apps::with_wm_class(APP_ID)))
        .filter(|app| app.name == NAME)
}

fn is_ours(app: &apps::App) -> bool {
    if monodrive_core::DEV {
        return false;
    }
    let Some(id) = app.bundle_id.as_deref() else {
        return false;
    };
    id == DESKTOP_ID
        || (monodrive_core::appimage().is_some()
            && desktop_entry().and_then(|ours| ours.bundle_id).as_deref() == Some(id))
}

fn viewer() -> Viewer {
    match apps::default_for(&home()) {
        Some(app) if is_ours(&app) => Viewer::Monodrive,
        Some(app) => Viewer::Other(app.name),
        None => Viewer::Finder,
    }
}

impl Status {
    pub(crate) fn summary(&self) -> String {
        if let Some(why) = &self.failed {
            return why.clone();
        }
        match (&self.blocked, &self.viewer) {
            (Some(Blocked::DevBuild), _) => {
                "Only Monodrive installed from a release can open your folders.".into()
            }
            (Some(Blocked::NoDesktopEntry), _) => {
                "Install Monodrive's desktop entry to open your folders here.".into()
            }
            (None, Viewer::Other(name)) if self.dialogs => {
                format!("Other apps open folders and choose files here instead of {name}.")
            }
            (None, Viewer::Other(name)) => {
                format!("Folders other apps open, open here instead of {name}.")
            }
            (None, Viewer::Monodrive | Viewer::Finder) if self.dialogs => {
                "Other apps open folders and choose files here.".into()
            }
            (None, Viewer::Monodrive | Viewer::Finder) => OFFER.into(),
        }
    }
}

fn blocker() -> Option<Blocked> {
    if monodrive_core::DEV {
        return Some(Blocked::DevBuild);
    }
    desktop_entry().is_none().then_some(Blocked::NoDesktopEntry)
}

pub(crate) fn set(on: bool) -> Status {
    let now = status();
    let home = home();
    let mut failed = None;
    match (on, &now.viewer) {
        (true, Viewer::Monodrive) | (false, Viewer::Other(_) | Viewer::Finder) => {}
        (true, _) if now.blocked.is_some() => {}
        (true, _) => {
            if let Some(before) = apps::default_for(&home).filter(|app| !is_ours(app))
                && let Some(id) = before.bundle_id
            {
                remember(&id);
            }
            let result = desktop_entry()
                .ok_or_else(|| "Monodrive's desktop entry isn't installed.".to_string())
                .and_then(|app| room_to_set_aside().map(|()| app))
                .and_then(|app| apps::make_default(&app.path, &home))
                .and_then(|()| answer_show_in_folder(true))
                .and_then(|()| match now.dialogs {
                    true => answer_dialogs(true),
                    false => Ok(()),
                });
            failed = result.err();
        }
        (false, Viewer::Monodrive) => {
            let back = remembered()
                .and_then(|id| apps::with_bundle_id(&id))
                .or_else(|| apps::can_open(&home).into_iter().find(|app| !is_ours(app)));
            if let Some(app) = back {
                failed = apps::make_default(&app.path, &home)
                    .and_then(|()| answer_show_in_folder(false))
                    .and_then(|()| answer_dialogs(false))
                    .err();
            }
        }
    }
    Status { failed, ..status() }
}

fn before_path() -> Option<PathBuf> {
    Some(monodrive_core::support_dir()?.join("file-browser-before-blood"))
}

fn remember(id: &str) {
    if id == DESKTOP_ID {
        return;
    }
    if let Some(path) = before_path() {
        let _ = std::fs::write(path, id);
    }
}

fn remembered() -> Option<String> {
    let id = std::fs::read_to_string(before_path()?).ok()?;
    Some(id.trim().to_owned()).filter(|id| !id.is_empty())
}

fn activation_file() -> Option<PathBuf> {
    Some(monodrive_core::data_home()?.join("dbus-1/services/org.freedesktop.FileManager1.service"))
}

fn answer_show_in_folder(on: bool) -> Result<(), String> {
    let file = activation_file().ok_or("HOME isn't set.")?;
    let exe = monodrive_core::current_exe().map_err(|e| e.to_string())?;
    if on {
        let service = service_for(&exe);
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        if present(&file) && !ours(&file, &exe) {
            monodrive_core::disk::rename_new(&file, &set_aside(&file))
                .map_err(|e| format!("{}: {e}", file.display()))?;
        }
        std::fs::write(&file, service).map_err(|e| format!("{}: {e}", file.display()))?;
    } else if ours(&file, &exe) {
        forget(&file)?;
        let aside = set_aside(&file);
        if present(&aside) {
            monodrive_core::disk::rename_new(&aside, &file)
                .map_err(|e| format!("{}: {e}", aside.display()))?;
        }
    }
    crate::platform::sync_file_browser_bus(on);
    Ok(())
}

fn answer_dialogs(on: bool) -> Result<(), String> {
    let exe = monodrive_core::current_exe().map_err(|e| e.to_string())?;
    if chooser::answer_dialogs(on, &exe)? {
        chooser::restart_portal();
    }
    Ok(())
}

fn service_for(exe: &Path) -> String {
    let exec = exe.to_string_lossy();
    let exec = if exec.contains(' ') {
        format!("\"{exec}\"")
    } else {
        exec.into_owned()
    };
    format!("[D-BUS Service]\nName={FILE_MANAGER}\nExec={exec}\n")
}

fn ours(file: &Path, exe: &Path) -> bool {
    std::fs::symlink_metadata(file).is_ok_and(|meta| meta.is_file())
        && std::fs::read_to_string(file).is_ok_and(|service| service == service_for(exe))
}

fn present(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn room_to_set_aside() -> Result<(), String> {
    let (Some(file), Ok(exe)) = (activation_file(), monodrive_core::current_exe()) else {
        return Ok(());
    };
    if present(&file) && !ours(&file, &exe) && present(&set_aside(&file)) {
        return Err(format!(
            "{} is already set aside. Move it before switching this on.",
            set_aside(&file).display()
        ));
    }
    Ok(())
}

fn set_aside(file: &Path) -> PathBuf {
    file.with_extension("service.before-monodrive")
}

#[expect(
    clippy::disallowed_methods,
    reason = "the activation file Monodrive wrote, never the user's"
)]
fn forget(file: &Path) -> Result<(), String> {
    std::fs::remove_file(file).map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_file_quotes_paths_with_spaces_and_detects_ours() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("my dir/monodrive");
        let file = dir.path().join("org.freedesktop.FileManager1.service");
        let text = service_for(&exe);
        assert!(text.contains(&format!("Exec=\"{}\"\n", exe.display())));
        std::fs::write(&file, &text).unwrap();
        assert!(ours(&file, &exe));
        std::fs::write(&file, "other").unwrap();
        assert!(!ours(&file, &exe));
    }

    #[test]
    fn summaries_reflect_dialogs_and_other_browsers() {
        let s = Status {
            viewer: Viewer::Other("Files".into()),
            blocked: None,
            failed: None,
            dialogs: true,
        };
        assert_eq!(
            s.summary(),
            "Other apps open folders and choose files here instead of Files."
        );
        let s2 = Status {
            viewer: Viewer::Monodrive,
            blocked: None,
            failed: None,
            dialogs: false,
        };
        assert_eq!(s2.summary(), OFFER);
        let s3 = Status {
            viewer: Viewer::Finder,
            blocked: Some(Blocked::DevBuild),
            failed: None,
            dialogs: false,
        };
        assert!(s3.summary().contains("release"));
    }
}
