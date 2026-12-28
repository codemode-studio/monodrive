//! What GVfs has mounted that a file manager shows: shares, Google Drive
//! accounts, and phones and cameras on USB. Each is a folder of GVfs's one
//! FUSE mount, so the kernel's mount table never says when one comes or goes;
//! GVfs's mount tracker on the session bus does.

use super::{Volume, VolumeId, VolumeKind, capacity};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use zbus::blocking::{Connection, MessageIterator, Proxy, connection};
use zbus::proxy::MethodFlags;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const DAEMON: &str = "org.gtk.vfs.Daemon";
const TRACKER: &str = "/org/gtk/vfs/mounttracker";
const INTERFACE: &str = "org.gtk.vfs.MountTracker";

/// GVfs answers from memory; past this it's stuck, and the disks still list.
const PATIENCE: Duration = Duration::from_secs(2);

/// A mount as `ListMounts2` describes it: its owner, object, name, stable
/// name, content types, two icons, file name encoding, whether to show it,
/// its folder, its address and where to open it.
type Mounted = (
    String,
    OwnedObjectPath,
    String,
    String,
    String,
    String,
    String,
    String,
    bool,
    Vec<u8>,
    (Vec<u8>, HashMap<String, OwnedValue>),
    Vec<u8>,
);

/// By name, since GVfs puts the newest first and rows would move.
pub(super) fn mounted() -> Vec<Volume> {
    let mut volumes: Vec<Volume> = tracked()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(_, _, name, _, _, _, _, _, _, folder, _, _)| {
            let folder = folder.strip_suffix(&[0]).unwrap_or(&folder);
            volume(name, PathBuf::from(OsStr::from_bytes(folder)))
        })
        .collect();
    volumes.sort_by(|a, b| a.name.cmp(&b.name));
    volumes
}

fn tracked() -> zbus::Result<Vec<Mounted>> {
    let bus = connection::Builder::session()?
        .method_timeout(PATIENCE)
        .build()?;
    let tracker = Proxy::new(&bus, DAEMON, TRACKER, INTERFACE)?;
    // A daemon that isn't running has nothing mounted, so it isn't started.
    let mounts = tracker.call_with_flags("ListMounts2", MethodFlags::NoAutoStart.into(), &false)?;
    Ok(mounts.unwrap_or_default())
}

/// The volume `folder` holds, if it's of a kind to list. GVfs also mounts the
/// Trash, Recents and the network's servers there.
fn volume(name: String, folder: PathBuf) -> Option<Volume> {
    let (kind, address) = identify(&folder)?;
    let name = match kind {
        VolumeKind::Share => address.rsplit('/').next().unwrap_or(&address).to_owned(),
        _ => name,
    };
    let (total, free) = capacity(&folder).unwrap_or((0, 0));
    Some(Volume {
        name,
        disk: None,
        id: Some(VolumeId::Url(address)),
        total,
        free,
        read_only: false,
        kind,
        ejectable: false,
        removable: !kind.network(),
        startup: false,
        system: None,
        mount: folder,
    })
}

/// What GVfs mounted at `folder` and its address, from the folder's name,
/// such as `smb-share:server=nas.local,share=media` or `mtp:host=Google_Pixel_9`.
pub(super) fn identify(folder: &Path) -> Option<(VolumeKind, String)> {
    let (scheme, keys) = folder.file_name()?.to_str()?.split_once(':')?;
    let value = |key: &str| {
        keys.split(',')
            .find_map(|pair| pair.strip_prefix(key)?.strip_prefix('='))
    };
    let kind = match scheme {
        "smb-share" => VolumeKind::Share,
        "google-drive" => VolumeKind::GoogleDrive,
        "afc" => VolumeKind::Apple,
        // The host is the device's maker, model and serial number, as USB
        // reports them.
        "mtp" if value("host")?.starts_with("Google_") => VolumeKind::Pixel,
        "mtp" => VolumeKind::Android,
        "gphoto2" => VolumeKind::Camera,
        _ => return None,
    };
    let user = value("user")
        .map(|user| format!("{user}@"))
        .unwrap_or_default();
    let port = value("port")
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    let address = match kind {
        VolumeKind::Share => format!("smb://{user}{}{port}/{}", value("server")?, value("share")?),
        _ => format!("{scheme}://{user}{}{port}/", value("host")?),
    };
    Some((kind, address))
}

/// Calls `changed` on its own thread each time GVfs mounts or unmounts
/// something. Dropping it stops the thread.
pub(super) struct Watch {
    bus: Connection,
    thread: Option<std::thread::JoinHandle<()>>,
}

pub(super) fn watch(changed: impl Fn() + Send + 'static) -> zbus::Result<Watch> {
    let bus = Connection::session()?;
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .path(TRACKER)?
        .interface(INTERFACE)?
        .build();
    let signals = MessageIterator::for_match_rule(rule, &bus, None)?;
    let thread = std::thread::spawn(move || {
        for _ in signals.map_while(Result::ok) {
            changed();
        }
    });
    Ok(Watch {
        bus,
        thread: Some(thread),
    })
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Closing the connection ends the thread's signals.
        let _ = self.bus.clone().close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gvfs_folder_names_what_it_holds() {
        let named = |name: &str| identify(&Path::new("/run/user/1000/gvfs").join(name));
        for (folder, kind, address) in [
            (
                "smb-share:server=nas.local,share=media",
                VolumeKind::Share,
                "smb://nas.local/media",
            ),
            (
                "smb-share:port=445,server=nas,share=a,user=me",
                VolumeKind::Share,
                "smb://me@nas:445/a",
            ),
            (
                "google-drive:host=example.com,user=me",
                VolumeKind::GoogleDrive,
                "google-drive://me@example.com/",
            ),
            (
                "mtp:host=Unisoc_TECNO_POP_10_0123",
                VolumeKind::Android,
                "mtp://Unisoc_TECNO_POP_10_0123/",
            ),
            (
                "mtp:host=Google_Pixel_9_0123",
                VolumeKind::Pixel,
                "mtp://Google_Pixel_9_0123/",
            ),
            (
                "afc:host=00008101-000A,port=3",
                VolumeKind::Apple,
                "afc://00008101-000A:3/",
            ),
            (
                "gphoto2:host=Canon_Inc._Canon_Digital_Camera",
                VolumeKind::Camera,
                "gphoto2://Canon_Inc._Canon_Digital_Camera/",
            ),
        ] {
            assert_eq!(named(folder), Some((kind, address.into())));
        }
        assert_eq!(named("sftp:host=nas"), None);
        assert_eq!(named("localtest:"), None);
    }

    #[test]
    fn a_phone_goes_by_the_name_gvfs_gives_it_and_unplugs() {
        let folder = PathBuf::from("/nowhere/gvfs/mtp:host=Unisoc_TECNO_POP_10_0123");
        let phone = volume("TECNO POP 10".into(), folder.clone()).unwrap();
        assert_eq!(
            (phone.name.as_str(), &phone.mount),
            ("TECNO POP 10", &folder)
        );
        assert!(phone.ejects() && phone.removable && !phone.kind.has_trash());
    }
}
