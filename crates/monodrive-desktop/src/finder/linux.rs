use crate::platform;
use monodrive_core::file_browser::{Browser, Status};
pub(crate) use monodrive_core::file_browser::{GROUP, OFFER};

const BLOOD: Browser = Browser {
    entry: "monodrive-blood.desktop",
    name: Some("Monodrive Blood"),
    window_class: if monodrive_core::DEV {
        "monodrive-dev"
    } else {
        "monodrive"
    },
    suffix: "-blood",
};

pub(crate) fn status() -> Status {
    BLOOD.status()
}

pub(crate) fn set(on: bool) -> Status {
    BLOOD.set(on, platform::sync_file_browser_bus)
}

/// Answers other apps from now on if folders open here, and brings their
/// dialogs in line with that.
pub(crate) fn launched() {
    let default = BLOOD.is_default();
    if default {
        platform::sync_file_browser_bus(true);
    }
    BLOOD.reconcile(default);
}
