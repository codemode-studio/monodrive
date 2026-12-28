//! Small OS-boundary asks for Blood's rules on being Linux's file browser and
//! file dialogs. No parsing, choosing or wording lives here.

use super::{Answer, json};
#[cfg(target_os = "linux")]
use crate::{chooser, platform};
use monodrive_core::disk;
use serde::{Deserialize, Serialize};
use std::{
    io,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Deserialize)]
pub(super) enum RunHow {
    Read,
    /// Waits for it to end, without its output.
    Quiet,
    Detached,
}

#[derive(Deserialize)]
pub(super) enum Ask {
    /// Values of environment variables, in the same order.
    Env { keys: Vec<String> },
    /// Walks each root directory for files whose extension is in `exts` (or all
    /// files when `exts` is empty), up to `max_depth` nested directories,
    /// skipping directories whose file name is in `skip_dirs`.
    WalkFiles {
        roots: Vec<PathBuf>,
        #[serde(default)]
        exts: Vec<String>,
        max_depth: Option<u8>,
        #[serde(default)]
        skip_dirs: Vec<String>,
        #[serde(default)]
        follow_dir_links: bool,
    },
    /// `stat` metadata (following links) for each path, or its OS error.
    Stat { paths: Vec<PathBuf> },
    /// `lstat` metadata (not following links) for each path, or its OS error.
    Lstat { paths: Vec<PathBuf> },
    /// `std::path::absolute` for each path, or its OS error.
    Absolute { paths: Vec<PathBuf> },
    /// Runs `program` with `args`.
    Run {
        program: String,
        args: Vec<String>,
        cwd: Option<PathBuf>,
        how: RunHow,
    },
    /// System temp directory (`std::env::temp_dir`).
    TempDir,
    /// Whether `path` is writable by the current process (`access(W_OK)`).
    Writable { path: PathBuf },
    /// Removes a Monodrive-managed temp/work directory if it exists.
    ClearDir { path: PathBuf },
    /// Raw `std::env::current_exe()`.
    RawCurrentExe,
    /// Atomically replaces `path` with `text`, creating parent directories.
    ReplaceFile { path: PathBuf, text: String },
    /// Removes a Monodrive-managed config/service/record file.
    RemoveFile { path: PathBuf },
    /// Renames `from` to `to` without replacing.
    RenameNew { from: PathBuf, to: PathBuf },
    /// Claims or releases `org.freedesktop.FileManager1` and the portal bus name.
    DbusSyncFileBrowser { on: bool },
    /// Delivers Blood's answer to a pending D-Bus FileChooser portal request.
    PortalReply {
        id: u64,
        code: u32,
        uris: Vec<String>,
        choices: Vec<(String, String)>,
        current_filter: Option<PortalFilterWire>,
    },
}

#[derive(Deserialize)]
pub(super) struct PortalFilterWire {
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    name: String,
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    rules: Vec<(u32, String)>,
}

#[derive(Serialize)]
struct FileMeta {
    dev: u64,
    ino: u64,
    uid: u32,
    mode: u32,
    is_dir: bool,
    is_file: bool,
    is_symlink: bool,
    size: u64,
    mtime: i64,
}

impl From<std::fs::Metadata> for FileMeta {
    fn from(meta: std::fs::Metadata) -> Self {
        let kind = meta.file_type();
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            uid: meta.uid(),
            mode: meta.mode(),
            is_dir: kind.is_dir(),
            is_file: kind.is_file(),
            is_symlink: kind.is_symlink(),
            size: meta.len(),
            mtime: meta.mtime(),
        }
    }
}

#[derive(Serialize)]
struct RunOut {
    ok: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
    not_found: bool,
    error: Option<String>,
}

fn walk_one(
    root: &Path,
    exts: &[String],
    max_depth: Option<u8>,
    skip_dirs: &[String],
    follow_dir_links: bool,
) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![(root.to_path_buf(), 0u8)];
    while let Some((folder, depth)) = folders.pop() {
        let Ok(items) = std::fs::read_dir(&folder) else {
            continue;
        };
        for item in items.filter_map(Result::ok) {
            let path = item.path();
            let is_dir = item.file_type().is_ok_and(|kind| {
                kind.is_dir() || (follow_dir_links && kind.is_symlink() && path.is_dir())
            });
            if is_dir {
                let under_limit = max_depth.is_none_or(|limit| depth < limit);
                let skipped = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| skip_dirs.iter().any(|s| s == name));
                if under_limit && !skipped {
                    folders.push((path, depth + 1));
                }
                continue;
            }
            if !exts.is_empty() {
                let matches = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| exts.iter().any(|wanted| wanted == ext));
                if !matches {
                    continue;
                }
            }
            found.push(path.to_string_lossy().into_owned());
        }
    }
    found
}

fn run_command(program: &str, args: &[String], cwd: Option<&Path>, how: RunHow) -> RunOut {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    if !matches!(how, RunHow::Read) {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
    }
    if matches!(how, RunHow::Detached) {
        return match cmd.spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                RunOut {
                    ok: true,
                    code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                    not_found: false,
                    error: None,
                }
            }
            Err(e) => RunOut {
                ok: false,
                code: None,
                stdout: String::new(),
                stderr: String::new(),
                not_found: e.kind() == io::ErrorKind::NotFound,
                error: Some(e.to_string()),
            },
        };
    }
    match cmd.output() {
        Ok(out) => RunOut {
            ok: out.status.success(),
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            not_found: false,
            error: None,
        },
        Err(e) => RunOut {
            ok: false,
            code: None,
            stdout: String::new(),
            stderr: String::new(),
            not_found: e.kind() == io::ErrorKind::NotFound,
            error: Some(e.to_string()),
        },
    }
}

impl Ask {
    pub(super) fn answer(self) -> Answer {
        match self {
            Self::Env { keys } => json(
                &keys
                    .iter()
                    .map(|k| std::env::var(k).ok())
                    .collect::<Vec<_>>(),
            ),
            Self::WalkFiles {
                roots,
                exts,
                max_depth,
                skip_dirs,
                follow_dir_links,
            } => json(
                &roots
                    .iter()
                    .map(|root| walk_one(root, &exts, max_depth, &skip_dirs, follow_dir_links))
                    .collect::<Vec<_>>(),
            ),
            Self::Stat { paths } => json(
                &paths
                    .iter()
                    .map(|p| {
                        std::fs::metadata(p)
                            .map(FileMeta::from)
                            .map_err(|e| e.to_string())
                    })
                    .collect::<Vec<_>>(),
            ),
            Self::Lstat { paths } => json(
                &paths
                    .iter()
                    .map(|p| {
                        std::fs::symlink_metadata(p)
                            .map(FileMeta::from)
                            .map_err(|e| e.to_string())
                    })
                    .collect::<Vec<_>>(),
            ),
            Self::Absolute { paths } => json(
                &paths
                    .iter()
                    .map(|p| {
                        if p.as_os_str().is_empty() {
                            Err("path is empty".into())
                        } else {
                            std::path::absolute(p)
                                .map(|a| a.to_string_lossy().into_owned())
                                .map_err(|e| format!("{}: {e}", p.display()))
                        }
                    })
                    .collect::<Vec<_>>(),
            ),
            Self::Run {
                program,
                args,
                cwd,
                how,
            } => json(&run_command(&program, &args, cwd.as_deref(), how)),
            Self::TempDir => json(&std::env::temp_dir().to_string_lossy().into_owned()),
            Self::Writable { path } => json(&disk::writable(&path)),
            Self::ClearDir { path } => {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "Only the updater's own downloads come here, never the user's files."
                )]
                let res = std::fs::remove_dir_all(&path);
                match res {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => {
                        Err(format!("{}: {e}", path.display()))
                    }
                    _ => json(&()),
                }
            }
            Self::RawCurrentExe => json(
                &std::env::current_exe()
                    .map(|p| p.to_string_lossy().into_owned())
                    .map_err(|e| e.to_string()),
            ),
            Self::ReplaceFile { path, text } => {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                disk::replace_file(&path, text.as_bytes())
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                json(&())
            }
            Self::RemoveFile { path } => {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "a config, activation, record or staged file Monodrive manages, never the user's"
                )]
                std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                json(&())
            }
            Self::RenameNew { from, to } => {
                disk::rename_new(&from, &to).map_err(|e| format!("{}: {e}", from.display()))?;
                json(&())
            }
            Self::DbusSyncFileBrowser { on } => {
                #[cfg(target_os = "linux")]
                platform::sync_file_browser_bus(on);
                #[cfg(not(target_os = "linux"))]
                let _ = on;
                json(&())
            }
            Self::PortalReply {
                id,
                code,
                uris,
                choices,
                current_filter,
            } => {
                #[cfg(target_os = "linux")]
                chooser::reply(
                    id,
                    code,
                    uris,
                    choices,
                    current_filter.map(|f| chooser::RawFilter {
                        name: f.name,
                        rules: f.rules,
                    }),
                );
                #[cfg(not(target_os = "linux"))]
                let _ = (id, code, uris, choices, current_filter);
                json(&())
            }
        }
    }
}
