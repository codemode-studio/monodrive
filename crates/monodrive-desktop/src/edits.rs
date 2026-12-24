//! Preview Edit mode backend: picture rendering & saving (crop, rotate, flip,
//! pen, highlighter, arrow, box, circle, text, redact), video/audio export
//! (trim, crop, rotate, mute), frame capture, and filmstrip generation.
//! All saves go through `monodrive_core::ops::Request::SaveEdit` on the owner
//! so Undo/Redo works identically to GPUI.

use crate::changes::{self, Changed};
use crate::details::Picture;
use monodrive_core::{
    edits::{self, Clip, Rect, Step},
    ops::{self, Opened, SaveTo},
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Deserialize)]
pub(crate) enum SaveTarget {
    Copy,
    Replace,
    As { path: PathBuf },
}

impl SaveTarget {
    fn into_core(self) -> SaveTo {
        match self {
            Self::Copy => SaveTo::Copy,
            Self::Replace => SaveTo::Replace,
            Self::As { path } => SaveTo::As { path },
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) struct EditRect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl From<EditRect> for Rect {
    fn from(r: EditRect) -> Self {
        Rect {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) struct EditPt {
    pub(crate) x: f64,
    pub(crate) y: f64,
}

impl From<EditPt> for [f64; 2] {
    fn from(p: EditPt) -> Self {
        [p.x, p.y]
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) struct EditColor {
    pub(crate) r: f64,
    pub(crate) g: f64,
    pub(crate) b: f64,
    pub(crate) a: f64,
}

impl From<EditColor> for [f64; 4] {
    fn from(c: EditColor) -> Self {
        [c.r, c.g, c.b, c.a]
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) enum EditStep {
    Crop {
        rect: EditRect,
    },
    Rotate {
        quarter_turns: i32,
    },
    Flip {
        vertical: bool,
    },
    Pen {
        points: Vec<EditPt>,
        color: EditColor,
        width: f64,
        rotation: f64,
    },
    Highlighter {
        points: Vec<EditPt>,
        color: EditColor,
        width: f64,
        rotation: f64,
    },
    Arrow {
        from: EditPt,
        to: EditPt,
        color: EditColor,
        width: f64,
    },
    Rectangle {
        rect: EditRect,
        color: EditColor,
        width: f64,
        rotation: f64,
    },
    Ellipse {
        rect: EditRect,
        color: EditColor,
        width: f64,
        rotation: f64,
    },
    Text {
        at: EditPt,
        text: String,
        size: f64,
        color: EditColor,
        wrap: Option<f64>,
        rotation: f64,
    },
    Redact {
        rect: EditRect,
        rotation: f64,
    },
}

impl From<EditStep> for Step {
    fn from(s: EditStep) -> Self {
        match s {
            EditStep::Crop { rect } => Step::Crop { rect: rect.into() },
            EditStep::Rotate { quarter_turns } => Step::Rotate { quarter_turns },
            EditStep::Flip { vertical } => Step::Flip { vertical },
            EditStep::Pen {
                points,
                color,
                width,
                rotation,
            } => Step::Pen {
                points: points.into_iter().map(Into::into).collect(),
                color: color.into(),
                width,
                rotation,
            },
            EditStep::Highlighter {
                points,
                color,
                width,
                rotation,
            } => Step::Highlighter {
                points: points.into_iter().map(Into::into).collect(),
                color: color.into(),
                width,
                rotation,
            },
            EditStep::Arrow {
                from,
                to,
                color,
                width,
            } => Step::Arrow {
                from: from.into(),
                to: to.into(),
                color: color.into(),
                width,
            },
            EditStep::Rectangle {
                rect,
                color,
                width,
                rotation,
            } => Step::Rectangle {
                rect: rect.into(),
                color: color.into(),
                width,
                rotation,
            },
            EditStep::Ellipse {
                rect,
                color,
                width,
                rotation,
            } => Step::Ellipse {
                rect: rect.into(),
                color: color.into(),
                width,
                rotation,
            },
            EditStep::Text {
                at,
                text,
                size,
                color,
                wrap,
                rotation,
            } => Step::Text {
                at: at.into(),
                text,
                size,
                color: color.into(),
                wrap,
                rotation,
            },
            EditStep::Redact { rect, rotation } => Step::Redact {
                rect: rect.into(),
                rotation,
            },
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) enum EditClip {
    Trim { start: f64, end: f64 },
    Crop { rect: EditRect },
    Rotate { quarter_turns: i32 },
    Mute,
}

impl From<EditClip> for Clip {
    fn from(c: EditClip) -> Self {
        match c {
            EditClip::Trim { start, end } => Clip::Trim { start, end },
            EditClip::Crop { rect } => Clip::Crop { rect: rect.into() },
            EditClip::Rotate { quarter_turns } => Clip::Rotate { quarter_turns },
            EditClip::Mute => Clip::Mute,
        }
    }
}

#[derive(Deserialize)]
pub(crate) enum EditTask {
    Open {
        path: PathBuf,
    },
    Render {
        path: PathBuf,
        steps: Vec<EditStep>,
        max_edge: u32,
    },
    SavePicture {
        path: PathBuf,
        opened: String,
        steps: Vec<EditStep>,
        save: SaveTarget,
    },
    SaveMedia {
        path: PathBuf,
        opened: String,
        clips: Vec<EditClip>,
        audio_only: bool,
        save: SaveTarget,
        #[serde(skip)]
        cancel: Arc<AtomicBool>,
    },
    SaveFrame {
        path: PathBuf,
        opened: String,
        seconds: f64,
    },
    FreezeFrame {
        path: PathBuf,
        seconds: f64,
        turns: i32,
    },
    Filmstrip {
        path: PathBuf,
        count: usize,
        height: u32,
    },
}

#[derive(Serialize)]
pub(crate) enum EditEvent {
    Opened {
        opened: String,
        width: u32,
        height: u32,
    },
    Saved {
        changed: Changed,
    },
}

pub(crate) fn open(path: &Path) -> Result<EditEvent, String> {
    let opened = Opened::read(path)?;
    let opened_json = serde_json::to_string(&opened).map_err(|e| e.to_string())?;
    let (width, height) = dimensions(path).unwrap_or((0, 0));
    Ok(EditEvent::Opened {
        opened: opened_json,
        width,
        height,
    })
}

pub(crate) fn dimensions(path: &Path) -> Option<(u32, u32)> {
    if let Ok((w, h)) = image::image_dimensions(path)
        && w > 0
        && h > 0
    {
        return Some((w, h));
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok((w, h)) = edits::video_size(path) {
            return Some((w.round() as u32, h.round() as u32));
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some((w, h)) = probe_video_size(path) {
            return Some((w, h));
        }
    }
    None
}

pub(crate) fn render_picture(
    path: &Path,
    steps: &[Step],
    max_edge: u32,
) -> Result<Picture, String> {
    #[cfg(target_os = "macos")]
    {
        let bmp = edits::render(path, steps)?;
        let mut pic = crate::details::from_bitmap(bmp).ok_or("Couldn't draw the picture.")?;
        if max_edge > 0 && pic.width.max(pic.height) > max_edge {
            pic = shrink_picture(pic, max_edge);
        }
        Ok(pic)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let img = raster::apply_all(path, steps)?;
        let (w, h) = img.dimensions();
        let pic = Picture {
            width: w,
            height: h,
            rgba: img.into_raw(),
        };
        Ok(if max_edge > 0 && w.max(h) > max_edge {
            shrink_picture(pic, max_edge)
        } else {
            pic
        })
    }
}

fn shrink_picture(pic: Picture, max_edge: u32) -> Picture {
    let Some(img) = image::RgbaImage::from_raw(pic.width, pic.height, pic.rgba) else {
        return Picture {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
    };
    let resized = image::DynamicImage::ImageRgba8(img).thumbnail(max_edge, max_edge);
    let rgba = resized.into_rgba8();
    let (width, height) = rgba.dimensions();
    Picture {
        width,
        height,
        rgba: rgba.into_raw(),
    }
}

pub(crate) fn save_picture(
    client: &mut ops::Client,
    path: &Path,
    opened_json: &str,
    steps: &[Step],
    save: SaveTarget,
) -> Result<EditEvent, String> {
    let source: Opened = serde_json::from_str(opened_json).map_err(|e| e.to_string())?;
    let folder = match &save {
        SaveTarget::As { path: dest } => dest.parent(),
        _ => path.parent(),
    }
    .ok_or("That file has no folder.")?;
    let extension = match &save {
        SaveTarget::As { path: dest } => dest
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png")
            .to_string(),
        _ => edits::picture_extension(path),
    };
    let prepared = edits::prepared_path(folder, &extension);
    let write_res = {
        #[cfg(target_os = "macos")]
        {
            edits::flatten(path, steps, &prepared).map(|_| ())
        }
        #[cfg(not(target_os = "macos"))]
        {
            raster::flatten(path, steps, &prepared)
        }
    };
    let res = write_res.and_then(|()| {
        let request = ops::Request::SaveEdit {
            source,
            prepared: prepared.clone(),
            save: save.into_core(),
        };
        let changed = changes::submit(client, request)?;
        if !changed.error.is_empty() {
            return Err(changed.error);
        }
        Ok(EditEvent::Saved { changed })
    });
    edits::discard(&prepared);
    res
}

pub(crate) fn save_media(
    client: &mut ops::Client,
    path: &Path,
    opened_json: &str,
    clips: &[Clip],
    audio_only: bool,
    save: SaveTarget,
    cancel: &AtomicBool,
) -> Result<EditEvent, String> {
    let source: Opened = serde_json::from_str(opened_json).map_err(|e| e.to_string())?;
    let folder = match &save {
        SaveTarget::As { path: dest } => dest.parent(),
        _ => path.parent(),
    }
    .ok_or("That file has no folder.")?;
    let extension = match &save {
        SaveTarget::As { path: dest } => dest
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or(if audio_only { "m4a" } else { "mp4" })
            .to_string(),
        _ if audio_only => path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("m4a")
            .to_string(),
        _ => edits::video_extension(path),
    };
    let prepared = edits::prepared_path(folder, &extension);
    let write_res = {
        #[cfg(target_os = "macos")]
        {
            if audio_only {
                export_audio_ffmpeg(path, clips, &prepared)
            } else {
                edits::export(path, clips, &prepared, &|| cancel.load(Ordering::Relaxed))
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            export_ffmpeg(path, clips, audio_only, &prepared, cancel)
        }
    };
    let res = write_res.and_then(|()| {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let request = ops::Request::SaveEdit {
            source,
            prepared: prepared.clone(),
            save: save.into_core(),
        };
        let changed = changes::submit(client, request)?;
        if !changed.error.is_empty() {
            return Err(changed.error);
        }
        Ok(EditEvent::Saved { changed })
    });
    edits::discard(&prepared);
    res
}

pub(crate) fn save_frame(
    client: &mut ops::Client,
    path: &Path,
    opened_json: &str,
    seconds: f64,
) -> Result<EditEvent, String> {
    let source: Opened = serde_json::from_str(opened_json).map_err(|e| e.to_string())?;
    let folder = path.parent().ok_or("That file has no folder.")?;
    let prepared = edits::prepared_path(folder, "png");
    let write_res = {
        #[cfg(target_os = "macos")]
        {
            edits::frame(path, seconds, &prepared)
        }
        #[cfg(not(target_os = "macos"))]
        {
            extract_frame_ffmpeg(path, seconds, &prepared)
        }
    };
    let res = write_res.and_then(|()| {
        let request = ops::Request::SaveEdit {
            source,
            prepared: prepared.clone(),
            save: SaveTo::Copy,
        };
        let changed = changes::submit(client, request)?;
        if !changed.error.is_empty() {
            return Err(changed.error);
        }
        Ok(EditEvent::Saved { changed })
    });
    edits::discard(&prepared);
    res
}

pub(crate) fn freeze_frame(path: &Path, seconds: f64, turns: i32) -> Result<Picture, String> {
    let img = {
        #[cfg(target_os = "macos")]
        {
            let bmp = edits::frame_bitmap(path, seconds)?;
            let pic = crate::details::from_bitmap(bmp).ok_or("Couldn't decode the frame.")?;
            image::RgbaImage::from_raw(pic.width, pic.height, pic.rgba)
                .ok_or("Couldn't decode the frame.")?
        }
        #[cfg(not(target_os = "macos"))]
        {
            extract_frame_image_ffmpeg(path, seconds)?
        }
    };
    let rotated = match turns.rem_euclid(4) {
        1 => image::imageops::rotate90(&img),
        2 => image::imageops::rotate180(&img),
        3 => image::imageops::rotate270(&img),
        _ => img,
    };
    let (width, height) = rotated.dimensions();
    Ok(Picture {
        width,
        height,
        rgba: rotated.into_raw(),
    })
}

pub(crate) fn filmstrip(path: &Path, count: usize, height: u32) -> Result<Picture, String> {
    let count = count.clamp(3, 24);
    let height = height.clamp(24, 96);
    #[cfg(target_os = "macos")]
    {
        let bitmaps = edits::filmstrip(path, count, f64::from(height))?;
        let imgs: Vec<image::RgbaImage> = bitmaps
            .into_iter()
            .filter_map(crate::details::from_bitmap)
            .filter_map(|p| image::RgbaImage::from_raw(p.width, p.height, p.rgba))
            .collect();
        stitch_strip(&imgs, height)
    }
    #[cfg(not(target_os = "macos"))]
    {
        filmstrip_ffmpeg(path, count, height)
    }
}

fn stitch_strip(imgs: &[image::RgbaImage], height: u32) -> Result<Picture, String> {
    if imgs.is_empty() {
        return Err("Couldn't build the filmstrip.".into());
    }
    let total_w: u32 = imgs.iter().map(|im| im.width()).sum();
    if total_w == 0 || height == 0 {
        return Err("Couldn't build the filmstrip.".into());
    }
    let mut strip = image::RgbaImage::new(total_w, height);
    let mut x_off = 0u32;
    for im in imgs {
        let copy_h = im.height().min(height);
        for y in 0..copy_h {
            for x in 0..im.width() {
                strip.put_pixel(x_off + x, y, *im.get_pixel(x, y));
            }
        }
        x_off += im.width();
    }
    Ok(Picture {
        width: total_w,
        height,
        rgba: strip.into_raw(),
    })
}

#[cfg(not(target_os = "macos"))]
fn probe_video_size(path: &Path) -> Option<(u32, u32)> {
    let out = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=s=x:p=0",
        ])
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (w, h) = text.trim().split_once('x')?;
    let w = w.parse::<u32>().ok()?;
    let h = h.parse::<u32>().ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

#[cfg(not(target_os = "macos"))]
fn probe_duration(path: &Path) -> Option<f64> {
    let out = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let d = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f64>()
        .ok()?;
    (d.is_finite() && d > 0.0).then_some(d)
}

#[cfg(target_os = "macos")]
fn export_audio_ffmpeg(path: &Path, clips: &[Clip], into: &Path) -> Result<(), String> {
    let cancel = AtomicBool::new(false);
    export_ffmpeg_impl(path, clips, true, into, &cancel)
}

#[cfg(not(target_os = "macos"))]
fn export_ffmpeg(
    path: &Path,
    clips: &[Clip],
    audio_only: bool,
    into: &Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    export_ffmpeg_impl(path, clips, audio_only, into, cancel)
}

fn export_ffmpeg_impl(
    path: &Path,
    clips: &[Clip],
    audio_only: bool,
    into: &Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut trim: Option<(f64, f64)> = None;
    let mut muted = false;
    let mut filters: Vec<String> = Vec::new();

    for clip in clips {
        match clip {
            Clip::Trim { start, end } => {
                if *end <= *start || *start < 0.0 {
                    return Err("A trim's end must come after its start.".into());
                }
                if trim.is_some() {
                    return Err("A clip can only be trimmed once at a time.".into());
                }
                trim = Some((*start, *end));
            }
            Clip::Rotate { quarter_turns } => match quarter_turns.rem_euclid(4) {
                1 => filters.push("transpose=1".into()),
                2 => filters.push("transpose=1,transpose=1".into()),
                3 => filters.push("transpose=2".into()),
                _ => {}
            },
            Clip::Crop { rect } => {
                let w = ((rect.width / 2.0).floor() as u32 * 2).max(2);
                let h = ((rect.height / 2.0).floor() as u32 * 2).max(2);
                let x = rect.x.max(0.0).round() as u32;
                let y = rect.y.max(0.0).round() as u32;
                filters.push(format!("crop={w}:{h}:{x}:{y}"));
            }
            Clip::Mute => muted = true,
        }
    }

    let mut cmd = std::process::Command::new("ffmpeg");
    cmd.arg("-y").arg("-v").arg("error");
    if let Some((start, end)) = trim {
        cmd.args(["-ss", &format!("{start:.3}")]);
        if end < f64::MAX / 2.0 {
            cmd.args(["-to", &format!("{end:.3}")]);
        }
    }
    cmd.arg("-i").arg(path);
    if audio_only {
        cmd.arg("-vn");
        cmd.args(["-c:a", "copy"]);
    } else {
        if muted {
            cmd.arg("-an");
        }
        if filters.is_empty() {
            cmd.args(["-c", "copy"]);
        } else {
            cmd.args(["-vf", &filters.join(",")]);
            cmd.args(["-c:v", "libx264", "-crf", "18", "-pix_fmt", "yuv420p"]);
            if !muted {
                cmd.args(["-c:a", "copy"]);
            }
        }
    }
    cmd.arg(into);

    let mut child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|_| "ffmpeg is required to export media on this system.".to_string())?;

    let (_tx, wait_tick) = std::sync::mpsc::channel::<()>();

    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            if status.success() {
                return Ok(());
            }
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
            }
            let detail = stderr.trim().to_string();
            return Err(if detail.is_empty() {
                "The export failed.".into()
            } else {
                detail
            });
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("cancelled".into());
        }
        let _ = wait_tick.recv_timeout(std::time::Duration::from_millis(50));
    }
}

#[cfg(not(target_os = "macos"))]
fn extract_frame_ffmpeg(path: &Path, seconds: f64, into: &Path) -> Result<(), String> {
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-ss",
            &format!("{:.3}", seconds.max(0.0)),
        ])
        .arg("-i")
        .arg(path)
        .args(["-frames:v", "1"])
        .arg(into)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|_| "ffmpeg is required to capture a video frame.".to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("Couldn't capture that video frame.".into())
    }
}

#[cfg(not(target_os = "macos"))]
fn extract_frame_image_ffmpeg(path: &Path, seconds: f64) -> Result<image::RgbaImage, String> {
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-ss", &format!("{:.3}", seconds.max(0.0))])
        .arg("-i")
        .arg(path)
        .args(["-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "-"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(|_| "ffmpeg is required to capture a video frame.".to_string())?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err("Couldn't capture that video frame.".into());
    }
    image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png)
        .map(|im| im.into_rgba8())
        .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "macos"))]
fn filmstrip_ffmpeg(path: &Path, count: usize, height: u32) -> Result<Picture, String> {
    let duration = probe_duration(path).ok_or("Couldn't read the video's length.")?;
    let slot = duration / count as f64;
    let mut imgs = Vec::with_capacity(count);
    for i in 0..count {
        let at = slot * (i as f64 + 0.5);
        let out = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-ss", &format!("{at:.3}")])
            .arg("-i")
            .arg(path)
            .args([
                "-frames:v",
                "1",
                "-vf",
                &format!("scale=-2:{height}"),
                "-f",
                "image2pipe",
                "-vcodec",
                "png",
                "-",
            ])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .map_err(|_| "ffmpeg is required to build a filmstrip.".to_string())?;
        if out.status.success()
            && let Ok(im) =
                image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png)
        {
            imgs.push(im.into_rgba8());
        }
    }
    stitch_strip(&imgs, height)
}

#[cfg(not(target_os = "macos"))]
mod raster {
    use super::{Rect, Step};
    use image::{ImageFormat, ImageReader, Rgba, RgbaImage};
    use std::path::Path;

    pub(super) fn apply_all(source: &Path, steps: &[Step]) -> Result<RgbaImage, String> {
        let mut img = ImageReader::open(source)
            .map_err(|e| format!("{}: {e}", source.display()))?
            .with_guessed_format()
            .map_err(|e| format!("{}: {e}", source.display()))?
            .decode()
            .map_err(|_| format!("{} can't be read as a picture.", source.display()))?
            .into_rgba8();
        for step in steps {
            img = apply(img, step)?;
        }
        Ok(img)
    }

    pub(super) fn flatten(source: &Path, steps: &[Step], into: &Path) -> Result<(), String> {
        let img = apply_all(source, steps)?;
        let ext = into
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();
        let format = match ext.as_str() {
            "jpg" | "jpeg" => ImageFormat::Jpeg,
            "bmp" => ImageFormat::Bmp,
            "tif" | "tiff" => ImageFormat::Tiff,
            "webp" => ImageFormat::WebP,
            "png" => ImageFormat::Png,
            _ => return Err(format!("Pictures can't be saved as {}.", into.display())),
        };
        if format == ImageFormat::Jpeg {
            let rgb = image::DynamicImage::ImageRgba8(img).into_rgb8();
            rgb.save_with_format(into, format)
                .map_err(|_| format!("{} can't be written.", into.display()))
        } else {
            img.save_with_format(into, format)
                .map_err(|_| format!("{} can't be written.", into.display()))
        }
    }

    fn apply(mut img: RgbaImage, step: &Step) -> Result<RgbaImage, String> {
        match step {
            Step::Crop { rect } => {
                if rect.width < 1.0 || rect.height < 1.0 {
                    return Err("A crop needs some width and height.".into());
                }
                let (w, h) = img.dimensions();
                let x = rect.x.max(0.0).round() as u32;
                let y = rect.y.max(0.0).round() as u32;
                let cw = rect.width.round() as u32;
                let ch = rect.height.round() as u32;
                if x >= w || y >= h || cw == 0 || ch == 0 {
                    return Err("That crop is outside the picture.".into());
                }
                let cw = cw.min(w - x);
                let ch = ch.min(h - y);
                Ok(image::imageops::crop_imm(&img, x, y, cw, ch).to_image())
            }
            Step::Rotate { quarter_turns } => Ok(match quarter_turns.rem_euclid(4) {
                1 => image::imageops::rotate90(&img),
                2 => image::imageops::rotate180(&img),
                3 => image::imageops::rotate270(&img),
                _ => img,
            }),
            Step::Flip { vertical } => Ok(if *vertical {
                image::imageops::flip_vertical(&img)
            } else {
                image::imageops::flip_horizontal(&img)
            }),
            Step::Pen {
                points,
                color,
                width,
                rotation,
            } => {
                draw_polyline(&mut img, points, *color, *width, *rotation, false);
                Ok(img)
            }
            Step::Highlighter {
                points,
                color,
                width,
                rotation,
            } => {
                draw_polyline(&mut img, points, *color, *width, *rotation, true);
                Ok(img)
            }
            Step::Arrow {
                from,
                to,
                color,
                width,
            } => {
                let c = to_rgba(*color);
                draw_segment(&mut img, *from, *to, *width, c);
                let angle = (to[1] - from[1]).atan2(to[0] - from[0]);
                let barb = width * 4.0;
                for side in [-0.5f64, 0.5] {
                    let wing = [
                        to[0] - barb * (angle + side).cos(),
                        to[1] - barb * (angle + side).sin(),
                    ];
                    draw_segment(&mut img, wing, *to, *width, c);
                }
                Ok(img)
            }
            Step::Rectangle {
                rect,
                color,
                width,
                rotation,
            } => {
                draw_rect(&mut img, *rect, *color, *width, *rotation);
                Ok(img)
            }
            Step::Ellipse {
                rect,
                color,
                width,
                rotation,
            } => {
                draw_ellipse(&mut img, *rect, *color, *width, *rotation);
                Ok(img)
            }
            Step::Redact { rect, rotation } => {
                fill_rotated_rect(&mut img, *rect, *rotation, [0, 0, 0, 255]);
                Ok(img)
            }
            Step::Text {
                at,
                text,
                size,
                color,
                wrap,
                rotation,
            } => {
                draw_text(&mut img, *at, text, *size, *color, *wrap, *rotation);
                Ok(img)
            }
        }
    }

    fn to_rgba(color: [f64; 4]) -> [u8; 4] {
        [
            (color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            (color[3].clamp(0.0, 1.0) * 255.0).round() as u8,
        ]
    }

    fn blend_pixel(img: &mut RgbaImage, x: i32, y: i32, src: [u8; 4], coverage: f64) {
        if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
            return;
        }
        let a = (f64::from(src[3]) / 255.0) * coverage.clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let p = img.get_pixel_mut(x as u32, y as u32);
        if a >= 0.999 {
            *p = Rgba([src[0], src[1], src[2], 255]);
            return;
        }
        let inv = 1.0 - a;
        p.0[0] = (f64::from(src[0]) * a + f64::from(p.0[0]) * inv).round() as u8;
        p.0[1] = (f64::from(src[1]) * a + f64::from(p.0[1]) * inv).round() as u8;
        p.0[2] = (f64::from(src[2]) * a + f64::from(p.0[2]) * inv).round() as u8;
        p.0[3] = (255.0 * (a + (f64::from(p.0[3]) / 255.0) * inv)).round() as u8;
    }

    fn turned(at: [f64; 2], about: [f64; 2], degrees: f64) -> [f64; 2] {
        if degrees == 0.0 {
            return at;
        }
        let (sin, cos) = degrees.to_radians().sin_cos();
        let (x, y) = (at[0] - about[0], at[1] - about[1]);
        [about[0] + x * cos - y * sin, about[1] + x * sin + y * cos]
    }

    fn bounds_of(points: &[[f64; 2]]) -> [f64; 2] {
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for p in points {
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
        [(x0 + x1) * 0.5, (y0 + y1) * 0.5]
    }

    fn dist_to_segment(px: f64, py: f64, a: [f64; 2], b: [f64; 2]) -> f64 {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len_sq = dx * dx + dy * dy;
        let t = if len_sq == 0.0 {
            0.0
        } else {
            (((px - a[0]) * dx + (py - a[1]) * dy) / len_sq).clamp(0.0, 1.0)
        };
        (px - a[0] - t * dx).hypot(py - a[1] - t * dy)
    }

    fn draw_segment(img: &mut RgbaImage, a: [f64; 2], b: [f64; 2], width: f64, color: [u8; 4]) {
        let r = (width * 0.5).max(0.5);
        let pad = (r + 1.5).ceil() as i32;
        let x0 = (a[0].min(b[0]).floor() as i32 - pad).max(0);
        let y0 = (a[1].min(b[1]).floor() as i32 - pad).max(0);
        let x1 = (a[0].max(b[0]).ceil() as i32 + pad).min(img.width() as i32 - 1);
        let y1 = (a[1].max(b[1]).ceil() as i32 + pad).min(img.height() as i32 - 1);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = dist_to_segment(f64::from(x) + 0.5, f64::from(y) + 0.5, a, b);
                if d <= r + 0.75 {
                    let cov = (r + 0.5 - d).clamp(0.0, 1.0);
                    blend_pixel(img, x, y, color, cov);
                }
            }
        }
    }

    fn draw_polyline(
        img: &mut RgbaImage,
        points: &[[f64; 2]],
        color: [f64; 4],
        width: f64,
        rotation: f64,
        single_alpha_pass: bool,
    ) {
        if points.is_empty() {
            return;
        }
        let center = bounds_of(points);
        let pts: Vec<[f64; 2]> = points
            .iter()
            .map(|p| turned(*p, center, rotation))
            .collect();
        let rgba = to_rgba(color);
        if single_alpha_pass && rgba[3] < 255 {
            // Paint into an alpha mask first so overlapping joints don't double-darken.
            let r = (width * 0.5).max(0.5);
            let pad = (r + 2.0).ceil() as i32;
            let (mut min_x, mut min_y) = (f64::MAX, f64::MAX);
            let (mut max_x, mut max_y) = (f64::MIN, f64::MIN);
            for p in &pts {
                min_x = min_x.min(p[0]);
                min_y = min_y.min(p[1]);
                max_x = max_x.max(p[0]);
                max_y = max_y.max(p[1]);
            }
            let x0 = (min_x.floor() as i32 - pad).max(0);
            let y0 = (min_y.floor() as i32 - pad).max(0);
            let x1 = (max_x.ceil() as i32 + pad).min(img.width() as i32 - 1);
            let y1 = (max_y.ceil() as i32 + pad).min(img.height() as i32 - 1);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let px = f64::from(x) + 0.5;
                    let py = f64::from(y) + 0.5;
                    let mut best = f64::MAX;
                    if pts.len() == 1 {
                        best = (px - pts[0][0]).hypot(py - pts[0][1]);
                    } else {
                        for seg in pts.windows(2) {
                            best = best.min(dist_to_segment(px, py, seg[0], seg[1]));
                        }
                    }
                    if best <= r + 0.75 {
                        let cov = (r + 0.5 - best).clamp(0.0, 1.0);
                        blend_pixel(img, x, y, rgba, cov);
                    }
                }
            }
            return;
        }
        if pts.len() == 1 {
            draw_segment(img, pts[0], pts[0], width, rgba);
        } else {
            for seg in pts.windows(2) {
                draw_segment(img, seg[0], seg[1], width, rgba);
            }
        }
    }

    fn draw_rect(img: &mut RgbaImage, rect: Rect, color: [f64; 4], width: f64, rotation: f64) {
        let center = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        let c0 = turned([rect.x, rect.y], center, rotation);
        let c1 = turned([rect.x + rect.width, rect.y], center, rotation);
        let c2 = turned(
            [rect.x + rect.width, rect.y + rect.height],
            center,
            rotation,
        );
        let c3 = turned([rect.x, rect.y + rect.height], center, rotation);
        let rgba = to_rgba(color);
        for (a, b) in [(c0, c1), (c1, c2), (c2, c3), (c3, c0)] {
            draw_segment(img, a, b, width, rgba);
        }
    }

    fn draw_ellipse(img: &mut RgbaImage, rect: Rect, color: [f64; 4], width: f64, rotation: f64) {
        let center = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        let rx = rect.width * 0.5;
        let ry = rect.height * 0.5;
        if rx < 0.5 || ry < 0.5 {
            return;
        }
        let steps = ((rx.max(ry) * 0.5).clamp(32.0, 160.0)) as usize;
        let mut pts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let angle = (i as f64 / steps as f64) * std::f64::consts::TAU;
            pts.push(turned(
                [center[0] + rx * angle.cos(), center[1] + ry * angle.sin()],
                center,
                rotation,
            ));
        }
        let rgba = to_rgba(color);
        for seg in pts.windows(2) {
            draw_segment(img, seg[0], seg[1], width, rgba);
        }
    }

    fn fill_rotated_rect(img: &mut RgbaImage, rect: Rect, rotation: f64, color: [u8; 4]) {
        let center = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        let corners = [
            turned([rect.x, rect.y], center, rotation),
            turned([rect.x + rect.width, rect.y], center, rotation),
            turned(
                [rect.x + rect.width, rect.y + rect.height],
                center,
                rotation,
            ),
            turned([rect.x, rect.y + rect.height], center, rotation),
        ];
        let x0 = (corners
            .iter()
            .map(|c| c[0])
            .fold(f64::MAX, f64::min)
            .floor() as i32)
            .max(0);
        let y0 = (corners
            .iter()
            .map(|c| c[1])
            .fold(f64::MAX, f64::min)
            .floor() as i32)
            .max(0);
        let x1 = (corners.iter().map(|c| c[0]).fold(f64::MIN, f64::max).ceil() as i32)
            .min(img.width() as i32 - 1);
        let y1 = (corners.iter().map(|c| c[1]).fold(f64::MIN, f64::max).ceil() as i32)
            .min(img.height() as i32 - 1);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let local = turned([f64::from(x) + 0.5, f64::from(y) + 0.5], center, -rotation);
                if local[0] >= rect.x
                    && local[0] <= rect.x + rect.width
                    && local[1] >= rect.y
                    && local[1] <= rect.y + rect.height
                {
                    blend_pixel(img, x, y, color, 1.0);
                }
            }
        }
    }

    /// Crisp scalable 5x7 bitmap font for Linux pure-Rust text annotations.
    fn glyph_5x7(ch: char) -> [u8; 7] {
        match ch.to_ascii_uppercase() {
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
            ' ' => [0x00; 7],
            _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
        }
    }

    fn draw_text(
        img: &mut RgbaImage,
        at: [f64; 2],
        text: &str,
        size: f64,
        color: [f64; 4],
        wrap: Option<f64>,
        rotation: f64,
    ) {
        let cell = (size / 7.0).max(1.0);
        let char_adv = cell * 6.0;
        let line_h = cell * 9.0;
        let max_w = wrap.unwrap_or_else(|| (f64::from(img.width()) - at[0]).max(char_adv * 4.0));
        let max_cols = ((max_w / char_adv).floor() as usize).max(1);
        let mut lines: Vec<String> = Vec::new();
        for raw in text.lines() {
            let mut cur = String::new();
            for word in raw.split_whitespace() {
                if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > max_cols {
                    lines.push(std::mem::take(&mut cur));
                }
                if !cur.is_empty() {
                    cur.push(' ');
                }
                cur.push_str(word);
            }
            lines.push(cur);
        }
        let max_len = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1);
        let total_w = max_len as f64 * char_adv;
        let total_h = lines.len().max(1) as f64 * line_h;
        let center = [at[0] + total_w * 0.5, at[1] + total_h * 0.5];
        let rgba = to_rgba(color);
        for (li, line) in lines.iter().enumerate() {
            let ly = at[1] + li as f64 * line_h;
            for (ci, ch) in line.chars().enumerate() {
                let lx = at[0] + ci as f64 * char_adv;
                let bits = glyph_5x7(ch);
                for (row, &mask) in bits.iter().enumerate() {
                    for col in 0..5usize {
                        if (mask >> (4 - col)) & 1 == 1 {
                            let r = Rect {
                                x: lx + col as f64 * cell,
                                y: ly + row as f64 * cell,
                                width: cell,
                                height: cell,
                            };
                            if rotation == 0.0 {
                                fill_rotated_rect(img, r, 0.0, rgba);
                            } else {
                                let p =
                                    turned([r.x + cell * 0.5, r.y + cell * 0.5], center, rotation);
                                fill_rotated_rect(
                                    img,
                                    Rect {
                                        x: p[0] - cell * 0.5,
                                        y: p[1] - cell * 0.5,
                                        width: cell,
                                        height: cell,
                                    },
                                    0.0,
                                    rgba,
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn white_png(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
        let p = dir.join(name);
        image::RgbaImage::from_pixel(w, h, image::Rgba([255, 255, 255, 255]))
            .save_with_format(&p, image::ImageFormat::Png)
            .unwrap();
        p
    }

    #[test]
    fn crop_rotate_flip_redact_and_marks_render_accurately() {
        let dir = tempfile::tempdir().unwrap();
        let src = white_png(dir.path(), "a.png", 100, 60);

        let steps = vec![
            Step::Redact {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 20.0,
                    height: 60.0,
                },
                rotation: 0.0,
            },
            Step::Rotate { quarter_turns: 1 },
        ];
        let rendered = render_picture(&src, &steps, 0).unwrap();
        assert_eq!((rendered.width, rendered.height), (60, 100));
        // Redacted left edge moved to the top after a 90° clockwise turn.
        let top_idx = (5 * 60 + 30) * 4;
        assert_eq!(&rendered.rgba[top_idx..top_idx + 3], &[0, 0, 0]);
        let bot_idx = (90 * 60 + 30) * 4;
        assert_eq!(&rendered.rgba[bot_idx..bot_idx + 3], &[255, 255, 255]);

        let cropped = render_picture(
            &src,
            &[Step::Crop {
                rect: Rect {
                    x: 10.0,
                    y: 10.0,
                    width: 30.0,
                    height: 20.0,
                },
            }],
            0,
        )
        .unwrap();
        assert_eq!((cropped.width, cropped.height), (30, 20));

        let marked = render_picture(
            &src,
            &[
                Step::Pen {
                    points: vec![[10.0, 10.0], [50.0, 10.0]],
                    color: [1.0, 0.0, 0.0, 1.0],
                    width: 4.0,
                    rotation: 0.0,
                },
                Step::Text {
                    at: [10.0, 30.0],
                    text: "HI".into(),
                    size: 14.0,
                    color: [0.0, 0.0, 0.0, 1.0],
                    wrap: None,
                    rotation: 0.0,
                },
            ],
            0,
        )
        .unwrap();
        let pen_px = (10 * 100 + 30) * 4;
        assert!(marked.rgba[pen_px] > 200 && marked.rgba[pen_px + 1] < 60);
        let has_text = (10..50).any(|x| (30..50).any(|y| marked.rgba[(y * 100 + x) * 4] < 60));
        assert!(has_text, "text mark should ink pixels near (10, 30)");
    }
}
