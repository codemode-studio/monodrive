//! Linux's default file browser is the app `mimeapps.list` names for
//! `inode/directory`: what opens a folder from a browser's downloads, an
//! editor or a terminal's `xdg-open`. Show in Folder in other apps is
//! freedesktop.org's FileManager1 interface on the session bus, which the
//! default browser answers, as it does other apps' Open and Save dialogs
//! (`dialogs`). The app holds the bus names; this decides who should.

pub mod dialogs;

use crate::apps::{self, App};
use std::path::{Path, PathBuf};

pub const FILE_MANAGER: &str = "org.freedesktop.FileManager1";

/// Settings' group for the switch, and what it offers before the status loads.
pub const GROUP: &str = "File Browser";
pub const OFFER: &str = "Folders other apps open, open here.";

/// One of the apps this can be, as installed. Monodrive and Monodrive Blood sit
/// beside each other and share a support folder.
pub struct Browser {
    /// Its desktop entry's ID, as `packaging/linux/install` installs it.
    pub entry: &'static str,
    /// What its desktop entry says it's called, when that tells it from the
    /// other one.
    pub name: Option<&'static str>,
    /// Its windows' app ID.
    pub window_class: &'static str,
    /// Ends the names of the records it keeps in the support folder.
    pub suffix: &'static str,
}

/// Who opens folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Viewer {
    /// Nobody in particular, as Finder is what macOS falls back to.
    Finder,
    Monodrive,
    /// Another app, by name.
    Other(String),
}

/// Why this copy can't open folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// Not built by `scripts/release`.
    DevBuild,
    /// No desktop entry names it, so the desktop can't launch it.
    NoDesktopEntry,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub viewer: Viewer,
    /// Why switching it on would do nothing. Never set while Monodrive has
    /// it: switching off always works.
    pub blocked: Option<Blocked>,
    /// Why switching it just now failed.
    pub failed: Option<String>,
    /// Whether apps' dialogs come here too, or would once it's on.
    pub dialogs: bool,
}

impl Status {
    /// Who opens folders now, or why that can't change, in a sentence.
    pub fn summary(&self) -> String {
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

impl Browser {
    /// Who opens folders now, read each time: another app may have taken it.
    pub fn status(&self) -> Status {
        let viewer = self.viewer();
        // Once it opens folders, whether dialogs come here too; before, whether
        // switching on would bring them.
        let dialogs = match viewer {
            Viewer::Monodrive => dialogs::registered(),
            _ => dialogs::reachable(),
        };
        let blocked = match viewer {
            Viewer::Monodrive => None,
            _ if crate::DEV => Some(Blocked::DevBuild),
            _ => self
                .installed()
                .is_none()
                .then_some(Blocked::NoDesktopEntry),
        };
        Status {
            viewer,
            blocked,
            failed: None,
            dialogs,
        }
    }

    /// Whether folders open in this app.
    pub fn is_default(&self) -> bool {
        self.viewer() == Viewer::Monodrive
    }

    fn viewer(&self) -> Viewer {
        match apps::default_for(&home()) {
            // A dev build shares the release's desktop entry, but the folders it
            // names open in the release.
            Some(app) if self.is_ours(&app) => Viewer::Monodrive,
            Some(app) => Viewer::Other(app.name),
            None => Viewer::Finder,
        }
    }

    /// Its installed desktop entry. AppImage managers such as AppMan,
    /// AppImageLauncher and Gear Lever install it under a renamed ID, keeping
    /// its `StartupWMClass`.
    fn installed(&self) -> Option<App> {
        apps::with_bundle_id(self.entry)
            .or_else(|| crate::appimage().and_then(|_| apps::with_wm_class(self.window_class)))
            .filter(|app| self.name.is_none_or(|name| app.name == name))
    }

    fn is_ours(&self, app: &App) -> bool {
        if crate::DEV {
            return false;
        }
        let Some(id) = app.bundle_id.as_deref() else {
            return false;
        };
        id == self.entry
            || (crate::appimage().is_some()
                && self.installed().and_then(|ours| ours.bundle_id).as_deref() == Some(id))
    }

    /// Makes this app what opens folders, or hands that back to the app that
    /// had it, and says who has it after. `answers` takes the bus names for Show
    /// in Folder and dialogs, or lets them go, and has the bus read its
    /// activation files again. Call it off the UI thread.
    pub fn set(&self, on: bool, answers: impl Fn(bool)) -> Status {
        let now = self.status();
        let failed = match (on, &now.viewer) {
            (true, Viewer::Monodrive) | (false, Viewer::Other(_) | Viewer::Finder) => None,
            (true, _) if now.blocked.is_some() => None,
            (true, _) => self.take(now.dialogs, &answers).err(),
            (false, Viewer::Monodrive) => self.give_back(&answers).err(),
        };
        Status {
            failed,
            ..self.status()
        }
    }

    fn take(&self, dialogs: bool, answers: &impl Fn(bool)) -> Result<(), String> {
        let home = home();
        let before = apps::default_for(&home).filter(|app| !self.is_ours(app));
        if let Some(id) = before.and_then(|app| app.bundle_id)
            && let Some(record) = self.before()
        {
            let _ = std::fs::write(record, id);
        }
        let app = self
            .installed()
            .ok_or("Monodrive's desktop entry isn't installed.")?;
        room_to_set_aside()?;
        apps::make_default(&app.path, &home)?;
        answer_show_in_folder(true)?;
        answers(true);
        if dialogs {
            self.answer_dialogs(true)?;
        }
        Ok(())
    }

    fn give_back(&self, answers: &impl Fn(bool)) -> Result<(), String> {
        let home = home();
        let had = self
            .before()
            .and_then(|record| std::fs::read_to_string(record).ok())
            .and_then(|id| apps::with_bundle_id(id.trim()));
        let others = || {
            let mut apps = apps::can_open(&home).into_iter();
            apps.find(|app| !self.is_ours(app))
        };
        let Some(app) = had.or_else(others) else {
            return Ok(());
        };
        apps::make_default(&app.path, &home)?;
        answer_show_in_folder(false)?;
        answers(false);
        self.answer_dialogs(false)
    }

    /// Where the app that opened folders before this one is written down.
    fn before(&self) -> Option<PathBuf> {
        Some(crate::support_dir()?.join(format!("file-browser-before{}", self.suffix)))
    }

    /// Makes the portal hand apps' dialogs here, or back, and restarts it to
    /// read that.
    fn answer_dialogs(&self, on: bool) -> Result<(), String> {
        let exe = crate::current_exe().map_err(|e| e.to_string())?;
        if dialogs::answer(on, &exe, self.suffix)? {
            dialogs::restart_portal();
        }
        Ok(())
    }

    /// Brings apps' dialogs in line with who opens folders, `default` when this
    /// app does, as it launches: it may have become the default without the
    /// switch, as the only file browser installed, or stopped being it. Asks the
    /// portal, so call it off the UI thread.
    pub fn reconcile(&self, default: bool) {
        if let Ok(exe) = crate::current_exe() {
            dialogs::reconcile(default, &exe, self.suffix);
        }
    }
}

fn home() -> PathBuf {
    crate::expand_home("~")
}

/// The activation file that has the session bus start `exe` for `name`.
fn service(name: &str, exe: &Path, args: &str) -> String {
    let exec = exe.to_string_lossy();
    let exec = if exec.contains(' ') {
        format!("\"{exec}\"")
    } else {
        exec.into_owned()
    };
    format!("[D-BUS Service]\nName={name}\nExec={exec}{args}\n")
}

/// Where the session bus looks first for what starts FileManager1, ahead of
/// the file manager the system installed.
fn activation_file() -> Option<PathBuf> {
    Some(crate::data_home()?.join("dbus-1/services/org.freedesktop.FileManager1.service"))
}

/// Makes Show in Folder start this copy, or hands it back.
fn answer_show_in_folder(on: bool) -> Result<(), String> {
    let file = activation_file().ok_or("HOME isn't set.")?;
    let exe = crate::current_exe().map_err(|e| e.to_string())?;
    if on {
        let service = service(FILE_MANAGER, &exe, "");
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        // One the user had is put aside, to come back when this is off.
        if present(&file) && !ours(&file, &exe) {
            crate::disk::rename_new(&file, &set_aside(&file))
                .map_err(|e| format!("{}: {e}", file.display()))?;
        }
        std::fs::write(&file, service).map_err(|e| format!("{}: {e}", file.display()))?;
    } else if ours(&file, &exe) {
        forget(&file)?;
        let aside = set_aside(&file);
        if present(&aside) {
            crate::disk::rename_new(&aside, &file)
                .map_err(|e| format!("{}: {e}", aside.display()))?;
        }
    }
    Ok(())
}

/// Whether the activation file at `file` is the one Monodrive wrote: a file
/// of its own, never a link.
fn ours(file: &Path, exe: &Path) -> bool {
    std::fs::symlink_metadata(file).is_ok_and(|meta| meta.is_file())
        && std::fs::read_to_string(file)
            .is_ok_and(|service| service == self::service(FILE_MANAGER, exe, ""))
}

/// Whether anything is at `path`, a link that leads nowhere included.
fn present(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Refuses to set aside another activation file while one already waits
/// there, which would be lost.
fn room_to_set_aside() -> Result<(), String> {
    let (Some(file), Ok(exe)) = (activation_file(), crate::current_exe()) else {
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

/// Where an activation file Monodrive replaced waits.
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
