//! Taps on the trackpad, and Finder's and AirDrop's sounds on macOS.
//! Linux has neither, so feedback is absent there.

use serde::Deserialize;

#[cfg(target_os = "macos")]
mod macos;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(crate) enum Haptic {
    /// Something happened: a drop landed.
    Generic,
    /// Something snapped into place: an insertion line found a new slot.
    Alignment,
    /// Something went a step deeper or changed kind: a folder opened under a
    /// drag, or Option turned a move into a copy.
    LevelChange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(crate) enum Sound {
    MoveToTrash,
    EmptyTrash,
    /// A device offers this Mac something, as AirDrop chimes.
    Invite,
}

#[derive(Deserialize)]
pub(crate) enum Task {
    Haptic {
        #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
        kind: Haptic,
    },
    Sound {
        #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
        kind: Sound,
    },
}

pub(crate) fn run(task: Task) {
    #[cfg(target_os = "macos")]
    match task {
        Task::Haptic { kind } => macos::haptic(kind),
        Task::Sound { kind } => macos::sound(kind),
    }
    #[cfg(not(target_os = "macos"))]
    match task {
        Task::Haptic { kind: _ } | Task::Sound { kind: _ } => {}
    }
}
