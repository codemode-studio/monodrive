//! Standing in for the system's file manager. On macOS: other apps' Show in
//! Finder (`NSFileViewer` + login-item guard) and Open in Monodrive in Finder's
//! context menu (`docs/finder.md`). On Linux: being the default file browser,
//! which `monodrive_core::file_browser` decides.

#[cfg_attr(target_os = "macos", path = "finder/macos.rs")]
#[cfg_attr(target_os = "linux", path = "finder/linux.rs")]
mod platform;

#[cfg(target_os = "linux")]
pub(crate) use monodrive_core::file_browser::{Status, Viewer};
#[cfg(target_os = "linux")]
pub(crate) use platform::launched;
pub(crate) use platform::{GROUP, OFFER, set, status};

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub(crate) const AVAILABLE: bool = cfg!(any(target_os = "macos", target_os = "linux"));

#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Viewer {
    Finder,
    Monodrive,
    Other(String),
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Blocked {
    DevBuild,
    OutsideApplications,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Status {
    pub(crate) viewer: Viewer,
    pub(crate) blocked: Option<Blocked>,
    pub(crate) failed: Option<String>,
}

#[derive(Deserialize)]
pub(crate) enum Task {
    Status,
    Set { on: bool },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct StatusView {
    pub(crate) available: bool,
    pub(crate) group: String,
    pub(crate) offer: String,
    pub(crate) is_default: bool,
    pub(crate) can_switch: bool,
    pub(crate) summary: String,
    pub(crate) failed: Option<String>,
    pub(crate) dialogs: bool,
}

impl From<Status> for StatusView {
    fn from(status: Status) -> Self {
        Self {
            available: AVAILABLE,
            group: GROUP.into(),
            offer: OFFER.into(),
            is_default: status.viewer == Viewer::Monodrive,
            can_switch: status.blocked.is_none(),
            summary: status.summary(),
            #[cfg(target_os = "linux")]
            dialogs: status.dialogs,
            #[cfg(not(target_os = "linux"))]
            dialogs: false,
            failed: status.failed,
        }
    }
}

/// The files in the `monodrive://localsend?path=…` URL the share extension
/// opens this app with.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn to_send(url: &str) -> Option<Vec<PathBuf>> {
    let url = url::Url::parse(url).ok()?;
    if url.scheme() != "monodrive" || url.host_str() != Some("localsend") {
        return None;
    }
    let paths: Vec<PathBuf> = url
        .query_pairs()
        .filter(|(key, _)| key == "path")
        .map(|(_, path)| PathBuf::from(path.into_owned()))
        .filter(|path| path.is_absolute())
        .collect();
    (!paths.is_empty()).then_some(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_share_extension_url_gives_back_its_paths_and_nothing_else_does() {
        let url = "monodrive://localsend?path=/Users/me/a%20b%2Bc%26d.txt&path=/Users/me/relat%C3%B3rio&path=notes.txt";
        assert_eq!(
            to_send(url),
            Some(vec![
                PathBuf::from("/Users/me/a b+c&d.txt"),
                PathBuf::from("/Users/me/relatório"),
            ])
        );
        assert_eq!(to_send("file:///Users/me/a.txt"), None);
        assert_eq!(to_send("monodrive://localsend"), None);
        assert_eq!(to_send("monodrive://other?path=/a"), None);
    }
}
