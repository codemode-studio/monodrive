use monodrive_core::{
    archives,
    cloud::{self, Availability},
    entries, info,
    preview::{self, Kind},
    sizes,
    thumbnails::{self, Bitmap},
};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, ops::Range, path::Path};

const MAX_LINES: usize = 2_000;
const MAX_LINE_CHARS: usize = 1_024;
/// Foreground upper bound for decoded pixels (grid thumbnails and picture
/// preview): keeps each image <= 16 MiB RGBA8 and below macOS Quick Look's
/// ~2300 px generator limit.
const MAX_EDGE: u32 = 2_048;
/// Matches Blood `ui.Window.upload_image` (`MAX_IMAGE_DIM`).
const MAX_TEXTURE_EDGE: u32 = 16_384;
const REDACTED: &str = "••••••";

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

#[derive(Serialize)]
pub(crate) struct Details {
    kind: String,
    owner: String,
    mode: String,
    volume: String,
    lines: Vec<String>,
    picture: bool,
    cut: bool,
    control: Option<DetailControl>,
}

/// Straight-alpha sRGB RGBA8 pixels for Blood `ui.Window.upload_image`.
/// Intentionally non-`Serialize`: image data must never enter JSON transport.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Picture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
}

pub(crate) fn read(path: &Path, mode: DetailMode) -> Result<Details, String> {
    if sizes::needs_consent(path) {
        return Err("Open this folder to grant access first.".into());
    }
    let info = info::info(path)?;
    let mut details = Details {
        kind: info.kind_name,
        owner: info.permissions.owner,
        mode: format!("{:o}", info.permissions.mode),
        volume: info.volume.map(|v| v.name).unwrap_or_default(),
        lines: Vec::new(),
        picture: false,
        cut: false,
        control: None,
    };
    if mode == DetailMode::Info || info.kind != entries::Kind::File {
        return Ok(details);
    }
    if !info.availability.is_local() {
        details.lines.push("Download to preview.".into());
        return Ok(details);
    }
    let kind = preview::classify(path);
    match kind {
        Kind::NeedsAccess => return Err("Open this folder to grant access first.".into()),
        Kind::NotDownloaded => details.lines.push("Download to preview.".into()),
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
                push_lines(
                    &mut details,
                    &file.text,
                    file.cut,
                    (!reveal).then_some(secrets.as_slice()),
                );
            }
            Err(why) => details.lines.push(why),
        },
        Kind::Markdown | Kind::Text | Kind::Html => match preview::read_text(path) {
            Ok(file) => {
                let pretty = (kind == Kind::Text)
                    .then(|| preview::prettified(&file, path))
                    .flatten();
                match (mode, pretty) {
                    (DetailMode::Format, Some(formatted)) => {
                        details.control = Some(DetailControl::Formatted);
                        push_lines(&mut details, &formatted, file.cut, None);
                    }
                    (_, Some(_)) => {
                        details.control = Some(DetailControl::Source);
                        push_lines(&mut details, &file.text, file.cut, None);
                    }
                    (_, None) => push_lines(&mut details, &file.text, file.cut, None),
                }
            }
            Err(why) => details.lines.push(why),
        },
        Kind::Archive => match archives::Archive::open(path) {
            Ok(archive) => {
                for name in archive.names().take(MAX_LINES) {
                    let printable = archives::printable(name);
                    let (shown, cut) = bounded_line(&printable, None);
                    details.lines.push(shown);
                    details.cut |= cut;
                }
                details.cut |= archive.total > details.lines.len() as u64;
            }
            Err(why) => details.lines.push(why),
        },
        Kind::Picture | Kind::Animated | Kind::Video | Kind::System => details.picture = true,
        Kind::Audio | Kind::Unplayable => {}
    }
    Ok(details)
}

/// Decodes a grid thumbnail or preview image for `path`, sized to at most
/// `edge.min(MAX_EDGE)` pixels on its longer side, as straight-alpha sRGB RGBA8.
/// Blocks on disk I/O and decoding; call only from a background thread.
pub(crate) fn image(path: &Path, edge: u32) -> Option<Picture> {
    if edge == 0 || sizes::needs_consent(path) {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || !Availability::of(&meta).is_local() {
        return None;
    }
    let edge = edge.min(MAX_EDGE);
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
        Kind::Video | Kind::System => {
            cloud::without_downloads(|| thumbnails::generate(path, edge, &|| false).ok())?
        }
        Kind::Markdown
        | Kind::Html
        | Kind::Text
        | Kind::Env
        | Kind::Archive
        | Kind::Audio
        | Kind::NotDownloaded
        | Kind::NeedsAccess
        | Kind::Unplayable => return None,
    };
    from_bitmap(bitmap)
}

fn push_lines(
    details: &mut Details,
    text: &str,
    cut_before: bool,
    secrets: Option<&[Option<Range<usize>>]>,
) {
    let mut lines = text.lines().enumerate();
    for (index, line) in lines.by_ref().take(MAX_LINES) {
        let secret = secrets
            .and_then(|ranges| ranges.get(index))
            .and_then(Option::as_ref);
        let (shown, cut) = bounded_line(line, secret);
        details.lines.push(shown);
        details.cut |= cut;
    }
    details.cut |= cut_before || lines.next().is_some();
}

fn bounded_line(line: &str, secret: Option<&Range<usize>>) -> (String, bool) {
    let text: Cow<'_, str> = match secret {
        Some(range) => {
            let mut redacted =
                String::with_capacity(line.len().saturating_sub(range.len()) + REDACTED.len());
            redacted.push_str(&line[..range.start]);
            redacted.push_str(REDACTED);
            redacted.push_str(&line[range.end..]);
            Cow::Owned(redacted)
        }
        None => Cow::Borrowed(line),
    };
    let mut chars = text.chars();
    let shown: String = chars.by_ref().take(MAX_LINE_CHARS).collect();
    (shown, chars.next().is_some())
}

/// Converts core's premultiplied BGRA8 bitmap into straight-alpha sRGB RGBA8.
fn from_bitmap(bitmap: Bitmap) -> Option<Picture> {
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
        for (got, want) in picture.rgba[4..7].iter().zip([200u8, 100, 40]) {
            assert!(got.abs_diff(want) <= 1, "{:?}", &picture.rgba[4..8]);
        }
        assert_eq!(&picture.rgba[8..12], &[0, 0, 0, 0]);
        assert_eq!(&picture.rgba[12..16], &[255, 40, 255, 64]);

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
        assert!(
            from_bitmap(Bitmap {
                width: 2,
                height: 2,
                bytes: vec![0; 12],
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
        assert_eq!(shrunk.rgba.len(), 20 * 10 * 4);
        assert_eq!(&shrunk.rgba[..4], &[10, 20, 30, 255]);
        let native = image(&opaque, 200).unwrap();
        assert_eq!((native.width, native.height), (40, 20));
        assert!(image(&opaque, 0).is_none());

        let soft = dir.path().join("soft.png");
        std::fs::write(&soft, solid_png(4, 4, [200, 100, 40, 128])).unwrap();
        let decoded = image(&soft, 4).unwrap();
        assert_eq!(decoded.rgba[3], 128);
        for (got, want) in decoded.rgba[..3].iter().zip([200u8, 100, 40]) {
            assert!(got.abs_diff(want) <= 2, "{:?}", &decoded.rgba[..4]);
        }

        let huge = dir.path().join("huge.png");
        std::fs::write(&huge, solid_png(2_200, 1_100, [5, 10, 15, 255])).unwrap();
        let bounded = image(&huge, u32::MAX).unwrap();
        assert_eq!((bounded.width, bounded.height), (MAX_EDGE, MAX_EDGE / 2));

        let env = dir.path().join(".env");
        std::fs::write(&env, "SECRET=do-not-render\n").unwrap();
        let text = dir.path().join("notes.txt");
        std::fs::write(&text, "hello\n").unwrap();
        let empty = dir.path().join("empty.png");
        std::fs::write(&empty, b"").unwrap();
        let corrupt = dir.path().join("corrupt.png");
        std::fs::write(&corrupt, b"not a png").unwrap();
        for skipped in [
            env.as_path(),
            text.as_path(),
            empty.as_path(),
            corrupt.as_path(),
            dir.path(),
            &dir.path().join("missing.png"),
        ] {
            assert!(image(skipped, 128).is_none(), "{}", skipped.display());
        }
    }

    #[test]
    fn read_redacts_env_secrets_bounds_text_and_keeps_metadata_on_unreadable_preview() {
        let dir = tempfile::tempdir().unwrap();

        let long_secret = "s".repeat(MAX_LINE_CHARS + 50);
        let env = dir.path().join(".env.local");
        std::fs::write(
            &env,
            format!(
                "# Header\nAPI_KEY={long_secret}\n# OLD=legacy\nCERT=\"line1\nline2\"\nEMPTY=\n"
            ),
        )
        .unwrap();
        let details = read(&env, DetailMode::Preview).unwrap();
        assert!(!details.picture);
        assert!(!details.cut);
        assert_eq!(details.control, Some(DetailControl::Hidden));
        assert_eq!(
            details.lines,
            [
                "# Header",
                "API_KEY=••••••",
                "# OLD=••••••",
                "CERT=••••••",
                "••••••",
                "EMPTY=",
            ]
        );
        let json = serde_json::to_string(&details).unwrap();
        assert!(json.contains(r#""control":"Hidden""#));
        assert!(!json.contains("legacy") && !json.contains("line1") && !json.contains("ssss"));

        let format_env = read(&env, DetailMode::Format).unwrap();
        assert_eq!(format_env.control, Some(DetailControl::Hidden));
        assert_eq!(format_env.lines, details.lines);
        let format_json = serde_json::to_string(&format_env).unwrap();
        assert!(
            !format_json.contains("legacy")
                && !format_json.contains("line1")
                && !format_json.contains("ssss")
        );

        let revealed = read(&env, DetailMode::Reveal).unwrap();
        assert!(!revealed.picture);
        assert!(revealed.cut);
        assert_eq!(revealed.control, Some(DetailControl::Revealed));
        assert_eq!(revealed.lines[0], "# Header");
        assert!(revealed.lines[1].starts_with("API_KEY=sss"));
        assert_eq!(revealed.lines[1].chars().count(), MAX_LINE_CHARS);
        assert_eq!(
            &revealed.lines[2..],
            ["# OLD=legacy", "CERT=\"line1", "line2\"", "EMPTY="]
        );
        assert!(
            serde_json::to_string(&revealed)
                .unwrap()
                .contains(r#""control":"Revealed""#)
        );

        let empty_env = dir.path().join("clean.env");
        std::fs::write(&empty_env, "# Comment only\nEMPTY=\n").unwrap();
        for mode in [DetailMode::Preview, DetailMode::Reveal] {
            let clean = read(&empty_env, mode).unwrap();
            assert_eq!(clean.control, None);
            assert_eq!(clean.lines, ["# Comment only", "EMPTY="]);
        }

        let utf8 = dir.path().join("utf8.txt");
        std::fs::write(&utf8, "é".repeat(MAX_LINE_CHARS)).unwrap();
        let exact = read(&utf8, DetailMode::Preview).unwrap();
        assert!(!exact.cut);
        assert_eq!(exact.control, None);
        assert_eq!(exact.lines[0].chars().count(), MAX_LINE_CHARS);

        let long = dir.path().join("long.txt");
        std::fs::write(&long, "a".repeat(MAX_LINE_CHARS + 5)).unwrap();
        let trimmed = read(&long, DetailMode::Preview).unwrap();
        assert!(trimmed.cut);
        assert_eq!(trimmed.control, None);
        assert_eq!(trimmed.lines[0].len(), MAX_LINE_CHARS);

        let many = dir.path().join("many.txt");
        std::fs::write(&many, "x\n".repeat(MAX_LINES + 5)).unwrap();
        let capped = read(&many, DetailMode::Preview).unwrap();
        assert!(capped.cut);
        assert_eq!(capped.control, None);
        assert_eq!(capped.lines.len(), MAX_LINES);

        let binary_txt = dir.path().join("fake.txt");
        std::fs::write(&binary_txt, [b'a', 0, b'b']).unwrap();
        let notice = read(&binary_txt, DetailMode::Preview).unwrap();
        assert!(!notice.kind.is_empty());
        assert_eq!(notice.control, None);
        assert_eq!(notice.lines, ["This file isn't text."]);

        let pic = dir.path().join("shot.png");
        std::fs::write(&pic, solid_png(2, 2, [1, 2, 3, 255])).unwrap();
        let pic_details = read(&pic, DetailMode::Preview).unwrap();
        assert!(pic_details.picture);
        assert_eq!(pic_details.control, None);
        assert!(pic_details.lines.is_empty());

        let folder_details = read(dir.path(), DetailMode::Preview).unwrap();
        assert!(!folder_details.picture);
        assert_eq!(folder_details.control, None);
        assert!(folder_details.lines.is_empty());
    }

    #[test]
    fn read_info_returns_metadata_only_and_external_mode_names_deserialize() {
        for (raw, want) in [
            (r#""Info""#, DetailMode::Info),
            (r#""Preview""#, DetailMode::Preview),
            (r#""Reveal""#, DetailMode::Reveal),
            (r#""Format""#, DetailMode::Format),
        ] {
            assert_eq!(serde_json::from_str::<DetailMode>(raw).unwrap(), want);
        }

        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join(".env");
        std::fs::write(&env, "SECRET=top-secret\n").unwrap();
        let pic = dir.path().join("shot.png");
        std::fs::write(&pic, solid_png(2, 2, [1, 2, 3, 255])).unwrap();
        let binary = dir.path().join("fake.txt");
        std::fs::write(&binary, [b'a', 0, b'b']).unwrap();
        let compact = dir.path().join("data.json");
        std::fs::write(&compact, r#"{"a":1}"#).unwrap();

        for path in [
            env.as_path(),
            pic.as_path(),
            binary.as_path(),
            compact.as_path(),
        ] {
            let info = read(path, DetailMode::Info).unwrap();
            assert!(!info.kind.is_empty(), "{}", path.display());
            assert!(!info.mode.is_empty(), "{}", path.display());
            assert!(info.lines.is_empty(), "{}", path.display());
            assert!(!info.picture, "{}", path.display());
            assert!(!info.cut, "{}", path.display());
            assert_eq!(info.control, None, "{}", path.display());
            let json = serde_json::to_string(&info).unwrap();
            assert!(json.contains(r#""control":null"#));
            assert!(!json.contains("top-secret"));
        }
    }

    #[test]
    fn read_formats_json_and_xml_only_when_requested_with_bounded_fallback() {
        let dir = tempfile::tempdir().unwrap();

        let json_path = dir.path().join("data.json");
        std::fs::write(&json_path, r#"{"b":2,"a":1}"#).unwrap();
        let source = read(&json_path, DetailMode::Preview).unwrap();
        assert_eq!(source.control, Some(DetailControl::Source));
        assert_eq!(source.lines, [r#"{"b":2,"a":1}"#]);
        assert!(!source.cut);
        assert!(
            serde_json::to_string(&source)
                .unwrap()
                .contains(r#""control":"Source""#)
        );

        let reveal_json = read(&json_path, DetailMode::Reveal).unwrap();
        assert_eq!(reveal_json.control, Some(DetailControl::Source));
        assert_eq!(reveal_json.lines, [r#"{"b":2,"a":1}"#]);

        let formatted = read(&json_path, DetailMode::Format).unwrap();
        assert_eq!(formatted.control, Some(DetailControl::Formatted));
        assert_eq!(formatted.lines, ["{", r#"  "b": 2,"#, r#"  "a": 1"#, "}"]);
        assert!(!formatted.cut);
        assert!(
            serde_json::to_string(&formatted)
                .unwrap()
                .contains(r#""control":"Formatted""#)
        );

        let xml_path = dir.path().join("feed.xml");
        std::fs::write(&xml_path, "<root><item>1</item></root>").unwrap();
        let xml_source = read(&xml_path, DetailMode::Preview).unwrap();
        assert_eq!(xml_source.control, Some(DetailControl::Source));
        assert_eq!(xml_source.lines, ["<root><item>1</item></root>"]);
        let xml_formatted = read(&xml_path, DetailMode::Format).unwrap();
        assert_eq!(xml_formatted.control, Some(DetailControl::Formatted));
        assert_eq!(
            xml_formatted.lines,
            ["<root>", "  <item>1</item>", "</root>"]
        );

        let already_pretty = dir.path().join("pretty.json");
        std::fs::write(&already_pretty, "{\n  \"a\": 1\n}\n").unwrap();
        for mode in [DetailMode::Preview, DetailMode::Format] {
            let details = read(&already_pretty, mode).unwrap();
            assert_eq!(details.control, None);
            assert_eq!(details.lines, ["{", r#"  "a": 1"#, "}"]);
        }

        let broken_json = dir.path().join("broken.json");
        std::fs::write(&broken_json, r#"{"a":"#).unwrap();
        let broken_xml = dir.path().join("broken.xml");
        std::fs::write(&broken_xml, "<a><b></a>").unwrap();
        let plain_json = dir.path().join("notes.txt");
        std::fs::write(&plain_json, r#"{"a":1}"#).unwrap();
        for (path, expected) in [
            (broken_json.as_path(), r#"{"a":"#),
            (broken_xml.as_path(), "<a><b></a>"),
            (plain_json.as_path(), r#"{"a":1}"#),
        ] {
            for mode in [DetailMode::Preview, DetailMode::Format] {
                let details = read(path, mode).unwrap();
                assert_eq!(details.control, None, "{}", path.display());
                assert_eq!(details.lines, [expected], "{}", path.display());
            }
        }

        let env_json = dir.path().join(".env.json");
        std::fs::write(&env_json, "API_KEY=super-secret\n").unwrap();
        let env_formatted = read(&env_json, DetailMode::Format).unwrap();
        assert_eq!(env_formatted.control, Some(DetailControl::Hidden));
        assert_eq!(env_formatted.lines, ["API_KEY=••••••"]);
        assert!(
            !serde_json::to_string(&env_formatted)
                .unwrap()
                .contains("super-secret")
        );

        let big_array = format!(
            "[{}]",
            (0..MAX_LINES + 5)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        let big_json = dir.path().join("big.json");
        std::fs::write(&big_json, big_array).unwrap();
        let capped = read(&big_json, DetailMode::Format).unwrap();
        assert_eq!(capped.control, Some(DetailControl::Formatted));
        assert!(capped.cut);
        assert_eq!(capped.lines.len(), MAX_LINES);

        let wide_json = dir.path().join("wide.json");
        std::fs::write(
            &wide_json,
            format!(r#"{{"k":"{}"}}"#, "v".repeat(MAX_LINE_CHARS + 20)),
        )
        .unwrap();
        let wide = read(&wide_json, DetailMode::Format).unwrap();
        assert_eq!(wide.control, Some(DetailControl::Formatted));
        assert!(wide.cut);
        assert_eq!(wide.lines[1].chars().count(), MAX_LINE_CHARS);
    }

    #[test]
    fn read_lists_archives_escapes_control_chars_and_keeps_metadata_on_broken_archive() {
        let dir = tempfile::tempdir().unwrap();

        let archive = dir.path().join("bundle.zip");
        std::fs::write(
            &archive,
            stored_zip(&[("src/main.rs", b"fn main() {}"), ("bad\nname.txt", b"hi")]),
        )
        .unwrap();
        let details = read(&archive, DetailMode::Preview).unwrap();
        assert!(!details.picture);
        assert!(!details.cut);
        assert_eq!(details.control, None);
        assert_eq!(details.lines, ["src/main.rs", r"bad\nname.txt"]);

        let broken = dir.path().join("broken.zip");
        std::fs::write(&broken, b"not a zip").unwrap();
        let notice = read(&broken, DetailMode::Preview).unwrap();
        assert!(!notice.kind.is_empty());
        assert_eq!(notice.control, None);
        assert_eq!(notice.lines.len(), 1);
        assert!(notice.lines[0].contains("ZIP"), "{:?}", notice.lines);
    }
}
