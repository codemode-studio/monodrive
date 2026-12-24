//! The picture on the clipboard, for sending it with LocalSend. Files and text
//! come through Blood's own clipboard, which has no pictures.

/// The copied picture and what its file's extension is.
pub(crate) type Picture = (&'static str, Vec<u8>);

#[cfg(target_os = "macos")]
pub(crate) fn read() -> Option<Picture> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeTIFF};
    dispatch2::run_on_main(|_| {
        let board = NSPasteboard::generalPasteboard();
        // SAFETY: AppKit's own constants.
        let (png, tiff) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
        if let Some(data) = board.dataForType(png) {
            return Some(("png", data.to_vec()));
        }
        as_png(&board.dataForType(tiff)?.to_vec())
    })
}

#[cfg(target_os = "macos")]
fn as_png(bytes: &[u8]) -> Option<Picture> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::load_from_memory(bytes)
        .ok()?
        .write_to(&mut png, image::ImageFormat::Png)
        .ok()?;
    Some(("png", png.into_inner()))
}

#[cfg(target_os = "linux")]
pub(crate) fn read() -> Option<Picture> {
    use std::process::{Command, Stdio};
    let ask = |program: &str, args: &[&str]| {
        let out = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
    };
    for (kind, extension) in [("image/png", "png"), ("image/jpeg", "jpg")] {
        let found = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            ask("wl-paste", &["--no-newline", "--type", kind])
        } else {
            ask("xclip", &["-selection", "clipboard", "-t", kind, "-o"])
        };
        if let Some(bytes) = found {
            return Some((extension, bytes));
        }
    }
    None
}
