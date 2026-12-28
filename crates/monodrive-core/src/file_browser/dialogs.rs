//! Whether other apps' Open and Save dialogs come here. xdg-desktop-portal hands
//! each to the FileChooser backend `portals.conf` names.
//!
//! The portal reads `portals.conf` and the backends' `.portal` files only
//! when it starts, so switching restarts it. Before 1.20.1 it reads backends
//! from `/usr` alone, as Ubuntu 24.04's does, so the .deb and .rpm install
//! Monodrive's there, and a copy installed from the tarball answers dialogs
//! only where the portal also reads the user's own folder.

use super::forget;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The bus name the portal reaches the backend by, which Monodrive's
/// `.portal` file gives.
pub const NAME: &str = "org.freedesktop.impl.portal.desktop.monodrive";
/// How `portals.conf` names this backend: its `.portal` file's name.
const BACKEND: &str = "monodrive";
const INTERFACE: &str = "org.freedesktop.impl.portal.FileChooser";

/// Brings the portal's dialogs in line with who opens folders, as Monodrive
/// launches: the first time it finds itself the default file browser it
/// takes them, as the switch would; while its entry stays in `portals.conf`
/// it keeps the files that entry names; and once another app opens folders it
/// gives them back. What the user changes in `portals.conf` after that is
/// theirs. The portal reads it all when it next starts.
pub(super) fn reconcile(default: bool, exe: &Path, suffix: &str) {
    let done = match (default, Record::read(suffix)) {
        (true, None) if reachable() => answer(true, exe, suffix).map(drop),
        (true, Some(record)) if record.names_monodrive() => install_backend(exe),
        (false, Some(record)) if record.names_monodrive() => answer(false, exe, suffix).map(drop),
        _ => Ok(()),
    };
    if let Err(why) = done {
        eprintln!("monodrive: couldn't hand apps' dialogs over: {why}");
    }
}

/// Whether apps' dialogs come to Monodrive: its entry leads the FileChooser
/// line of the `portals.conf` the portal reads.
pub(super) fn registered() -> bool {
    config_files()
        .into_iter()
        .find_map(|file| std::fs::read_to_string(file).ok())
        .is_some_and(|conf| leads(&conf))
}

/// Which `portals.conf` Monodrive put its entry in, and, when it made that
/// file, what it held besides the entry, so it can go once it's back to
/// that. Kept in the support folder from the first time Monodrive takes the
/// dialogs; that it's there says it has.
struct Record {
    file: Option<PathBuf>,
    made_as: Option<String>,
}

impl Record {
    fn path(suffix: &str) -> Option<PathBuf> {
        Some(crate::support_dir()?.join(format!("file-chooser{suffix}")))
    }

    fn read(suffix: &str) -> Option<Self> {
        let text = std::fs::read_to_string(Self::path(suffix)?).ok()?;
        let (head, made_as) = match text.split_once('\n') {
            Some((head, rest)) => (head, Some(rest.to_owned())),
            None => (text.as_str(), None),
        };
        let file = match head.split_once(' ') {
            Some(("edited", path)) => Some(PathBuf::from(path)),
            Some(("made", path)) => Some(PathBuf::from(path)),
            _ => None,
        };
        let made_as = made_as.filter(|_| head.starts_with("made "));
        Some(Self { file, made_as })
    }

    fn write(&self, suffix: &str) -> Result<(), String> {
        let Some(path) = Self::path(suffix) else {
            return Ok(());
        };
        let text = match (&self.file, &self.made_as) {
            (Some(file), Some(made_as)) => format!("made {}\n{made_as}", file.display()),
            (Some(file), None) => format!("edited {}", file.display()),
            (None, _) => String::new(),
        };
        write(&path, &text)
    }

    fn names_monodrive(&self) -> bool {
        self.file
            .as_ref()
            .and_then(|file| std::fs::read_to_string(file).ok())
            .is_some_and(|conf| leads(&conf))
    }
}

/// Puts Monodrive's backend where the portal finds it, unless a package
/// already did for every user, whose copies outlast none of them.
fn install_backend(exe: &Path) -> Result<(), String> {
    if installed_for_everyone() {
        return Ok(());
    }
    for (file, text) in backend_files(exe)? {
        write(&file, &text)?;
    }
    Ok(())
}

fn backend_files(exe: &Path) -> Result<[(PathBuf, String); 2], String> {
    let data = crate::data_home().ok_or("HOME isn't set.")?;
    Ok([
        (
            data.join(format!("xdg-desktop-portal/portals/{BACKEND}.portal")),
            format!("[portal]\nDBusName={NAME}\nInterfaces={INTERFACE};\n"),
        ),
        (
            data.join(format!("dbus-1/services/{NAME}.service")),
            service_for(exe),
        ),
    ])
}

/// Makes the portal hand apps' dialogs to Monodrive, or hands them back.
/// Says whether `portals.conf` changed, which takes the portal restarting.
pub(super) fn answer(on: bool, exe: &Path, suffix: &str) -> Result<bool, String> {
    if on {
        install_backend(exe)?;
        let (file, made_as) = match config_files().into_iter().find(|file| file.exists()) {
            Some(file) => (file, None),
            None => {
                // Before 1.21.1 the portal reads the first `portals.conf` it
                // finds and nothing after it, so one of the user's own starts
                // as the one it read until now.
                let dir = config_dir().ok_or("HOME isn't set.")?;
                let (name, text) = match portal_version().is_some_and(|v| v >= (1, 21, 1)) {
                    true => None,
                    false => system_config(),
                }
                .unwrap_or_else(|| ("portals.conf".into(), EMPTY.into()));
                (dir.join(name), Some(text))
            }
        };
        let before = match &made_as {
            Some(text) => text.clone(),
            None => {
                std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?
            }
        };
        let after = with_chooser(&before, true);
        let changed = after != before || made_as.is_some();
        if changed {
            write_through(&file, &after)?;
        }
        let record = Record {
            file: Some(file),
            made_as,
        };
        record.write(suffix)?;
        return Ok(changed);
    }
    let record = Record::read(suffix);
    let files = match record.as_ref().and_then(|record| record.file.clone()) {
        Some(file) => vec![file],
        None => config_files(),
    };
    let mut changed = false;
    for file in files {
        let Ok(before) = std::fs::read_to_string(&file) else {
            continue;
        };
        let after = with_chooser(&before, false);
        if after == before {
            continue;
        }
        changed = true;
        let made_as = record.as_ref().and_then(|record| record.made_as.as_deref());
        let made_here = std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file());
        if made_as == Some(after.as_str()) && made_here {
            forget(&file)?;
        } else {
            write_through(&file, &after)?;
        }
    }
    if record.is_some() {
        Record {
            file: None,
            made_as: None,
        }
        .write(suffix)?;
    }
    for (file, text) in backend_files(exe)? {
        if std::fs::read_to_string(&file).is_ok_and(|now| now == text) {
            forget(&file)?;
        }
    }
    Ok(changed)
}

/// The `portals.conf` the portal reads when the user has none: the first,
/// in its order, of the system's, by name and what it says.
fn system_config() -> Option<(String, String)> {
    let config_dirs = std::env::var("XDG_CONFIG_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/etc/xdg".into());
    let dirs = config_dirs
        .split(':')
        .map(PathBuf::from)
        .chain([PathBuf::from("/etc")])
        .chain(crate::data_home())
        .chain(system_data_dirs())
        .map(|dir| dir.join("xdg-desktop-portal"));
    for dir in dirs {
        for name in config_names() {
            if let Ok(text) = std::fs::read_to_string(dir.join(&name)) {
                return Some((name, text));
            }
        }
    }
    None
}

/// Whether the portal can hand apps' dialogs to Monodrive: a package put its
/// backend where every portal looks, or the portal also looks in the user's
/// own folder, as it has since 1.20.1. Runs the portal to ask its version,
/// once: call it off the UI thread.
pub(super) fn reachable() -> bool {
    installed_for_everyone() || portal_version().is_some_and(|version| version >= (1, 20, 1))
}

fn system_data_dirs() -> Vec<PathBuf> {
    let dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.split(':').map(PathBuf::from).collect()
}

/// Whether a package installed Monodrive's backend for every user.
fn installed_for_everyone() -> bool {
    system_data_dirs().iter().any(|dir| {
        dir.join(format!("xdg-desktop-portal/portals/{BACKEND}.portal"))
            .exists()
    })
}

/// The installed portal's version, from the binary its activation file
/// starts, asked once.
fn portal_version() -> Option<(u32, u32, u32)> {
    static VERSION: OnceLock<Option<(u32, u32, u32)>> = OnceLock::new();
    *VERSION.get_or_init(ask_portal_version)
}

fn ask_portal_version() -> Option<(u32, u32, u32)> {
    let exe = system_data_dirs().iter().find_map(|dir| {
        let service = dir.join("dbus-1/services/org.freedesktop.portal.Desktop.service");
        let text = std::fs::read_to_string(service).ok()?;
        let exec = text.lines().find_map(|line| line.strip_prefix("Exec="))?;
        Some(exec.split_whitespace().next()?.to_owned())
    })?;
    let out = std::process::Command::new(exe)
        .arg("--version")
        .output()
        .ok()?;
    version_in(&String::from_utf8_lossy(&out.stdout))
}

/// `1.20.3` in `xdg-desktop-portal 1.20.3`.
fn version_in(said: &str) -> Option<(u32, u32, u32)> {
    let mut parts = said.split_whitespace().last()?.split('.');
    let mut next = || parts.next()?.parse().ok();
    Some((next()?, next()?, next().unwrap_or(0)))
}

/// Starts the portal again, so it reads `portals.conf` and the backends.
/// Dialogs and screen shares open at the time end.
pub(super) fn restart_portal() {
    let _ = std::process::Command::new("systemctl")
        .args(["--user", "try-restart", "xdg-desktop-portal.service"])
        .status();
}

/// The activation file that starts Monodrive for a dialog.
fn service_for(exe: &Path) -> String {
    super::service(NAME, exe, " --file-chooser")
}

fn config_dir() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    Some(config.join("xdg-desktop-portal"))
}

/// The user's `portals.conf` files in the order the portal reads them. The
/// first that exists is the one it uses.
fn config_files() -> Vec<PathBuf> {
    let Some(dir) = config_dir() else {
        return Vec::new();
    };
    config_names()
        .into_iter()
        .map(|name| dir.join(name))
        .collect()
}

/// What `portals.conf` goes by in a folder, in the order the portal looks:
/// one per desktop the session names, then the one for every desktop.
fn config_names() -> Vec<String> {
    let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    desktops
        .split(':')
        .filter(|desktop| !desktop.is_empty())
        .map(|desktop| format!("{}-portals.conf", desktop.to_lowercase()))
        .chain(["portals.conf".to_owned()])
        .collect()
}

/// Writes `text` to the `portals.conf` at `file`, or where it leads when
/// it's a link, as into a dotfiles checkout.
fn write_through(file: &Path, text: &str) -> Result<(), String> {
    let file = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    write(&file, text)
}

/// Whether Monodrive leads the FileChooser backends in `conf`.
fn leads(conf: &str) -> bool {
    let line = conf.lines().find_map(|line| {
        let (name, value) = line.trim().split_once('=')?;
        (name.trim() == INTERFACE).then_some(value)
    });
    line.and_then(|value| value.split(';').map(str::trim).find(|b| !b.is_empty())) == Some(BACKEND)
}

const EMPTY: &str = "[preferred]\n";

/// `conf` with Monodrive first among its FileChooser backends, or with it
/// gone from them, and the rest as it was.
fn with_chooser(conf: &str, on: bool) -> String {
    let key = INTERFACE;
    let mut lines: Vec<String> = conf.lines().map(str::to_owned).collect();
    let mut group = None;
    let mut found = None;
    let mut in_preferred = false;
    for (ix, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_preferred = trimmed == "[preferred]";
            if in_preferred {
                group = Some(ix);
            }
        } else if in_preferred
            && let Some((name, value)) = trimmed.split_once('=')
            && name.trim() == key
        {
            found = Some((ix, value.trim().to_owned()));
        }
    }
    match (found, on) {
        (Some((_, value)), false) if !value.split(';').any(|b| b.trim() == BACKEND) => {
            return conf.to_owned();
        }
        (Some(_), true) if leads(conf) => return conf.to_owned(),
        (Some((ix, value)), _) => {
            let mut backends: Vec<&str> = value
                .split(';')
                .map(str::trim)
                .filter(|backend| !backend.is_empty() && *backend != BACKEND)
                .collect();
            if on {
                backends.insert(0, BACKEND);
            }
            if backends.is_empty() {
                lines.remove(ix);
            } else {
                lines[ix] = format!("{key}={}", backends.join(";"));
            }
        }
        (None, true) => {
            let line = format!("{key}={BACKEND}");
            match group {
                Some(ix) => lines.insert(ix + 1, line),
                None => {
                    lines.push("[preferred]".into());
                    lines.push(line);
                }
            }
        }
        (None, false) => return conf.to_owned(),
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn write(file: &Path, text: &str) -> Result<(), String> {
    if std::fs::read_to_string(file).is_ok_and(|now| now == text) {
        return Ok(());
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    crate::disk::replace_file(file, text.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = INTERFACE;

    #[test]
    fn monodrive_goes_first_and_leaves_the_rest_as_they_were() {
        let conf = format!("[preferred]\n{KEY}=folio;gtk\ndefault=hyprland;gtk\n");
        let on = with_chooser(&conf, true);
        assert_eq!(
            on,
            format!("[preferred]\n{KEY}=monodrive;folio;gtk\ndefault=hyprland;gtk\n")
        );
        assert_eq!(with_chooser(&on, true), on);
        assert_eq!(with_chooser(&on, false), conf);
    }

    #[test]
    fn a_line_monodrive_added_goes_with_it() {
        let conf = "[preferred]\ndefault=gtk\n";
        let on = with_chooser(conf, true);
        assert_eq!(on, format!("[preferred]\n{KEY}=monodrive\ndefault=gtk\n"));
        assert_eq!(with_chooser(&on, false), conf);
        assert_eq!(
            with_chooser("", true),
            format!("[preferred]\n{KEY}=monodrive\n")
        );
        assert_eq!(with_chooser(&with_chooser("", true), false), EMPTY);
    }

    #[test]
    fn only_the_preferred_group_counts() {
        let conf = format!("[other]\n{KEY}=gtk\n");
        assert_eq!(
            with_chooser(&conf, true),
            format!("[other]\n{KEY}=gtk\n[preferred]\n{KEY}=monodrive\n")
        );
    }

    #[test]
    fn versions_read_as_the_portal_says_them() {
        assert_eq!(version_in("xdg-desktop-portal 1.18.4\n"), Some((1, 18, 4)));
        assert!(version_in("xdg-desktop-portal 1.20.1").unwrap() >= (1, 20, 1));
        assert!(version_in("xdg-desktop-portal 1.20.0").unwrap() < (1, 20, 1));
        assert_eq!(version_in("xdg-desktop-portal 1.21"), Some((1, 21, 0)));
        assert_eq!(version_in(""), None);
    }

    #[test]
    fn handing_dialogs_back_leaves_a_line_without_monodrive_as_it_was() {
        let conf = format!("[preferred]\n{KEY} = gtk;\r\n");
        assert_eq!(with_chooser(&conf, false), conf);
        let first = format!("[preferred]\n{KEY}=monodrive;gtk;\n");
        assert_eq!(with_chooser(&first, true), first);
        assert!(leads(&first));
        assert!(!leads(&format!("[preferred]\n{KEY}=gtk;monodrive\n")));
    }
}
