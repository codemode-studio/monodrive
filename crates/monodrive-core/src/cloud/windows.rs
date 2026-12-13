//! OneDrive's and other providers' files that are online only are
//! placeholders, which reading downloads. No folder counts as a cloud
//! provider's yet.

use super::{Asked, Availability, CloudFolder, Progress, Quota};
use std::fs::Metadata;
use std::path::Path;

/// Whether this platform has cloud folders. OneDrive's aren't read yet.
pub const HERE: bool = false;

pub fn folders(_home: &Path) -> Vec<CloudFolder> {
    Vec::new()
}

pub fn free_space(_folder: &CloudFolder) -> Option<Quota> {
    None
}

/// A folder's contents are listed when it's opened, as Explorer does, so
/// only a file can be a placeholder.
pub(super) fn availability(meta: &Metadata) -> Availability {
    use std::os::windows::fs::MetadataExt as _;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    if meta.is_dir()
        || meta.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) == 0
    {
        Availability::Local
    } else {
        Availability::Placeholder
    }
}

pub fn fully_downloaded(_path: &Path) -> Option<bool> {
    None
}

pub fn without_downloads<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// Downloads a placeholder by reading it to the end, as opening it in an
/// app would. Blocks until it's here.
pub fn download(path: &Path) -> Result<Asked, String> {
    let read = std::fs::File::open(path)
        .and_then(|mut file| std::io::copy(&mut file, &mut std::io::sink()));
    read.map(|_| Asked::Unneeded)
        .map_err(|e| format!("{}: {e}", path.display()))
}

pub fn remove_download(path: &Path) -> Result<Asked, String> {
    Err(super::not_in_cloud(path))
}

pub fn progress(path: &Path) -> Progress {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Progress::Done,
        Err(e) => Progress::Failed(format!("{}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStrExt as _;

    #[test]
    fn an_item_windows_would_have_to_fetch_is_a_placeholder_nothing_reads() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("online only.png");
        std::fs::write(&file, "x").unwrap();
        let meta = std::fs::metadata(&file).unwrap();
        assert_eq!(availability(&meta), Availability::Local);
        let wide: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
        const OFFLINE: u32 = 0x1000;
        // SAFETY: `wide` is a NUL-terminated path.
        let set = unsafe {
            windows_sys::Win32::Storage::FileSystem::SetFileAttributesW(wide.as_ptr(), OFFLINE)
        };
        assert_ne!(set, 0);
        let meta = std::fs::metadata(&file).unwrap();
        assert_eq!(availability(&meta), Availability::Placeholder);
        let listed = crate::entries::list_dir(dir.path(), false, Default::default()).unwrap();
        assert_eq!(listed[0].availability, Availability::Placeholder);
        assert_eq!(
            crate::thumbnails::generate(&file, 64, &|| false).err(),
            Some(crate::cloud::not_downloaded(&file))
        );
        assert_eq!(crate::cloud::refuse_placeholders(&file), Ok(()));
    }
}
