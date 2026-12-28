//! Icons from the desktop's icon theme. SVGs draw through resvg.

use super::Art;
use gpui::RenderImage;
use monodrive_core::icon_theme;
use std::path::Path;

pub(super) fn draw_art(art: &Art, pixels: u32) -> Option<RenderImage> {
    let files = match art {
        Art::Type(extension) => icon_theme::for_type(extension),
        Art::Folder => icon_theme::for_folder(),
        Art::Path(path) => icon_theme::for_path(path),
    };
    files.iter().find_map(|file| draw_file(file, pixels))
}

/// `file` drawn `pixels` square, centered, as premultiplied BGRA.
fn draw_file(file: &Path, pixels: u32) -> Option<RenderImage> {
    let mut buffer = if file
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
    {
        let data = std::fs::read(file).ok()?;
        let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).ok()?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(pixels, pixels)?;
        let size = tree.size();
        let scale = pixels as f32 / size.width().max(size.height());
        let dx = (pixels as f32 - size.width() * scale) / 2.;
        let dy = (pixels as f32 - size.height() * scale) / 2.;
        let transform = resvg::tiny_skia::Transform::from_row(scale, 0., 0., scale, dx, dy);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        image::RgbaImage::from_raw(pixels, pixels, pixmap.take())?
    } else {
        let picture = image::open(file).ok()?;
        let shrunk = picture.resize(pixels, pixels, image::imageops::FilterType::Lanczos3);
        let mut buffer = image::RgbaImage::new(pixels, pixels);
        let x = i64::from((pixels - shrunk.width()) / 2);
        let y = i64::from((pixels - shrunk.height()) / 2);
        image::imageops::overlay(&mut buffer, &shrunk.into_rgba8(), x, y);
        for pixel in buffer.pixels_mut() {
            let alpha = u16::from(pixel.0[3]);
            for channel in &mut pixel.0[..3] {
                *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            }
        }
        buffer
    };
    for pixel in buffer.pixels_mut() {
        gpui::swap_rgba_pa_to_bgra(&mut pixel.0);
    }
    Some(RenderImage::new(vec![image::Frame::new(buffer)]))
}
