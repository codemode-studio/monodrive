//! Pictures decoded by the `image` crate, on Linux and Windows.

use super::Bitmap;
use std::path::Path;

/// `path` decoded, `side` pixels on its longer edge at most, the right way
/// up, never enlarged. Blocks, so call it off the UI thread.
pub fn picture(path: &Path, side: u32) -> Result<Bitmap, String> {
    Ok(bgra(decode(path)?, side))
}

/// `path` at full size, the right way up.
pub(crate) fn decode(path: &Path) -> Result<image::DynamicImage, String> {
    use image::ImageDecoder as _;
    let cannot =
        |e: image::ImageError| format!("{} can't be read as a picture: {e}", path.display());
    let mut decoder = image::ImageReader::open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .with_guessed_format()
        .map_err(|e| format!("{}: {e}", path.display()))?
        .into_decoder()
        .map_err(cannot)?;
    let orientation = decoder.orientation().map_err(cannot)?;
    let mut image = image::DynamicImage::from_decoder(decoder).map_err(cannot)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// The picture shrunk to `side` on its longer edge, as premultiplied BGRA.
pub(crate) fn bgra(mut image: image::DynamicImage, side: u32) -> Bitmap {
    if image.width().max(image.height()) > side {
        image = image.thumbnail(side, side);
    }
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    let mut bytes = rgba.into_raw();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        let [red, green, blue, alpha] = *pixel;
        let times = |c: u8| ((u16::from(c) * u16::from(alpha) + 127) / 255) as u8;
        *pixel = match alpha {
            255 => [blue, green, red, alpha],
            _ => [times(blue), times(green), times(red), alpha],
        };
    }
    Bitmap {
        width,
        height,
        bytes,
    }
}
