mod guard;

use super::{Blocked, Status, Viewer};
use monodrive_core::apps;
use objc2_core_foundation::{
    CFPreferencesCopyValue, CFPreferencesSetValue, CFPreferencesSynchronize, CFString, CFType,
    kCFPreferencesAnyApplication, kCFPreferencesAnyHost, kCFPreferencesCurrentUser,
};
use objc2_foundation::NSBundle;
use std::path::PathBuf;

/// The global preference naming the app that gets other apps' Show in Finder.
const VIEWER_KEY: &str = "NSFileViewer";

pub(crate) const GROUP: &str = "Finder";
pub(crate) const OFFER: &str = "Other apps' Show in Finder opens here instead of Finder.";

const MONODRIVE_IDS: &str = "dev.donnes.monodrive";
const FINDER_ID: &str = "com.apple.finder";

fn home() -> PathBuf {
    monodrive_core::expand_home("~")
}

pub(crate) fn status() -> Status {
    let viewer = match viewer_key() {
        None => Viewer::Finder,
        Some(id) if Some(&id) == own_id().as_ref() => Viewer::Monodrive,
        Some(id) if id == FINDER_ID => Viewer::Finder,
        Some(id) => Viewer::Other(apps::with_bundle_id(&id).map_or(id, |app| app.name)),
    };
    let blocked = (viewer != Viewer::Monodrive).then(blocker).flatten();
    Status {
        viewer,
        blocked,
        failed: None,
    }
}

impl Status {
    pub(crate) fn summary(&self) -> String {
        if let Some(why) = &self.failed {
            return why.clone();
        }
        match (&self.blocked, &self.viewer) {
            (Some(Blocked::DevBuild), _) => {
                "Only Monodrive installed from a release can open other apps' Show in Finder."
                    .into()
            }
            (Some(Blocked::OutsideApplications), _) => {
                "Move Monodrive to Applications to open other apps' Show in Finder here.".into()
            }
            (None, Viewer::Monodrive) => "Other apps' Show in Finder opens here. A login item hands it back if you delete Monodrive.".into(),
            (None, Viewer::Other(name)) => {
                format!("Other apps' Show in Finder opens here instead of {name}.")
            }
            (None, Viewer::Finder) => OFFER.into(),
        }
    }
}

pub(crate) fn set(on: bool) -> Status {
    let now = status();
    let guard = own_id().map(|id| guard::Guard::new(id, bundle_path(), &home()));
    let mut failed = None;
    match (write_for(on, &now), &guard) {
        (Some(Write::Take), Some(guard)) => match guard.install(previous_viewer().as_ref()) {
            Ok(()) => write_viewer_key(Some(&guard.id)),
            Err(why) => failed = Some(why),
        },
        (Some(Write::Release), guard) => {
            let previous = guard
                .as_ref()
                .and_then(guard::Guard::previous)
                .filter(|previous| previous.app.exists());
            write_viewer_key(previous.as_ref().map(|previous| previous.id.as_str()));
        }
        _ => {}
    }
    if let (false, Some(guard)) = (on, &guard) {
        guard.remove();
    }
    Status { failed, ..status() }
}

#[derive(Debug, PartialEq, Eq)]
enum Write {
    Take,
    Release,
}

fn write_for(on: bool, now: &Status) -> Option<Write> {
    match (on, &now.viewer) {
        (true, Viewer::Monodrive) | (false, Viewer::Finder | Viewer::Other(_)) => None,
        (true, _) => now.blocked.is_none().then_some(Write::Take),
        (false, Viewer::Monodrive) => Some(Write::Release),
    }
}

fn previous_viewer() -> Option<guard::Previous> {
    let id = viewer_key().filter(|id| id != FINDER_ID && !id.starts_with(MONODRIVE_IDS))?;
    let app = apps::with_bundle_id(&id)?.path;
    Some(guard::Previous { id, app })
}

fn blocker() -> Option<Blocked> {
    if monodrive_core::DEV {
        return Some(Blocked::DevBuild);
    }
    let bundle = bundle_path();
    let user_apps = home().join("Applications");
    let settled = bundle.starts_with("/Applications") || bundle.starts_with(user_apps);
    (!settled).then_some(Blocked::OutsideApplications)
}

fn bundle_path() -> PathBuf {
    PathBuf::from(NSBundle::mainBundle().bundlePath().to_string())
}

fn own_id() -> Option<String> {
    NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
}

fn viewer_key() -> Option<String> {
    // SAFETY: CoreFoundation's constants, read once loaded.
    let (any_app, user, any_host) = unsafe {
        (
            kCFPreferencesAnyApplication,
            kCFPreferencesCurrentUser,
            kCFPreferencesAnyHost,
        )
    };
    let value = CFPreferencesCopyValue(&CFString::from_str(VIEWER_KEY), any_app, user, any_host)?;
    let id = value.downcast::<CFString>().ok()?.to_string();
    (!id.is_empty()).then_some(id)
}

fn write_viewer_key(id: Option<&str>) {
    // SAFETY: CoreFoundation's constants, read once loaded.
    let (any_app, user, any_host) = unsafe {
        (
            kCFPreferencesAnyApplication,
            kCFPreferencesCurrentUser,
            kCFPreferencesAnyHost,
        )
    };
    let id = id.map(CFString::from_str);
    let value: Option<&CFType> = id.as_deref().map(|id| &**id);
    // SAFETY: a CFString is a property list value, and None removes the key.
    unsafe {
        CFPreferencesSetValue(
            &CFString::from_str(VIEWER_KEY),
            value,
            any_app,
            user,
            any_host,
        );
    }
    CFPreferencesSynchronize(any_app, user, any_host);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_off_leaves_another_apps_choice_alone() {
        let status = |viewer, blocked| Status {
            viewer,
            blocked,
            failed: None,
        };
        let other = || Viewer::Other("Path Finder".into());
        assert_eq!(write_for(false, &status(other(), None)), None);
        assert_eq!(write_for(false, &status(Viewer::Finder, None)), None);
        assert_eq!(
            write_for(false, &status(Viewer::Monodrive, None)),
            Some(Write::Release)
        );
        assert_eq!(write_for(true, &status(other(), None)), Some(Write::Take));
        assert_eq!(
            write_for(true, &status(Viewer::Finder, Some(Blocked::DevBuild))),
            None
        );
    }
}
