use gpui::App;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSBitmapImageRepPropertyKey, NSPasteboard,
    NSPasteboardTypeFileURL, NSPasteboardTypeString, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString, NSURL};
use std::path::PathBuf;

pub(super) type RemoteToken = isize;

pub(super) struct Backend(Retained<NSPasteboard>);

impl Backend {
    pub(super) fn general() -> Self {
        Self(NSPasteboard::generalPasteboard())
    }

    /// A pasteboard of its own, which nothing else reads.
    #[cfg(test)]
    pub(super) fn unique() -> Self {
        Self(NSPasteboard::pasteboardWithUniqueName())
    }

    #[cfg(test)]
    pub(super) fn release(self) {
        // SAFETY: a unique pasteboard this test made and no longer uses.
        let _: () = unsafe { objc2::msg_send![&*self.0, releaseGlobally] };
    }

    /// Replaces what's on the pasteboard with these files.
    pub(super) fn write_files(&self, paths: &[PathBuf], _cx: &App) {
        let urls: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
            .iter()
            .map(|path| {
                let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
                ProtocolObject::from_retained(url)
            })
            .collect();
        self.0.clearContents();
        self.0.writeObjects(&NSArray::from_retained_slice(&urls));
    }

    pub(super) fn write_remote_text(&self, text: &str, _cx: &App) -> RemoteToken {
        // SAFETY: AppKit's constant, read once AppKit is loaded.
        let string_type = unsafe { NSPasteboardTypeString };
        self.0.clearContents();
        self.0
            .setString_forType(&NSString::from_str(text), string_type);
        self.0.changeCount()
    }

    pub(super) fn remote_still_current(&self, token: &RemoteToken, _cx: &App) -> bool {
        self.0.changeCount() == *token
    }

    /// The files on the pasteboard, whichever app put them there.
    pub(super) fn files(&self, _cx: &App) -> Vec<PathBuf> {
        files_on(&self.0)
    }
}

/// The files on `pasteboard`, as Copy or a service request carries them.
/// Finder's file reference URLs resolve to paths.
pub fn files_on(pasteboard: &NSPasteboard) -> Vec<PathBuf> {
    let Some(items) = pasteboard.pasteboardItems() else {
        return Vec::new();
    };
    // SAFETY: AppKit's constant, read once AppKit is loaded.
    let file_url = unsafe { NSPasteboardTypeFileURL };
    items
        .iter()
        .filter_map(|item| path_of(&*item.stringForType(file_url)?))
        .collect()
}

/// The path a `file://` URL's text names, resolving a file reference URL.
pub fn path_of(url: &NSString) -> Option<PathBuf> {
    let url = NSURL::URLWithString(url)?;
    Some(PathBuf::from(url.filePathURL()?.path()?.to_string()))
}

pub(super) fn png(bytes: &[u8]) -> Option<Vec<u8>> {
    let image = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(bytes))?;
    let options = NSDictionary::<NSBitmapImageRepPropertyKey, AnyObject>::new();
    // SAFETY: the properties are the dictionary type AppKit declares.
    let png =
        unsafe { image.representationUsingType_properties(NSBitmapImageFileType::PNG, &options) }?;
    Some(png.to_vec())
}
