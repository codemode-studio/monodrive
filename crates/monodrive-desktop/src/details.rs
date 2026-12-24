use crate::{
    browse, edits,
    markdown::{self, MdBlock},
    media,
    syntax::{self, MAX_LINE_CHARS, MAX_LINES, StyledLine},
};
use monodrive_core::{
    archives,
    cloud::{self, Availability},
    entries, info, paths,
    preview::{self, Kind, TEXT_LIMIT},
    sizes::{self, FolderSize, Sizes},
    thumbnails::{self, Bitmap},
};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

/// Upper bound for fit preview and thumbnails; zoomed full-res requests can ask up to `FULL_EDGE`.
const MAX_EDGE: u32 = 2_048;
const FULL_EDGE: u32 = 4_096;
/// Matches Blood `ui.Window.upload_image` (`MAX_IMAGE_DIM`).
const MAX_TEXTURE_EDGE: u32 = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(crate) enum DetailMode {
    Info,
    Preview,
    Reveal,
    Format,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum DetailControl {
    Hidden,
    Revealed,
    Source,
    Formatted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct FolderSizeDto {
    pub(crate) bytes: u64,
    pub(crate) files: u64,
    pub(crate) folders: u64,
    pub(crate) unreadable: u64,
}

impl From<FolderSize> for FolderSizeDto {
    fn from(s: FolderSize) -> Self {
        Self {
            bytes: s.bytes,
            files: s.files,
            folders: s.folders,
            unreadable: s.unreadable,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum PreviewBody {
    None,
    Notice {
        message: String,
    },
    NotDownloaded {
        name: String,
    },
    Text {
        lines: Vec<StyledLine>,
        cut: bool,
        cut_label: String,
    },
    Rich {
        blocks: Vec<MdBlock>,
        source: Vec<StyledLine>,
        is_html: bool,
        cut: bool,
    },
    Picture {
        width: u32,
        height: u32,
        modified: u64,
    },
    Pdf {
        pages: u32,
        width: u32,
        height: u32,
    },
    Media {
        video: bool,
        available: bool,
        modified: u64,
    },
    Archive {
        summary: String,
        entries: Vec<String>,
        cut: bool,
    },
    Folder {
        summary: String,
        entries: Vec<String>,
        cut: bool,
    },
}

#[derive(Serialize)]
pub(crate) struct Details {
    pub(crate) kind: String,
    pub(crate) size_bytes: Option<u64>,
    pub(crate) dimensions: Option<String>,
    pub(crate) created: String,
    pub(crate) modified: String,
    pub(crate) opened: String,
    pub(crate) added: String,
    pub(crate) where_path: String,
    pub(crate) volume: String,
    pub(crate) permissions: String,
    pub(crate) owner: String,
    pub(crate) mode: String,
    pub(crate) link: Option<String>,
    pub(crate) package: bool,
    pub(crate) in_cloud: bool,
    pub(crate) availability: String,
    pub(crate) partly_downloaded: bool,
    pub(crate) download_error: Option<String>,
    pub(crate) gated: bool,
    pub(crate) folder_size: Option<FolderSizeDto>,
    pub(crate) body: PreviewBody,
    pub(crate) picture: bool,
    pub(crate) cut: bool,
    pub(crate) control: Option<DetailControl>,
}

/// Straight-alpha sRGB RGBA8 pixels for Blood `ui.Window.upload_image`.
/// Intentionally non-`Serialize`: image data must never enter JSON transport.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Picture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
}

fn format_system_time(time: Option<SystemTime>) -> String {
    let Some(secs) = time
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
    else {
        return String::new();
    };
    browse::date(secs)
}

fn availability_label(avail: Availability) -> &'static str {
    match avail {
        Availability::Local => "local",
        Availability::Placeholder => "placeholder",
        Availability::Downloading => "downloading",
        Availability::Unknown => "unknown",
    }
}

fn modified_secs(time: Option<SystemTime>) -> u64 {
    time.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn is_pdf(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

pub(crate) fn read(path: &Path, mode: DetailMode, sizes: &Sizes) -> Result<Details, String> {
    if sizes::needs_consent(path) {
        if mode == DetailMode::Info {
            return Ok(Details {
                kind: String::new(),
                size_bytes: None,
                dimensions: None,
                created: String::new(),
                modified: String::new(),
                opened: String::new(),
                added: String::new(),
                where_path: path.parent().map(paths::abbreviate).unwrap_or_default(),
                volume: String::new(),
                permissions: String::new(),
                owner: String::new(),
                mode: String::new(),
                link: None,
                package: false,
                in_cloud: false,
                availability: "local".into(),
                partly_downloaded: false,
                download_error: None,
                gated: true,
                folder_size: None,
                body: PreviewBody::None,
                picture: false,
                cut: false,
                control: None,
            });
        }
        return Ok(Details {
            kind: String::new(),
            size_bytes: None,
            dimensions: None,
            created: String::new(),
            modified: String::new(),
            opened: String::new(),
            added: String::new(),
            where_path: String::new(),
            volume: String::new(),
            permissions: String::new(),
            owner: String::new(),
            mode: String::new(),
            link: None,
            package: false,
            in_cloud: false,
            availability: "local".into(),
            partly_downloaded: false,
            download_error: None,
            gated: true,
            folder_size: None,
            body: PreviewBody::Notice {
                message: "Needs Full Disk Access to preview.".into(),
            },
            picture: false,
            cut: false,
            control: None,
        });
    }

    let info = info::info(path)?;
    let access = match (info.permissions.readable, info.permissions.writable) {
        (true, true) => "Read & Write",
        (true, false) => "Read only",
        (false, true) => "Write only",
        (false, false) => "No access",
    };
    let mode_oct = format!("{:o}", info.permissions.mode);
    let permissions = format!("{access} ({mode_oct})");
    let real = paths::canonical(path).unwrap_or_else(|_| path.to_path_buf());
    let folder_size = (info.kind == entries::Kind::Dir)
        .then(|| sizes.get(&real).map(FolderSizeDto::from))
        .flatten();
    let dims = (info.kind == entries::Kind::File && info.availability.is_local())
        .then(|| {
            let k = preview::classify(path);
            matches!(
                k,
                Kind::Picture | Kind::Animated | Kind::Video | Kind::Unplayable
            )
            .then(|| edits::dimensions(path))
            .flatten()
        })
        .flatten();

    let mut details = Details {
        kind: info.kind_name,
        size_bytes: info.size.map(|s| s.bytes),
        dimensions: dims.map(|(w, h)| format!("{w} × {h}")),
        created: format_system_time(info.created),
        modified: format_system_time(info.modified),
        opened: format_system_time(info.opened),
        added: added_date(path),
        where_path: info
            .parent
            .as_deref()
            .map(paths::abbreviate)
            .unwrap_or_default(),
        volume: info.volume.map(|v| v.name).unwrap_or_default(),
        permissions,
        owner: info.permissions.owner,
        mode: mode_oct,
        link: info.link.as_deref().map(paths::abbreviate),
        package: info.package,
        in_cloud: info.in_cloud,
        availability: availability_label(info.availability).into(),
        partly_downloaded: info.partly_downloaded,
        download_error: info.download_error,
        gated: false,
        folder_size,
        body: PreviewBody::None,
        picture: false,
        cut: false,
        control: None,
    };

    if mode == DetailMode::Info {
        return Ok(details);
    }

    if info.kind == entries::Kind::Dir {
        let mut names = Vec::new();
        let mut cut = false;
        let mut total = 0u64;
        if let Ok(entries) = entries::list_dir(path, false, entries::Sort::default()) {
            total = entries.len() as u64;
            for entry in entries.into_iter().take(MAX_LINES) {
                names.push(entry.name);
            }
            cut = total > names.len() as u64;
        }
        let summary = format!("{total} {}", if total == 1 { "item" } else { "items" });
        details.cut = cut;
        details.body = PreviewBody::Folder {
            summary,
            entries: names,
            cut,
        };
        return Ok(details);
    }

    if !info.availability.is_local() {
        details.body = PreviewBody::NotDownloaded { name: info.name };
        return Ok(details);
    }

    let modified = modified_secs(info.modified);
    let kind = preview::classify(path);
    match kind {
        Kind::NeedsAccess => {
            details.gated = true;
            details.body = PreviewBody::Notice {
                message: "Needs Full Disk Access to preview.".into(),
            };
        }
        Kind::NotDownloaded => {
            details.body = PreviewBody::NotDownloaded { name: info.name };
        }
        Kind::Env => match preview::read_text(path) {
            Ok(file) => {
                let secrets = preview::env_values(&file.text);
                let has_secrets = secrets.iter().take(MAX_LINES).any(Option::is_some);
                let reveal = mode == DetailMode::Reveal;
                if has_secrets {
                    details.control = Some(if reveal {
                        DetailControl::Revealed
                    } else {
                        DetailControl::Hidden
                    });
                }
                let (lines, lines_cut) =
                    syntax::env(&file.text, (!reveal).then_some(secrets.as_slice()));
                let cut = file.cut || lines_cut;
                details.cut = cut;
                details.body = PreviewBody::Text {
                    lines,
                    cut,
                    cut_label: cut_message(file.cut),
                };
            }
            Err(message) => details.body = PreviewBody::Notice { message },
        },
        Kind::Markdown => match preview::read_text(path) {
            Ok(file) => {
                let folder = path.parent().unwrap_or(path);
                let blocks = markdown::parse_markdown(&file.text, folder);
                let (source, lines_cut) = syntax::file(&file.text, path);
                let cut = file.cut || lines_cut;
                details.cut = cut;
                details.body = PreviewBody::Rich {
                    blocks,
                    source,
                    is_html: false,
                    cut,
                };
            }
            Err(message) => details.body = PreviewBody::Notice { message },
        },
        Kind::Html => match preview::read_text(path) {
            Ok(file) => {
                let folder = path.parent().unwrap_or(path);
                let blocks = markdown::parse_html(&file.text, folder);
                let (source, lines_cut) = syntax::file(&file.text, path);
                let cut = file.cut || lines_cut;
                details.cut = cut;
                details.body = PreviewBody::Rich {
                    blocks,
                    source,
                    is_html: true,
                    cut,
                };
            }
            Err(message) => details.body = PreviewBody::Notice { message },
        },
        Kind::Text => match preview::read_text(path) {
            Ok(file) => {
                let pretty = preview::prettified(&file, path);
                let (lines, lines_cut) = match (mode, pretty) {
                    (DetailMode::Format, Some(formatted)) => {
                        details.control = Some(DetailControl::Formatted);
                        syntax::file(&formatted, path)
                    }
                    (_, Some(_)) => {
                        details.control = Some(DetailControl::Source);
                        syntax::file(&file.text, path)
                    }
                    (_, None) => syntax::file(&file.text, path),
                };
                let cut = file.cut || lines_cut;
                details.cut = cut;
                details.body = PreviewBody::Text {
                    lines,
                    cut,
                    cut_label: cut_message(file.cut),
                };
            }
            Err(message) => details.body = PreviewBody::Notice { message },
        },
        Kind::Archive => match cloud::without_downloads(|| archives::Archive::open(path)) {
            Ok(archive) => {
                let mut entries = Vec::new();
                let mut cut = false;
                for name in archive.names().take(MAX_LINES) {
                    let printable = archives::printable(name);
                    let (shown, line_cut) = bounded_str(&printable);
                    entries.push(shown);
                    cut |= line_cut;
                }
                cut |= archive.total > entries.len() as u64;
                let summary = format!(
                    "{} {}",
                    archive.total,
                    if archive.total == 1 { "item" } else { "items" }
                );
                details.cut = cut;
                details.body = PreviewBody::Archive {
                    summary,
                    entries,
                    cut,
                };
            }
            Err(message) => details.body = PreviewBody::Notice { message },
        },
        Kind::Picture | Kind::Animated => {
            let (width, height) = dims.unwrap_or((0, 0));
            details.picture = true;
            details.body = PreviewBody::Picture {
                width,
                height,
                modified,
            };
        }
        Kind::Video => {
            details.picture = true;
            details.body = PreviewBody::Media {
                video: true,
                available: media::available(),
                modified,
            };
        }
        Kind::Audio => {
            details.body = PreviewBody::Media {
                video: false,
                available: media::available(),
                modified,
            };
        }
        Kind::Unplayable => {
            if cfg!(target_os = "linux") && media::available() {
                details.picture = true;
                details.body = PreviewBody::Media {
                    video: true,
                    available: true,
                    modified,
                };
            } else {
                details.body = PreviewBody::Notice {
                    message: if cfg!(target_os = "macos") {
                        "macOS can't play this format. Use Open With.".into()
                    } else {
                        "There's no preview of this kind of file here. Use Open With.".into()
                    },
                };
            }
        }
        Kind::System => {
            if is_pdf(path) {
                let pages = pdf_page_count(path).unwrap_or(1).max(1);
                details.picture = true;
                details.body = PreviewBody::Pdf {
                    pages,
                    width: 0,
                    height: 0,
                };
            } else {
                details.picture = true;
                details.body = PreviewBody::Picture {
                    width: 0,
                    height: 0,
                    modified,
                };
            }
        }
    }
    Ok(details)
}

fn cut_message(hit_byte_limit: bool) -> String {
    if hit_byte_limit {
        format!("Showing the first {} MB.", TEXT_LIMIT / 1024 / 1024)
    } else {
        "Preview truncated".into()
    }
}

fn bounded_str(text: &str) -> (String, bool) {
    let mut chars = text.chars();
    let shown: String = chars.by_ref().take(MAX_LINE_CHARS).collect();
    (shown, chars.next().is_some())
}

/// Date added (macOS `com.apple.metadata:kMDItemDateAdded` or empty on Linux).
fn added_date(_path: &Path) -> String {
    String::new()
}

/// Decodes a grid thumbnail or preview image for `path`, sized to at most
/// `edge.min(FULL_EDGE)` pixels on its longer side, as straight-alpha sRGB RGBA8.
pub(crate) fn image(path: &Path, edge: u32) -> Option<Picture> {
    if edge == 0 || sizes::needs_consent(path) {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || !Availability::of(&meta).is_local() {
        return None;
    }
    let limit = if edge > MAX_EDGE { FULL_EDGE } else { MAX_EDGE };
    let edge = edge.min(limit);
    if is_pdf(path)
        && let Some(pic) = pdf_page(path, 1, edge)
    {
        return Some(pic);
    }
    let bitmap = match preview::classify(path) {
        Kind::Picture | Kind::Animated => cloud::without_downloads(|| {
            #[cfg(target_os = "macos")]
            {
                thumbnails::picture(path, edge).ok()
            }
            #[cfg(not(target_os = "macos"))]
            {
                thumbnails::generate(path, edge, &|| false).ok()
            }
        })?,
        Kind::Video | Kind::System | Kind::Unplayable => {
            cloud::without_downloads(|| thumbnails::generate(path, edge, &|| false).ok())?
        }
        Kind::Markdown
        | Kind::Html
        | Kind::Text
        | Kind::Env
        | Kind::Archive
        | Kind::Audio
        | Kind::NotDownloaded
        | Kind::NeedsAccess => return None,
    };
    from_bitmap(bitmap)
}

/// Number of pages in a PDF file.
pub(crate) fn pdf_page_count(path: &Path) -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        use objc2::AnyThread;
        use objc2_foundation::{NSString, NSURL};
        use objc2_pdf_kit::PDFDocument;
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        // SAFETY: a document only this call holds, read on one thread.
        let count = unsafe { PDFDocument::initWithURL(PDFDocument::alloc(), &url)?.pageCount() };
        (count > 0).then_some(count as u32)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let out = std::process::Command::new("pdfinfo")
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("Pages:") {
                return rest.trim().parse::<u32>().ok().filter(|&n| n > 0);
            }
        }
        None
    }
}

/// Renders 1-indexed `page` of a PDF file to RGBA8, bounded to `edge` px on its longer side.
pub(crate) fn pdf_page(path: &Path, page: u32, edge: u32) -> Option<Picture> {
    if page == 0 || edge == 0 || sizes::needs_consent(path) {
        return None;
    }
    let edge = edge.min(MAX_EDGE);
    #[cfg(target_os = "macos")]
    {
        use objc2::AnyThread;
        use objc2_foundation::{NSSize, NSString, NSURL};
        use objc2_pdf_kit::{PDFDisplayBox, PDFDocument};
        objc2::rc::autoreleasepool(|_| {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            // SAFETY: a document only this call holds, drawn on one thread.
            let tiff = unsafe {
                let document = PDFDocument::initWithURL(PDFDocument::alloc(), &url)?;
                let page = document.pageAtIndex(page as usize - 1)?;
                let side = f64::from(edge);
                page.thumbnailOfSize_forBox(NSSize::new(side, side), PDFDisplayBox::CropBox)
                    .TIFFRepresentation()?
            };
            let drawn = image::load_from_memory(&tiff.to_vec()).ok()?.into_rgba8();
            let (width, height) = drawn.dimensions();
            Some(Picture {
                width,
                height,
                rgba: drawn.into_raw(),
            })
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let out = std::process::Command::new("pdftoppm")
            .args([
                "-png",
                "-f",
                &page.to_string(),
                "-l",
                &page.to_string(),
                "-scale-to",
                &edge.to_string(),
                "-singlefile",
            ])
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() || out.stdout.is_empty() {
            return None;
        }
        let decoded =
            image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png).ok()?;
        let rgba = decoded.into_rgba8();
        let (width, height) = rgba.dimensions();
        Some(Picture {
            width,
            height,
            rgba: rgba.into_raw(),
        })
    }
}

/// Converts core's premultiplied BGRA8 bitmap into straight-alpha sRGB RGBA8.
pub(crate) fn from_bitmap(bitmap: Bitmap) -> Option<Picture> {
    if bitmap.width == 0
        || bitmap.height == 0
        || bitmap.width > MAX_TEXTURE_EDGE
        || bitmap.height > MAX_TEXTURE_EDGE
    {
        return None;
    }
    let expected = (bitmap.width as usize)
        .checked_mul(bitmap.height as usize)?
        .checked_mul(4)?;
    if bitmap.bytes.len() != expected {
        return None;
    }
    let mut rgba = bitmap.bytes;
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let [b, g, r, a] = *pixel;
        *pixel = match a {
            0 => [0, 0, 0, 0],
            255 => [r, g, b, 255],
            a => {
                let alpha = u16::from(a);
                let straight = |c: u8| {
                    u8::try_from((u16::from(c) * 255 + alpha / 2) / alpha).unwrap_or(u8::MAX)
                };
                [straight(r), straight(g), straight(b), a]
            }
        };
    }
    Some(Picture {
        width: bitmap.width,
        height: bitmap.height,
        rgba,
    })
}

/// Opens an `http://` or `https://` URL in the user's browser.
pub(crate) fn open_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Only web links can be opened here.".into());
    }
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(target_os = "macos"))]
    let program = "xdg-open";
    std::process::Command::new(program)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("Couldn't open link: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn solid_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut buffer = Vec::new();
        let mut encoder = png::Encoder::new(&mut buffer, width, height);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&rgba.repeat((width * height) as usize))
            .unwrap();
        writer.finish().unwrap();
        buffer
    }

    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for &(path, data) in entries {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn from_bitmap_converts_premultiplied_bgra_to_straight_rgba_and_rejects_invalid_buffers() {
        let bitmap = Bitmap {
            width: 4,
            height: 1,
            bytes: vec![
                30, 20, 10, 255, 20, 50, 100, 128, 99, 88, 77, 0, 255, 10, 200, 64,
            ],
        };
        let picture = from_bitmap(bitmap).unwrap();
        assert_eq!((picture.width, picture.height), (4, 1));
        assert_eq!(&picture.rgba[0..4], &[10, 20, 30, 255]);
        assert_eq!(picture.rgba[7], 128);
        assert!(
            from_bitmap(Bitmap {
                width: 0,
                height: 4,
                bytes: Vec::new(),
            })
            .is_none()
        );
        assert!(
            from_bitmap(Bitmap {
                width: MAX_TEXTURE_EDGE + 1,
                height: 1,
                bytes: vec![0; ((MAX_TEXTURE_EDGE + 1) * 4) as usize],
            })
            .is_none()
        );
    }

    #[test]
    fn image_decodes_straight_rgba_bounds_edges_and_skips_non_pictures() {
        let dir = tempfile::tempdir().unwrap();
        let opaque = dir.path().join("wide.png");
        std::fs::write(&opaque, solid_png(40, 20, [10, 20, 30, 255])).unwrap();
        let shrunk = image(&opaque, 20).unwrap();
        assert_eq!((shrunk.width, shrunk.height), (20, 10));
        assert_eq!(&shrunk.rgba[..4], &[10, 20, 30, 255]);
        assert!(image(&opaque, 0).is_none());

        let env = dir.path().join(".env");
        std::fs::write(&env, "SECRET=do-not-render\n").unwrap();
        assert!(image(&env, 128).is_none());
    }

    #[test]
    fn read_redacts_env_secrets_highlights_code_and_parses_markdown_and_html() {
        let dir = tempfile::tempdir().unwrap();
        let sizes = Sizes::default();

        let env = dir.path().join(".env.local");
        std::fs::write(
            &env,
            "# Header\nAPI_KEY=supersecret\n# OLD=legacy\nEMPTY=\n",
        )
        .unwrap();
        let details = read(&env, DetailMode::Preview, &sizes).unwrap();
        assert_eq!(details.control, Some(DetailControl::Hidden));
        let json = serde_json::to_string(&details).unwrap();
        assert!(!json.contains("supersecret") && !json.contains("legacy"));
        let PreviewBody::Text { lines, .. } = &details.body else {
            panic!("expected Text");
        };
        assert_eq!(lines[0].text, "# Header");
        assert_eq!(lines[0].hidden, 0);
        assert_eq!(lines[1].text, "API_KEY=");
        assert_ne!(lines[1].hidden, 0);

        let revealed = read(&env, DetailMode::Reveal, &sizes).unwrap();
        assert_eq!(revealed.control, Some(DetailControl::Revealed));
        let PreviewBody::Text { lines, .. } = &revealed.body else {
            panic!("expected Text");
        };
        assert_eq!(lines[1].text, "API_KEY=supersecret");
        assert_eq!(lines[1].hidden, 0);

        let md = dir.path().join("README.md");
        std::fs::write(&md, "# Hello\n\nBody with `code`.\n").unwrap();
        let md_details = read(&md, DetailMode::Preview, &sizes).unwrap();
        let PreviewBody::Rich {
            blocks,
            source,
            is_html,
            ..
        } = &md_details.body
        else {
            panic!("expected Rich");
        };
        assert!(!is_html);
        assert_eq!(blocks.len(), 2);
        assert!(!source.is_empty());

        let html = dir.path().join("page.html");
        std::fs::write(&html, "<h1>Hi</h1><p>Text</p>").unwrap();
        let html_details = read(&html, DetailMode::Preview, &sizes).unwrap();
        assert!(matches!(
            html_details.body,
            PreviewBody::Rich { is_html: true, .. }
        ));
    }

    #[test]
    fn read_formats_json_and_lists_archives_and_reports_inspector_facts() {
        let dir = tempfile::tempdir().unwrap();
        let sizes = Sizes::default();

        let json_path = dir.path().join("data.json");
        std::fs::write(&json_path, r#"{"b":2,"a":1}"#).unwrap();
        let source = read(&json_path, DetailMode::Preview, &sizes).unwrap();
        assert_eq!(source.control, Some(DetailControl::Source));
        let formatted = read(&json_path, DetailMode::Format, &sizes).unwrap();
        assert_eq!(formatted.control, Some(DetailControl::Formatted));
        let PreviewBody::Text { lines, .. } = &formatted.body else {
            panic!("expected Text");
        };
        assert_eq!(lines.len(), 4);

        let archive = dir.path().join("bundle.zip");
        std::fs::write(
            &archive,
            stored_zip(&[("src/main.rs", b"fn main() {}"), ("bad\nname.txt", b"hi")]),
        )
        .unwrap();
        let arc = read(&archive, DetailMode::Preview, &sizes).unwrap();
        let PreviewBody::Archive {
            summary, entries, ..
        } = &arc.body
        else {
            panic!("expected Archive");
        };
        assert_eq!(summary, "2 items");
        assert_eq!(entries, &["src/main.rs", r"bad\nname.txt"]);

        let pic = dir.path().join("shot.png");
        std::fs::write(&pic, solid_png(32, 16, [1, 2, 3, 255])).unwrap();
        let info = read(&pic, DetailMode::Info, &sizes).unwrap();
        assert_eq!(info.dimensions.as_deref(), Some("32 × 16"));
        assert_eq!(
            info.size_bytes,
            Some(std::fs::metadata(&pic).unwrap().len())
        );
        assert!(info.permissions.contains("Read"));
        assert!(matches!(info.body, PreviewBody::None));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn pdf_page_draws_the_page_asked_for() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("two.pdf");
        std::fs::write(
            &path,
            "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
             2 0 obj<</Type/Pages/Count 2/Kids[3 0 R 4 0 R]>>endobj\n\
             3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 400]>>endobj\n\
             4 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 400 200]>>endobj\n\
             trailer<</Size 5/Root 1 0 R>>\n%%EOF\n",
        )
        .unwrap();
        let first = pdf_page(&path, 1, 100).unwrap();
        let second = pdf_page(&path, 2, 100).unwrap();
        assert!(first.height > first.width);
        assert!(second.width > second.height);
        assert!(pdf_page(&path, 3, 100).is_none());
    }
}
