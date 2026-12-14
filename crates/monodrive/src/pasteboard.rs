//! Files on the clipboard as the system's file manager puts them there, so
//! other apps paste what Monodrive copies, and the other way round. GPUI's
//! clipboard reads paths but can't write them. On macOS that's one file URL
//! an item on the pasteboard; on Linux a `text/uri-list` on the Wayland
//! clipboard, through wl-clipboard; on Windows a `CF_HDROP`, as Explorer
//! puts them there.

use gpui::{App, Global, Image, ImageFormat};
use monodrive_core::remote::RemotePath;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

#[cfg_attr(target_os = "macos", path = "pasteboard/macos.rs")]
#[cfg_attr(target_os = "linux", path = "pasteboard/linux.rs")]
#[cfg_attr(windows, path = "pasteboard/windows.rs")]
mod platform;
#[cfg(target_os = "macos")]
use platform::png;
#[cfg(target_os = "macos")]
pub use platform::{files_on, path_of};

/// What the clipboard holds for Paste in a file list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardFiles {
    Local(Vec<PathBuf>),
    Remote(Vec<RemotePath>),
    Empty,
}

struct RemoteCopied {
    token: platform::RemoteToken,
    paths: Vec<RemotePath>,
}

/// The clipboard Copy and Paste use. `run` sets the desktop's; without it,
/// as in benchmarks, they do nothing. One of its own, as in tests, keeps
/// what's copied in this process.
pub struct Pasteboard {
    inner: platform::Backend,
    remote: Mutex<Option<RemoteCopied>>,
}
impl Global for Pasteboard {}

impl Pasteboard {
    pub fn general() -> Self {
        Self {
            inner: platform::Backend::general(),
            remote: Mutex::default(),
        }
    }

    /// A clipboard of its own, which nothing else reads.
    #[cfg(test)]
    pub fn unique() -> Self {
        Self {
            inner: platform::Backend::unique(),
            remote: Mutex::default(),
        }
    }

    /// Releases a test's unique pasteboard.
    #[cfg(test)]
    pub fn release(self) {
        #[cfg(target_os = "macos")]
        self.inner.release();
    }

    /// Replaces what's on the clipboard with these local files.
    pub fn write_files(&self, paths: &[PathBuf], cx: &App) {
        *self.remote.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.inner.write_files(paths, cx);
    }

    /// Replaces what's on the clipboard with these server files, writing their
    /// qualified paths as plain text so other apps see them and any later copy
    /// invalidates them.
    pub fn write_remote_files(&self, paths: &[RemotePath], cx: &App) {
        let text = paths
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let token = self.inner.write_remote_text(&text, cx);
        *self.remote.lock().unwrap_or_else(PoisonError::into_inner) = Some(RemoteCopied {
            token,
            paths: paths.to_vec(),
        });
    }

    /// The local files on the clipboard, whichever app put them there.
    pub fn files(&self, cx: &App) -> Vec<PathBuf> {
        self.inner.files(cx)
    }

    /// Local or server files on the clipboard, preferring local files whenever
    /// any app has placed them there.
    pub fn clipboard_files(&self, cx: &App) -> ClipboardFiles {
        let local = self.inner.files(cx);
        if !local.is_empty() {
            *self.remote.lock().unwrap_or_else(PoisonError::into_inner) = None;
            return ClipboardFiles::Local(local);
        }
        let mut slot = self.remote.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(copied) = slot.as_ref() {
            if self.inner.remote_still_current(&copied.token, cx) {
                return ClipboardFiles::Remote(copied.paths.clone());
            }
            *slot = None;
        }
        ClipboardFiles::Empty
    }
}

#[cfg(not(target_os = "macos"))]
fn png(bytes: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory(bytes).ok()?;
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

/// A copied picture as a phone's gallery takes it, with its extension:
/// TIFF and BMP, which macOS's apps copy, become PNG.
pub fn shareable(image: Image) -> (&'static str, Vec<u8>) {
    match image.format {
        ImageFormat::Tiff | ImageFormat::Bmp => match png(&image.bytes) {
            Some(png) => ("png", png),
            None => (image.format.extension(), image.bytes),
        },
        format => (format.extension(), image.bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copied_tiff_goes_as_png() {
        let tiff = vec![
            73, 73, 42, 0, 8, 0, 0, 0, 9, 0, 0, 1, 3, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 1, 3, 0, 1, 0,
            0, 0, 1, 0, 0, 0, 2, 1, 3, 0, 1, 0, 0, 0, 8, 0, 0, 0, 3, 1, 3, 0, 1, 0, 0, 0, 1, 0, 0,
            0, 6, 1, 3, 0, 1, 0, 0, 0, 2, 0, 0, 0, 17, 1, 4, 0, 1, 0, 0, 0, 122, 0, 0, 0, 21, 1, 3,
            0, 1, 0, 0, 0, 3, 0, 0, 0, 22, 1, 3, 0, 1, 0, 0, 0, 1, 0, 0, 0, 23, 1, 4, 0, 1, 0, 0,
            0, 3, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0,
        ];
        let image = |format, bytes| Image {
            format,
            bytes,
            id: 0,
        };

        let (extension, bytes) = shareable(image(ImageFormat::Tiff, tiff));
        assert_eq!(extension, "png");
        assert!(bytes.starts_with(b"\x89PNG"));
        assert_eq!(
            shareable(image(ImageFormat::Jpeg, b"jpeg".to_vec())),
            ("jpg", b"jpeg".to_vec())
        );
    }
}
