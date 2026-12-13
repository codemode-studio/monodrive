//! Updates on Windows: the release's program, checked against the checksum
//! published beside it and against the version it reports, then put where
//! the running program is. Windows won't replace a running program, but it
//! renames one: the old one steps aside and goes at the next update. A
//! release opened from anywhere else installs itself for the user first.

use super::{CURL, Release, clear, download, run};
use semver::Version;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The release's program, as `scripts/release-windows` names it.
pub(super) fn asset(version: &Version) -> String {
    format!("Monodrive-{version}-windows-{}.exe", std::env::consts::ARCH)
}

/// Where a release lives for this user, as apps installed per user do.
fn home() -> Option<PathBuf> {
    let programs = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Programs");
    Some(programs.join("Monodrive").join("monodrive.exe"))
}

/// A release opened from anywhere but its home, such as Downloads, installs
/// itself: it copies itself home unless a copy as new is there, and adds a
/// Start menu shortcut. The program at home, for the caller to open instead.
pub fn install_self() -> Option<PathBuf> {
    if crate::DEV {
        return None;
    }
    let here = std::env::current_exe().ok()?;
    let home = home()?;
    let canonical = |path: &Path| std::fs::canonicalize(path).ok();
    if canonical(&here).is_some_and(|here| Some(here) == canonical(&home)) {
        return None;
    }
    let ours = Version::parse(crate::VERSION).ok()?;
    if reported(&home).is_none_or(|theirs| theirs < ours) {
        std::fs::create_dir_all(home.parent()?).ok()?;
        put(&here, &home, &ours).ok()?;
        // The download's mark of the web came along with the copy; without
        // it, SmartScreen doesn't ask again each time the shortcut opens it.
        let mut mark = home.clone().into_os_string();
        mark.push(":Zone.Identifier");
        forget(Path::new(&mark));
    }
    let shortcut = format!(
        "$s = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) '{}.lnk')); $s.TargetPath = '{}'; $s.WorkingDirectory = $env:USERPROFILE; $s.Save()",
        crate::APP_NAME,
        home.display().to_string().replace('\'', "''"),
    );
    run(Command::new("powershell.exe").args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &shortcut,
    ]))
    .ok()?;
    Some(home)
}

/// The version the program at `exe` reports. `--version` opens no window, so
/// it doesn't start the index.
fn reported(exe: &Path) -> Option<Version> {
    let said = run(Command::new(exe).arg("--version")).ok()?;
    let said = String::from_utf8_lossy(&said);
    Version::parse(said.trim().strip_prefix("Monodrive ")?).ok()
}

/// The program this process runs from, if it's a release that can update
/// itself: a dev build isn't, and neither is one in a folder it can't write.
pub fn installed_app() -> Option<PathBuf> {
    if crate::DEV {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    writable(exe.parent()?).then_some(exe)
}

fn writable(folder: &Path) -> bool {
    let probe = folder.join(format!(".monodrive-probe-{}", std::process::id()));
    let made = std::fs::File::create_new(&probe).is_ok();
    if made {
        forget(&probe);
    }
    made
}

/// What a restart after an update runs: the new program, at the installed
/// path.
pub fn restart_into(app: &Path) -> Option<PathBuf> {
    Some(app.to_path_buf())
}

/// Downloads `release` and puts its program at `app`, which takes effect on
/// the next launch. Nothing changes unless every check passes. `progress`
/// hears how much of the download has arrived, from 0 to 1. Blocks on the
/// network and the disk, so call it off the UI thread.
pub fn install(release: &Release, app: &Path, progress: impl FnMut(f32)) -> Result<(), String> {
    let work = crate::support_dir()
        .ok_or("LOCALAPPDATA isn't set.")?
        .join("Updates");
    clear(&work)?;
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = replace(release, &work, app, progress);
    result.and(clear(&work))
}

fn replace(
    release: &Release,
    work: &Path,
    app: &Path,
    progress: impl FnMut(f32),
) -> Result<(), String> {
    let program = work.join("monodrive.exe");
    download(release, &program, progress)?;
    let published = run(Command::new(CURL)
        .args(["--fail", "--silent", "--show-error", "--location"])
        .args(["--proto", "=https", "--max-time", "30"])
        .arg(format!("{}.sha256", release.download)))?;
    let published = String::from_utf8_lossy(&published);
    let expected = published
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if expected.is_empty() || expected != sha256(&program)? {
        return Err("The download doesn't match its published checksum.".into());
    }
    if reported(&program).as_ref() != Some(&release.version) {
        return Err(format!(
            "The download doesn't report version {}.",
            release.version
        ));
    }
    put(&program, app, &release.version)
}

/// Puts `program`, at `version`, at `app`, whether or not one is there.
fn put(program: &Path, app: &Path, version: &Version) -> Result<(), String> {
    // Beside the program, so neither rename crosses volumes.
    let staged = app.with_file_name(format!(".monodrive-{version}.exe"));
    let old = app.with_file_name(".monodrive-old.exe");
    std::fs::copy(program, &staged).map_err(|e| format!("{}: {e}", staged.display()))?;
    forget(&old);
    if app.exists() {
        std::fs::rename(app, &old).map_err(|e| {
            forget(&staged);
            format!("{}: {e}", app.display())
        })?;
    }
    std::fs::rename(&staged, app).map_err(|e| {
        let _ = std::fs::rename(&old, app);
        forget(&staged);
        format!("{}: {e}", app.display())
    })
}

/// The SHA-256 of `file` in lowercase hex, from Windows' own certutil.
fn sha256(file: &Path) -> Result<String, String> {
    let said = run(Command::new("certutil.exe")
        .arg("-hashfile")
        .arg(file)
        .arg("SHA256"))?;
    String::from_utf8_lossy(&said)
        .lines()
        .map(|line| line.replace(' ', "").to_ascii_lowercase())
        .find(|line| line.len() == 64 && line.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| "certutil printed no checksum.".into())
}

#[expect(
    clippy::disallowed_methods,
    reason = "the updater's own staged and replaced copies, never the user's files"
)]
fn forget(path: &Path) {
    let _ = std::fs::remove_file(path);
}
