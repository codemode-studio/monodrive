//! Draws a recipe on a picture where the system has nothing to draw it with,
//! with letters of its own, five dots by seven.

use super::{Rect, Step};
use crate::thumbnails::{Bitmap, bgra, decode};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage, imageops};
use std::path::Path;

/// Applies `steps` to the picture at `source`, writing `into`, whose extension
/// picks the format. Returns the result's size in pixels.
pub fn flatten(source: &Path, steps: &[Step], into: &Path) -> Result<(usize, usize), String> {
    let extension = into.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    let format = match extension.to_lowercase().as_str() {
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "bmp" => ImageFormat::Bmp,
        "tif" | "tiff" => ImageFormat::Tiff,
        "webp" => ImageFormat::WebP,
        "png" => ImageFormat::Png,
        _ => return Err(format!("Pictures can't be saved as {}.", into.display())),
    };
    let image = drawn(source, steps)?;
    let size = (image.width() as usize, image.height() as usize);
    let saved = if format == ImageFormat::Jpeg {
        DynamicImage::ImageRgba8(image)
            .into_rgb8()
            .save_with_format(into, format)
    } else {
        image.save_with_format(into, format)
    };
    saved.map_err(|e| format!("{} can't be written: {e}", into.display()))?;
    Ok(size)
}

/// What `flatten` would write, in memory: for the window to show as it edits.
pub fn render(source: &Path, steps: &[Step]) -> Result<Bitmap, String> {
    Ok(bgra(drawn(source, steps)?.into(), u32::MAX))
}

fn drawn(source: &Path, steps: &[Step]) -> Result<RgbaImage, String> {
    crate::cloud::refuse_placeholder(source)?;
    let mut image = decode(source)?.into_rgba8();
    for step in steps {
        apply(&mut image, step)?;
    }
    Ok(image)
}

fn apply(image: &mut RgbaImage, step: &Step) -> Result<(), String> {
    match step {
        Step::Crop { rect } => *image = crop(image, *rect)?,
        Step::Rotate { quarter_turns } => match quarter_turns.rem_euclid(4) {
            1 => *image = imageops::rotate90(image),
            2 => imageops::rotate180_in_place(image),
            3 => *image = imageops::rotate270(image),
            _ => {}
        },
        Step::Flip { vertical: true } => imageops::flip_vertical_in_place(image),
        Step::Flip { vertical: false } => imageops::flip_horizontal_in_place(image),
        Step::Pen {
            points,
            color,
            width,
            rotation,
        }
        | Step::Highlighter {
            points,
            color,
            width,
            rotation,
        } => stroke(
            image,
            &lines(&turned_line(points, *rotation)),
            *width,
            *color,
        ),
        Step::Arrow {
            from,
            to,
            color,
            width,
        } => {
            let angle = (to[1] - from[1]).atan2(to[0] - from[0]);
            let barb = |side: f64| {
                let (sin, cos) = (angle + side).sin_cos();
                [to[0] - width * 4. * cos, to[1] - width * 4. * sin]
            };
            let lines = [*from, barb(-0.5), barb(0.5)].map(|start| [start, *to]);
            stroke(image, &lines, *width, *color);
        }
        Step::Rectangle {
            rect,
            color,
            width,
            rotation,
        } => {
            let [a, b, c, d] = corners(*rect, *rotation);
            let sides = [[a, b], [b, c], [c, d], [d, a]];
            stroke(image, &sides, *width, *color);
        }
        Step::Ellipse {
            rect,
            color,
            width,
            rotation,
        } => {
            let (across, down) = (rect.width * 0.5, rect.height * 0.5);
            if across < 0.5 || down < 0.5 {
                return Ok(());
            }
            let center = middle(*rect);
            let sides = (across.max(down) * 0.5).clamp(32., 160.) as u32;
            let around: Vec<_> = (0..=sides)
                .map(|at| {
                    let turn = f64::from(at) / f64::from(sides) * std::f64::consts::TAU;
                    let (sin, cos) = turn.sin_cos();
                    let at = [center[0] + across * cos, center[1] + down * sin];
                    turned(at, center, *rotation)
                })
                .collect();
            stroke(image, &lines(&around), *width, *color);
        }
        Step::Redact { rect, rotation } => fill(image, *rect, *rotation, Rgba([0, 0, 0, 255])),
        Step::Text {
            at,
            text,
            size,
            color,
            wrap,
            rotation,
        } => write(image, *at, text, *size, *color, *wrap, *rotation),
    }
    Ok(())
}

fn crop(image: &RgbaImage, rect: Rect) -> Result<RgbaImage, String> {
    if rect.width < 1. || rect.height < 1. {
        return Err("A crop needs some width and height.".into());
    }
    let (x, y) = (rect.x.round().max(0.) as u32, rect.y.round().max(0.) as u32);
    if x >= image.width() || y >= image.height() {
        return Err("That crop is outside the picture.".into());
    }
    let (width, height) = (rect.width.round() as u32, rect.height.round() as u32);
    Ok(imageops::crop_imm(image, x, y, width, height).to_image())
}

fn middle(rect: Rect) -> [f64; 2] {
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

/// `at` turned `degrees` clockwise about `about`.
fn turned(at: [f64; 2], about: [f64; 2], degrees: f64) -> [f64; 2] {
    if degrees == 0. {
        return at;
    }
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (x, y) = (at[0] - about[0], at[1] - about[1]);
    [about[0] + x * cos - y * sin, about[1] + x * sin + y * cos]
}

fn corners(rect: Rect, rotation: f64) -> [[f64; 2]; 4] {
    let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
    [
        [rect.x, rect.y],
        [right, rect.y],
        [right, bottom],
        [rect.x, bottom],
    ]
    .map(|corner| turned(corner, middle(rect), rotation))
}

/// The least and greatest of `points` along `axis`.
fn reach(points: impl Iterator<Item = [f64; 2]>, axis: usize) -> (f64, f64) {
    points.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), at| {
        (low.min(at[axis]), high.max(at[axis]))
    })
}

fn turned_line(points: &[[f64; 2]], rotation: f64) -> Vec<[f64; 2]> {
    let (left, right) = reach(points.iter().copied(), 0);
    let (top, bottom) = reach(points.iter().copied(), 1);
    let center = [left + (right - left) * 0.5, top + (bottom - top) * 0.5];
    points
        .iter()
        .map(|at| turned(*at, center, rotation))
        .collect()
}

/// Each two neighbors of `points`. A single press still leaves a dot.
fn lines(points: &[[f64; 2]]) -> Vec<[[f64; 2]; 2]> {
    match points {
        [dot] => vec![[*dot, *dot]],
        _ => points.array_windows().copied().collect(),
    }
}

/// The pixels between `low` and `high`, `by` more on each side, out of `length`.
fn span((low, high): (f64, f64), by: f64, length: u32) -> std::ops::Range<u32> {
    let last = f64::from(length);
    let start = (low.floor() - by).clamp(0., last);
    let end = (high.ceil() + by + 1.).clamp(0., last);
    start as u32..end as u32
}

fn channels(color: [f64; 4]) -> Rgba<u8> {
    Rgba(color.map(|channel| (channel.clamp(0., 1.) * 255.).round() as u8))
}

/// Inks `lines` in one go, so a see-through ink is no darker where they meet.
fn stroke(image: &mut RgbaImage, lines: &[[[f64; 2]; 2]], width: f64, color: [f64; 4]) {
    let half = (width * 0.5).max(0.5);
    let area = |lines: &[[[f64; 2]; 2]]| {
        let by = (half + 1.5).ceil();
        let along = |axis, length| span(reach(lines.iter().flatten().copied(), axis), by, length);
        (along(0, image.width()), along(1, image.height()))
    };
    let (columns, rows) = area(lines);
    let across = columns.len();
    let mut covered = vec![0_f32; across * rows.len()];
    for line in lines {
        let (near, down) = area(std::slice::from_ref(line));
        for y in down {
            let row = (y - rows.start) as usize * across;
            for x in near.clone() {
                let at = [f64::from(x) + 0.5, f64::from(y) + 0.5];
                let covered = &mut covered[row + (x - columns.start) as usize];
                *covered = covered.max((half + 0.5 - off_line(at, *line)) as f32);
            }
        }
    }
    let ink = channels(color);
    let pixels = rows.flat_map(|y| columns.clone().map(move |x| (x, y)));
    for ((x, y), covered) in pixels.zip(covered) {
        blend(image.get_pixel_mut(x, y), ink, f64::from(covered));
    }
}

/// How far `at` is from the line between two points.
fn off_line(at: [f64; 2], [a, b]: [[f64; 2]; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length = dx * dx + dy * dy;
    let along = if length == 0. {
        0.
    } else {
        (((at[0] - a[0]) * dx + (at[1] - a[1]) * dy) / length).clamp(0., 1.)
    };
    (at[0] - a[0] - along * dx).hypot(at[1] - a[1] - along * dy)
}

/// Fills the pixels whose centers are inside `rect` once it's turned.
fn fill(image: &mut RgbaImage, rect: Rect, rotation: f64, ink: Rgba<u8>) {
    let corners = corners(rect, rotation);
    let columns = span(reach(corners.into_iter(), 0), 0., image.width());
    let rows = span(reach(corners.into_iter(), 1), 0., image.height());
    for y in rows {
        for x in columns.clone() {
            let at = [f64::from(x) + 0.5, f64::from(y) + 0.5];
            let [across, down] = turned(at, middle(rect), -rotation);
            if (rect.x..=rect.x + rect.width).contains(&across)
                && (rect.y..=rect.y + rect.height).contains(&down)
            {
                blend(image.get_pixel_mut(x, y), ink, 1.);
            }
        }
    }
}

fn blend(pixel: &mut Rgba<u8>, ink: Rgba<u8>, coverage: f64) {
    let over = f64::from(ink[3]) / 255. * coverage.clamp(0., 1.);
    if over <= 0. {
        return;
    }
    if over >= 0.999 {
        *pixel = Rgba([ink[0], ink[1], ink[2], 255]);
        return;
    }
    let under = 1. - over;
    for channel in 0..3 {
        let mixed = f64::from(ink[channel]) * over + f64::from(pixel[channel]) * under;
        pixel[channel] = mixed.round() as u8;
    }
    pixel[3] = (255. * over + f64::from(pixel[3]) * under).round() as u8;
}

/// The window frames text by these same measures (`app/edit_marks.blood`).
fn write(
    image: &mut RgbaImage,
    at: [f64; 2],
    text: &str,
    size: f64,
    color: [f64; 4],
    wrap: Option<f64>,
    rotation: f64,
) {
    let dot = (size / 7.).max(1.);
    let (advance, line_height) = (dot * 6., dot * 9.);
    let room = wrap.unwrap_or_else(|| (f64::from(image.width()) - at[0]).max(advance * 4.));
    let lines = wrapped(text, (room / advance).floor().max(1.) as usize);
    let longest = lines.iter().map(|line| line.chars().count()).max();
    let center = middle(Rect {
        x: at[0],
        y: at[1],
        width: longest.unwrap_or(0).max(1) as f64 * advance,
        height: lines.len().max(1) as f64 * line_height,
    });
    let ink = channels(color);
    for (row, line) in lines.iter().enumerate() {
        for (column, letter) in line.chars().enumerate() {
            for (down, dots) in dots(letter).into_iter().enumerate() {
                for across in (0..5).filter(|across| dots >> (4 - across) & 1 == 1) {
                    let dot_at = [
                        at[0] + column as f64 * advance + f64::from(across) * dot + dot * 0.5,
                        at[1] + row as f64 * line_height + down as f64 * dot + dot * 0.5,
                    ];
                    let [x, y] = turned(dot_at, center, rotation);
                    let rect = Rect {
                        x: x - dot * 0.5,
                        y: y - dot * 0.5,
                        width: dot,
                        height: dot,
                    };
                    fill(image, rect, 0., ink);
                }
            }
        }
    }
}

/// `text` in lines of `most` letters, broken between words.
fn wrapped(text: &str, most: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        let mut length = 0;
        for word in paragraph.split_ascii_whitespace() {
            let letters = word.chars().count();
            if length > 0 && length + 1 + letters > most {
                lines.push(std::mem::take(&mut line));
                length = 0;
            }
            if length > 0 {
                line.push(' ');
                length += 1;
            }
            line.push_str(word);
            length += letters;
        }
        lines.push(line);
    }
    lines
}

/// A letter's seven rows of dots, five bits each. A box for one it doesn't have.
fn dots(letter: char) -> [u8; 7] {
    match letter.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x0E, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x01, 0x0E],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x06, 0x04, 0x00, 0x04],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}
