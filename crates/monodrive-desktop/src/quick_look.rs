//! Quick Look through AppKit's shared `QLPreviewPanel` on macOS, using the
//! same Objective-C responder chain controller as GPUI. Linux has no such panel.

use serde::Deserialize;
use std::path::PathBuf;

#[cfg(target_os = "macos")]
mod macos;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Item {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) path: PathBuf,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) folder: bool,
}

#[derive(Deserialize)]
pub(crate) enum Task {
    Show {
        #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
        items: Vec<Item>,
        #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
        index: usize,
    },
    Update {
        #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
        items: Vec<Item>,
        #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
        index: usize,
    },
    Close,
}

pub(crate) fn run(task: Task) {
    #[cfg(target_os = "macos")]
    match task {
        Task::Show { items, index } => macos::show(items, index, true),
        Task::Update { items, index } => macos::show(items, index, false),
        Task::Close => macos::close(),
    }
    #[cfg(not(target_os = "macos"))]
    match task {
        Task::Show { items: _, index: _ } | Task::Update { items: _, index: _ } | Task::Close => {}
    }
}
