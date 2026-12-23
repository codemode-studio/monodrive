//! What Foundation knows about an item beyond `lstat`, and the date
//! LaunchServices records when it opens one.

use super::{OnVolume, Resources};
use objc2::runtime::AnyObject;
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSNumber, NSString, NSURL, NSURLIsPackageKey,
    NSURLIsUbiquitousItemKey, NSURLLocalizedTypeDescriptionKey, NSURLResourceKey,
    NSURLUbiquitousItemDownloadingErrorKey, NSURLUbiquitousItemIsDownloadingKey,
    NSURLVolumeLocalizedNameKey, NSURLVolumeURLKey,
};
use objc2_uniform_type_identifiers::{UTType, UTTypeDirectory, UTTypePackage};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

impl Resources {
    pub(super) fn of(path: &Path) -> Self {
        objc2::rc::autoreleasepool(|_| {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            // SAFETY: these are Foundation's constant keys.
            let keys = unsafe {
                [
                    NSURLLocalizedTypeDescriptionKey,
                    NSURLIsPackageKey,
                    NSURLVolumeLocalizedNameKey,
                    NSURLVolumeURLKey,
                    NSURLIsUbiquitousItemKey,
                    NSURLUbiquitousItemIsDownloadingKey,
                    NSURLUbiquitousItemDownloadingErrorKey,
                ]
            };
            let Ok(values) = url.resourceValuesForKeys_error(&NSArray::from_slice(&keys)) else {
                return Self::default();
            };
            let get = |key: &NSURLResourceKey| values.objectForKey(key);
            let text = |key| get(key)?.downcast::<NSString>().ok().map(|s| s.to_string());
            // SAFETY: as above.
            unsafe {
                let mount = get(NSURLVolumeURLKey)
                    .and_then(|url| url.downcast::<NSURL>().ok())
                    .and_then(|url| url.path())
                    .map(|path| PathBuf::from(path.to_string()));
                Self {
                    kind_name: text(NSURLLocalizedTypeDescriptionKey),
                    package: flag(&values, NSURLIsPackageKey),
                    volume: mount.map(|mount| OnVolume {
                        name: text(NSURLVolumeLocalizedNameKey)
                            .unwrap_or_else(|| mount.display().to_string()),
                        mount,
                    }),
                    in_cloud: flag(&values, NSURLIsUbiquitousItemKey),
                    downloading: flag(&values, NSURLUbiquitousItemIsDownloadingKey),
                    download_error: get(NSURLUbiquitousItemDownloadingErrorKey)
                        .and_then(|e| e.downcast::<NSError>().ok())
                        .map(|e| e.localizedDescription().to_string()),
                }
            }
        })
    }
}

fn flag(values: &NSDictionary<NSURLResourceKey, AnyObject>, key: &NSURLResourceKey) -> bool {
    values
        .objectForKey(key)
        .and_then(|n| n.downcast::<NSNumber>().ok())
        .is_some_and(|n| n.boolValue())
}

/// The date LaunchServices records in the item's own extended attribute
/// when it opens it, which Spotlight copies into `kMDItemLastUsedDate`.
/// Reading the attribute needs no Spotlight round trip and works on
/// volumes Spotlight skips. The access time isn't used: anything that
/// reads the file, a backup or a search, moves it.
pub(super) fn last_opened(path: &Path) -> Option<SystemTime> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stamp = [0u8; 16];
    // SAFETY: both strings are NUL-terminated, and the buffer is valid for
    // the length given.
    let n = unsafe {
        libc::getxattr(
            path.as_ptr(),
            c"com.apple.lastuseddate#PS".as_ptr(),
            stamp.as_mut_ptr().cast(),
            stamp.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if n != 16 {
        return None;
    }
    // A `timespec`: signed seconds, then nanoseconds, each 8 bytes
    // little-endian. Anything else written there is no date.
    let (seconds, nanos) = stamp.split_at(8);
    let seconds = i64::from_le_bytes(seconds.try_into().ok()?);
    let nanos = u64::from_le_bytes(nanos.try_into().ok()?);
    if nanos >= 1_000_000_000 {
        return None;
    }
    let whole = Duration::from_secs(seconds.unsigned_abs());
    let second = if seconds < 0 {
        UNIX_EPOCH.checked_sub(whole)
    } else {
        UNIX_EPOCH.checked_add(whole)
    };
    second?.checked_add(Duration::from_nanos(nanos))
}

/// Classifies a folder by its registered type without touching the disk.
pub fn package_by_extension(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    thread_local! {
        /// The list asks for each folder row it draws.
        static KNOWN: RefCell<HashMap<String, bool>> = RefCell::default();
    }
    KNOWN.with_borrow_mut(|known| {
        if let Some(is) = known.get(extension) {
            return *is;
        }
        // SAFETY: constants of UniformTypeIdentifiers, which links with AppKit.
        let (folder, package) = unsafe { (UTTypeDirectory, UTTypePackage) };
        // As a folder: by default an extension names a file type, never a package.
        let is = UTType::typeWithFilenameExtension_conformingToType(
            &NSString::from_str(extension),
            folder,
        )
        .is_some_and(|kind| kind.conformsToType(package));
        known.insert(extension.to_owned(), is);
        is
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_and_document_packages_are_packages_and_folders_are_not() {
        assert!(package_by_extension(Path::new("/Applications/Safari.app")));
        assert!(package_by_extension(Path::new("/x/Plug.bundle")));
        assert!(!package_by_extension(Path::new("/x/docs")));
        assert!(!package_by_extension(Path::new("/x/release.v2")));
        assert!(!package_by_extension(Path::new("/x/notes.md")));
    }
}
