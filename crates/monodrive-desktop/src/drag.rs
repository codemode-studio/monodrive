//! Drags of files as the platform's window code reports them: the window's own
//! once it has begun, and other apps' over it.

use crate::service::{Event, Sender};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

#[derive(Serialize)]
pub(crate) struct Dragged {
    host: u64,
    kind: Step,
    x: f32,
    y: f32,
    mods: u32,
    paths: Vec<PathBuf>,
    /// All of them are folders, as pinning asks.
    folders: bool,
}

#[derive(Serialize)]
enum Step {
    Enter,
    Move,
    Leave,
    Drop,
}

/// Where the window code's calls go while the desktop runs.
static LISTENER: Mutex<Option<Sender>> = Mutex::new(None);

pub(crate) fn listen(sender: Option<Sender>) {
    *LISTENER.lock().unwrap_or_else(PoisonError::into_inner) = sender;
}

/// The local files a uri-list names; one that names anything else is left out.
fn files(uris: &[u8]) -> Vec<PathBuf> {
    String::from_utf8_lossy(uris)
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| url::Url::parse(line.trim()).ok()?.to_file_path().ok())
        .filter(|path| path.to_str().is_some())
        .collect()
}

/// # Safety
/// `uris` points at `len` readable bytes, or `len` is zero.
#[unsafe(no_mangle)]
unsafe extern "C" fn monodrive_drag_event(
    host: u64,
    kind: u32,
    x: f32,
    y: f32,
    mods: u32,
    uris: *const u8,
    len: usize,
) {
    let kind = match kind {
        0 => Step::Enter,
        1 => Step::Move,
        2 => Step::Leave,
        _ => Step::Drop,
    };
    let paths = if uris.is_null() || len == 0 {
        Vec::new()
    } else {
        files(unsafe { std::slice::from_raw_parts(uris, len) })
    };
    if matches!(kind, Step::Enter) && paths.is_empty() {
        return;
    }
    let folders = !paths.is_empty() && paths.iter().all(|path| path.is_dir());
    let listener = LISTENER.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(sender) = listener.as_ref() {
        sender.post(
            0,
            Event::Drag {
                drag: Dragged {
                    host,
                    kind,
                    x,
                    y,
                    mods,
                    paths,
                    folders,
                },
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uri_list_gives_its_local_files_and_nothing_else() {
        let list = b"#copied\r\nfile:///a/My%20Notes.md\r\nfile://localhost/b\r\nhttps://example.com/c\r\n\r\n";
        assert_eq!(
            files(list),
            [PathBuf::from("/a/My Notes.md"), PathBuf::from("/b")]
        );
        assert!(files(b"file:///a/%FF.txt").is_empty());
    }
}
