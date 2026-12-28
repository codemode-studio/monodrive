//! Icons from the desktop's icon theme as straight-alpha sRGB RGBA8. SVGs draw
//! through resvg.

use super::{Art, unpremultiply_rgba};
use crate::details::Picture;
use monodrive_core::icon_theme;
use std::path::Path;

pub(super) fn draw_art(art: &Art, pixels: u32) -> Option<Picture> {
    let files = match art {
        Art::Type { ext } => icon_theme::for_type(ext),
        Art::Folder => icon_theme::for_folder(),
        Art::Path { path } => icon_theme::for_path(path),
    };
    files.iter().find_map(|file| draw_file(file, pixels))
}

/// `file` drawn `pixels` square, centered, as straight-alpha sRGB RGBA8.
fn draw_file(file: &Path, pixels: u32) -> Option<Picture> {
    let rgba = if file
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
        let mut bytes = pixmap.take();
        unpremultiply_rgba(&mut bytes);
        bytes
    } else {
        let picture = image::open(file).ok()?;
        let shrunk = picture.resize(pixels, pixels, image::imageops::FilterType::Lanczos3);
        let mut buffer = image::RgbaImage::new(pixels, pixels);
        let x = i64::from((pixels - shrunk.width()) / 2);
        let y = i64::from((pixels - shrunk.height()) / 2);
        image::imageops::overlay(&mut buffer, &shrunk.into_rgba8(), x, y);
        buffer.into_raw()
    };
    Some(Picture {
        width: pixels,
        height: pixels,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_entry_draws_its_own_icon() {
        let dir = tempfile::tempdir().unwrap();
        let red = dir.path().join("red.svg");
        std::fs::write(
            &red,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#ff0000"/></svg>"##,
        )
        .unwrap();
        let path = dir.path().join("good.desktop");
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName=Good\nIcon={}\n",
            red.display()
        );
        std::fs::write(&path, entry).unwrap();
        let drawn = draw_art(&Art::Path { path }, 16).unwrap();
        let middle = (8 * 16 + 8) * 4;
        assert_eq!(drawn.rgba[middle..middle + 4], [255, 0, 0, 255]);
    }
}
