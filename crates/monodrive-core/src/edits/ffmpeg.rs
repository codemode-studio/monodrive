//! Edits video and sound with ffmpeg: all of it on Linux, and on macOS only
//! sound, which AVFoundation can't write back as every format it reads.

use super::{Clip, Rect};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Applies `recipe`'s trims to the sound at `source`, writing `into`.
pub fn export_audio(
    source: &Path,
    recipe: &[Clip],
    into: &Path,
    cancelled: &(impl Fn() -> bool + ?Sized),
) -> Result<(), String> {
    run(source, planned(source, recipe, true, into)?, cancelled)
}

/// Applies `recipe` to the video at `source`, writing `into`, whose extension
/// picks the format. A crop or turn re-encodes.
#[cfg(target_os = "linux")]
pub fn export(
    source: &Path,
    recipe: &[Clip],
    into: &Path,
    cancelled: &(impl Fn() -> bool + ?Sized),
) -> Result<(), String> {
    run(source, planned(source, recipe, false, into)?, cancelled)
}

fn planned(source: &Path, recipe: &[Clip], audio: bool, into: &Path) -> Result<Command, String> {
    let mut trim = None;
    let mut filters = Vec::new();
    for clip in recipe {
        match clip {
            Clip::Trim { start, end } => {
                if end <= start || *start < 0. {
                    return Err("A trim's end must come after its start.".into());
                }
                if trim.replace((start, end)).is_some() {
                    return Err("A video can only be trimmed once at a time.".into());
                }
            }
            Clip::Rotate { quarter_turns } => match quarter_turns.rem_euclid(4) {
                1 => filters.push("transpose=1".to_string()),
                2 => filters.push("transpose=1,transpose=1".to_string()),
                3 => filters.push("transpose=2".to_string()),
                _ => {}
            },
            Clip::Crop { rect } => filters.push(crop(*rect)),
            Clip::Mute => {}
        }
    }
    let muted = recipe.contains(&Clip::Mute);
    let mut ffmpeg = quiet("ffmpeg");
    ffmpeg.arg("-y");
    if let Some((start, end)) = trim {
        ffmpeg.args(["-ss", &format!("{start:.3}"), "-to", &format!("{end:.3}")]);
    }
    ffmpeg.arg("-i").arg(source);
    if audio {
        ffmpeg.args(["-vn", "-c:a", "copy"]);
        return Ok(with_output(ffmpeg, into));
    }
    if muted {
        ffmpeg.arg("-an");
    }
    if filters.is_empty() {
        ffmpeg.args(["-c", "copy"]);
        return Ok(with_output(ffmpeg, into));
    }
    ffmpeg.args(["-vf", &filters.join(","), "-c:v", "libx264", "-crf", "18"]);
    ffmpeg.args(["-pix_fmt", "yuv420p"]);
    if !muted {
        ffmpeg.args(["-c:a", "copy"]);
    }
    Ok(with_output(ffmpeg, into))
}

fn with_output(mut ffmpeg: Command, into: &Path) -> Command {
    ffmpeg.arg(into);
    ffmpeg
}

/// Whole pixels, and an even number of them each way, as H.264 needs.
fn crop(rect: Rect) -> String {
    let even = |side: f64| (side * 0.5).floor().max(1.) * 2.;
    let (width, height) = (even(rect.width), even(rect.height));
    let (x, y) = (rect.x.max(0.).round(), rect.y.max(0.).round());
    format!("crop={width}:{height}:{x}:{y}")
}

fn quiet(program: &str) -> Command {
    let mut command = Command::new(program);
    command.args(["-v", "error"]).stdin(Stdio::null());
    command
}

fn run(
    source: &Path,
    mut ffmpeg: Command,
    cancelled: &(impl Fn() -> bool + ?Sized),
) -> Result<(), String> {
    crate::cloud::refuse_placeholder(source)?;
    let mut export = ffmpeg
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "ffmpeg is required to export media on this system.")?;
    let (said, heard) = mpsc::channel();
    let errors = export.stderr.take();
    std::thread::spawn(move || {
        let _ = said.send(errors.map_or(Ok(String::new()), std::io::read_to_string));
    });
    // Its errors end when it does.
    let errors = loop {
        match heard.recv_timeout(Duration::from_millis(50)) {
            Err(mpsc::RecvTimeoutError::Timeout) if cancelled() => {
                let _ = export.kill();
                let _ = export.wait();
                return Err("cancelled".into());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(Ok(errors)) => break errors,
            Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => break String::new(),
        }
    };
    if export.wait().map_err(|e| e.to_string())?.success() {
        return Ok(());
    }
    Err(match errors.trim() {
        "" => "The export failed.".into(),
        why => why.to_string(),
    })
}

#[cfg(target_os = "linux")]
pub use reading::{filmstrip, frame, frame_bitmap, size};

#[cfg(target_os = "linux")]
mod reading {
    use super::*;
    use crate::thumbnails::{Bitmap, bgra};
    use std::ffi::OsStr;

    /// What `program` prints, or `None` when it fails.
    fn printed(
        program: &str,
        job: &str,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        source: &Path,
        output: &[&str],
    ) -> Result<Option<Vec<u8>>, String> {
        crate::cloud::refuse_placeholder(source)?;
        let out = quiet(program)
            .args(args)
            .arg(source)
            .args(output)
            .stderr(Stdio::null())
            .output()
            .map_err(|_| format!("ffmpeg is required to {job}."))?;
        Ok((out.status.success() && !out.stdout.is_empty()).then_some(out.stdout))
    }

    fn probed(source: &Path, asked: &str) -> Result<Option<String>, String> {
        let args = ["-select_streams", "v:0", "-show_entries", asked];
        let format = ["-of", "default=noprint_wrappers=1"];
        let said = printed("ffprobe", "read a video", args, source, &format)?;
        Ok(said.map(|said| String::from_utf8_lossy(&said).into_owned()))
    }

    /// The number a probe gave `name`, when it's one.
    fn number(said: &str, name: &str) -> Option<f64> {
        said.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .and_then(|value| value.trim().parse().ok())
            .filter(|value: &f64| value.is_finite())
    }

    /// A video's size as it plays, in pixels.
    pub fn size(path: &Path) -> Result<(f64, f64), String> {
        let said = probed(path, "stream=width,height:stream_side_data=rotation")?;
        let shape = said.as_deref().and_then(|said| {
            let (width, height) = (number(said, "width")?, number(said, "height")?);
            let turned = number(said, "rotation").unwrap_or(0.) % 180. != 0.;
            (width > 0. && height > 0.).then_some(if turned {
                (height, width)
            } else {
                (width, height)
            })
        });
        shape.ok_or_else(|| format!("{} has no video ffmpeg can read.", path.display()))
    }

    /// The frame at `seconds`, as a picture at `into`.
    pub fn frame(source: &Path, seconds: f64, into: &Path) -> Result<(), String> {
        std::fs::write(
            into,
            grab(source, seconds, "capture a video frame", &[])?.ok_or(LOST)?,
        )
        .map_err(|e| format!("{} can't be written: {e}", into.display()))
    }

    /// The frame at `seconds`, in memory, for cropping on.
    pub fn frame_bitmap(source: &Path, seconds: f64) -> Result<Bitmap, String> {
        let png = grab(source, seconds, "capture a video frame", &[])?.ok_or(LOST)?;
        decoded(&png).ok_or_else(|| LOST.into())
    }

    const LOST: &str = "Couldn't capture that video frame.";

    /// `count` frames spread evenly through the video, each `height` pixels
    /// tall, for the trim bar's filmstrip. One that can't be read is left out.
    pub fn filmstrip(source: &Path, count: usize, height: f64) -> Result<Vec<Bitmap>, String> {
        let said = probed(source, "format=duration")?;
        let length = said
            .and_then(|said| number(&said, "duration"))
            .filter(|length| *length > 0.)
            .ok_or("Couldn't read the video's length.")?;
        let slot = length / count as f64;
        let scale = format!("scale=-2:{height}");
        let mut frames = Vec::with_capacity(count);
        for at in 0..count {
            let seconds = slot * (at as f64 + 0.5);
            let png = grab(source, seconds, "build a filmstrip", &["-vf", &scale])?;
            frames.extend(png.as_deref().and_then(decoded));
        }
        Ok(frames)
    }

    fn grab(
        source: &Path,
        seconds: f64,
        job: &str,
        filter: &[&str],
    ) -> Result<Option<Vec<u8>>, String> {
        let from = format!("{:.3}", seconds.max(0.));
        let png = ["-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "-"];
        let output = [filter, &png].concat();
        printed("ffmpeg", job, ["-ss", &from, "-i"], source, &output)
    }

    fn decoded(png: &[u8]) -> Option<Bitmap> {
        let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
        Some(bgra(image, u32::MAX))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_turned_video_is_read_and_edited_as_it_plays() {
        let dir = tempfile::tempdir().unwrap();
        // Stored 64 by 36, flagged to play turned a quarter, so 36 by 64.
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rotated.mp4");
        assert_eq!(size(&source).unwrap(), (36., 64.));
        let frame = frame_bitmap(&source, 0.1).unwrap();
        assert_eq!((frame.width, frame.height), (36, 64));
        let strip = filmstrip(&source, 3, 32.).unwrap();
        assert!(!strip.is_empty() && strip.iter().all(|frame| frame.width < frame.height));

        let out = dir.path().join("out.mp4");
        let rect = Rect {
            x: 0.,
            y: 0.,
            width: 31.,
            height: 20.,
        };
        let recipe = [
            Clip::Trim {
                start: 0.,
                end: 0.3,
            },
            Clip::Crop { rect },
            Clip::Rotate { quarter_turns: 1 },
            Clip::Mute,
        ];
        export(&source, &recipe, &out, &|| false).unwrap();
        assert_eq!(size(&out).unwrap(), (20., 30.));

        let backwards = [Clip::Trim { start: 2., end: 1. }];
        assert_eq!(
            export(&source, &backwards, &out, &|| false).unwrap_err(),
            "A trim's end must come after its start."
        );
    }
}
