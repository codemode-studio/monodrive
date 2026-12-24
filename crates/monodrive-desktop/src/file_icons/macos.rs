use super::{Art, unpremultiply_rgba};
use crate::details::Picture;
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{
    NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage,
    NSImageInterpolation, NSWorkspace,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_uniform_type_identifiers::{UTType, UTTypeData, UTTypeFolder};
use std::path::Path;

pub(super) fn draw_art(art: &Art, pixels: u32) -> Option<Picture> {
    autoreleasepool(|_| {
        let icon = match art {
            Art::Type { ext } => type_icon(ext),
            Art::Path { path } => path_icon(path)?,
            Art::Folder => {
                NSWorkspace::sharedWorkspace().iconForContentType(unsafe { UTTypeFolder })
            }
        };
        draw(&icon, pixels)
    })
}

fn type_icon(extension: &str) -> Retained<NSImage> {
    let kind = UTType::typeWithFilenameExtension(&NSString::from_str(extension));
    let kind = kind.as_deref().unwrap_or(unsafe { UTTypeData });
    NSWorkspace::sharedWorkspace().iconForContentType(kind)
}

/// Apps resolve links first: Safari in /Applications links into a system
/// cryptex, and Finder draws it without the alias arrow AppKit adds.
fn path_icon(path: &Path) -> Option<Retained<NSImage>> {
    let resolved;
    let path = if path.extension().is_some_and(|extension| extension == "app") {
        resolved = std::fs::canonicalize(path).ok()?;
        &resolved
    } else {
        path
    };
    Some(NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(path.to_str()?)))
}

/// Draws `icon` `pixels` square into a thread-local bitmap context as
/// straight-alpha sRGB RGBA8.
fn draw(icon: &NSImage, pixels: u32) -> Option<Picture> {
    let side = isize::try_from(pixels).ok()?;
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            side,
            side,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }?;
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    context.setImageInterpolation(NSImageInterpolation::High);
    let rect = NSRect::new(NSPoint::ZERO, NSSize::new(side as f64, side as f64));
    icon.drawInRect_fromRect_operation_fraction(
        rect,
        NSRect::ZERO,
        NSCompositingOperation::SourceOver,
        1.,
    );
    context.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();

    let stride = usize::try_from(bitmap.bytesPerRow()).ok()?;
    let data = bitmap.bitmapData();
    if data.is_null() {
        return None;
    }
    let rows = pixels as usize;
    let bytes = unsafe { std::slice::from_raw_parts(data, stride * rows) };
    let mut rgba = vec![0u8; rows * rows * 4];
    for (out, row) in rgba
        .chunks_exact_mut(rows * 4)
        .zip(bytes.chunks_exact(stride))
    {
        out.copy_from_slice(&row[..rows * 4]);
    }
    unpremultiply_rgba(&mut rgba);
    Some(Picture {
        width: pixels,
        height: pixels,
        rgba,
    })
}
