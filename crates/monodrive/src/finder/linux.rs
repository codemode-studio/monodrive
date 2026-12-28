//! Answers other apps on the session bus while Monodrive is the default file
//! browser, which `monodrive_core::file_browser` decides: Show in Folder
//! here, and their Open and Save dialogs in `chooser.rs`.
//!
//! The first launch owns Monodrive's own bus name and serves FileManager1
//! under it; a later one hands its folder to that one and exits, as a Mac
//! keeps one copy of an app running.

use super::{Asker, Request, Status};
use crate::chooser;
use monodrive_core::file_browser::{Browser, FILE_MANAGER, dialogs};
pub use monodrive_core::file_browser::{GROUP, OFFER};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use zbus::blocking::Connection;
use zbus::fdo::RequestNameFlags;

const MONODRIVE: Browser = Browser {
    entry: "monodrive.desktop",
    name: None,
    window_class: crate::APP_ID,
    suffix: "",
};

/// Who opens folders now, read each time: another app may have taken it.
pub fn status() -> Status {
    MONODRIVE.status()
}

/// Makes Monodrive what opens folders, or hands that back to the app that
/// had it, and says who has it after. Call it off the UI thread.
pub fn set(on: bool) -> Status {
    MONODRIVE.set(on, |on| {
        let Some(bus) = BUS.get() else {
            return;
        };
        if on {
            take_names(bus);
        } else {
            release_names(bus);
        }
        // The bus reads the activation files again.
        if let Ok(proxy) = zbus::blocking::fdo::DBusProxy::new(bus) {
            let _ = proxy.reload_config();
        }
    })
}

/// The name the running copy owns, which a second launch finds it by.
const OWN_NAME: &str = if monodrive_core::DEV {
    "dev.donnes.Monodrive.Dev"
} else {
    "dev.donnes.Monodrive"
};
const PATH: &str = "/org/freedesktop/FileManager1";

/// This copy's connection to the session bus, once it owns `OWN_NAME`.
static BUS: OnceLock<Connection> = OnceLock::new();

/// Show in Folder, from any app.
struct FileManager {
    requests: async_channel::Sender<Request>,
}

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl FileManager {
    fn show_folders(&self, uris: Vec<String>, startup_id: &str) {
        let _ = self
            .requests
            .try_send(Request::opened(&uris).with_token(startup_id));
    }

    fn show_items(&self, uris: Vec<String>, startup_id: &str) {
        let _ = self
            .requests
            .try_send(Request::of(&uris, Asker::ShowItems).with_token(startup_id));
    }

    fn show_item_properties(&self, uris: Vec<String>, startup_id: &str) {
        let _ = self
            .requests
            .try_send(Request::of(&uris, Asker::Properties).with_token(startup_id));
    }
}

/// What only another launch of Monodrive asks.
struct Launches {
    requests: async_channel::Sender<Request>,
}

#[zbus::interface(name = "dev.donnes.Monodrive")]
impl Launches {
    fn new_window(&self) {
        let _ = self.requests.try_send(Request {
            paths: Vec::new(),
            from: Asker::Launch,
            token: None,
        });
    }
}

/// Makes this the copy that runs: it owns Monodrive's name on the session
/// bus and answers there, and Show in Folder and apps' dialogs too while it
/// opens folders, or when it was started for a dialog (`choosing`). When
/// another copy owns the name, hands it `folder`, or asks it for a window,
/// and exits; one started for a dialog leaves that to the portal. Without a
/// session bus, runs alone.
pub fn claim(requests: &async_channel::Sender<Request>, folder: Option<&Path>, choosing: bool) {
    let built = zbus::blocking::connection::Builder::session()
        .and_then(|bus| {
            bus.serve_at(
                PATH,
                FileManager {
                    requests: requests.clone(),
                },
            )
        })
        .and_then(|bus| {
            bus.serve_at(
                PATH,
                Launches {
                    requests: requests.clone(),
                },
            )
        })
        .and_then(|bus| bus.serve_at(chooser::PATH, chooser::Portal))
        .and_then(|bus| bus.build());
    let Ok(bus) = built else {
        return;
    };
    let flags = RequestNameFlags::DoNotQueue.into();
    match bus.request_name_with_flags(OWN_NAME, flags) {
        Ok(_) => {}
        Err(zbus::Error::NameTaken) => {
            if !choosing {
                hand_off(&bus, folder);
            }
            std::process::exit(0);
        }
        Err(_) => return,
    }
    let default = MONODRIVE.is_default();
    if default {
        take_names(&bus);
    } else if choosing {
        let flags = RequestNameFlags::ReplaceExisting | RequestNameFlags::AllowReplacement;
        let _ = bus.request_name_with_flags(dialogs::NAME, flags);
    }
    // Monodrive may have become the default without the switch, as the only
    // file browser installed, or stopped being it. Off the main thread: it
    // asks the portal.
    std::thread::spawn(move || MONODRIVE.reconcile(default));
    let _ = BUS.set(bus);
}

/// Gives the copy that runs what this launch was asked to open, with the
/// activation token whoever launched this one passed, so its window takes
/// focus.
fn hand_off(bus: &Connection, folder: Option<&Path>) {
    let uri = folder.and_then(|folder| url::Url::from_file_path(folder).ok());
    let token = std::env::var("XDG_ACTIVATION_TOKEN")
        .or_else(|_| std::env::var("DESKTOP_STARTUP_ID"))
        .unwrap_or_default();
    let sent = match uri {
        Some(uri) => bus.call_method(
            Some(OWN_NAME),
            PATH,
            Some(FILE_MANAGER),
            "ShowFolders",
            &(vec![uri.to_string()], token.as_str()),
        ),
        None => bus.call_method(
            Some(OWN_NAME),
            PATH,
            Some("dev.donnes.Monodrive"),
            "NewWindow",
            &(),
        ),
    };
    if let Err(e) = sent {
        eprintln!("monodrive: the running copy didn't answer: {e}");
    }
}

/// Answers Show in Folder and apps' dialogs from now on, taking them from
/// the app that has them if that one lets go, or waiting in line until it
/// quits.
fn take_names(bus: &Connection) {
    let flags = RequestNameFlags::ReplaceExisting | RequestNameFlags::AllowReplacement;
    for name in [FILE_MANAGER, dialogs::NAME] {
        let _ = bus.request_name_with_flags(name, flags);
    }
}

/// Stops answering Show in Folder and apps' dialogs, and leaves the line
/// for them. zbus forgets a name another connection took, though the bus
/// keeps this one waiting.
fn release_names(bus: &Connection) {
    for name in [FILE_MANAGER, dialogs::NAME] {
        if bus.release_name(name).unwrap_or(false) {
            continue;
        }
        if let Ok(proxy) = zbus::blocking::fdo::DBusProxy::new(bus) {
            let name = zbus::names::WellKnownName::from_static_str_unchecked(name);
            let _ = proxy.release_name(name);
        }
    }
}

/// Linux file browsers have no menu of other apps' services to answer.
pub(super) fn offer_service(_requests: async_channel::Sender<Request>) {}

/// The path a `file://` URL names.
pub(super) fn path_of(url: &str) -> Option<PathBuf> {
    url::Url::parse(url).ok()?.to_file_path().ok()
}
