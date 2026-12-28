//! Edits a picture, video or sound for the window's preview, which
//! `monodrive_core::edits` makes and the operation owner puts in place.

use super::{Answer, Run, json};
use crate::details::{self, Picture};
use image::{RgbaImage, imageops};
use monodrive_core::{
    Origin,
    edits::{self, Clip, Step},
    ops::{Opened, Request, SaveTo},
    thumbnails::Bitmap,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
pub(super) enum Ask {
    /// The file as an edit begins, which a save checks it still is.
    Open { path: PathBuf },
    Render {
        path: PathBuf,
        steps: Vec<Step>,
        /// The longer side to shrink it to, unless it's 0.
        max_edge: u32,
    },
    SavePicture {
        path: PathBuf,
        opened: String,
        steps: Vec<Step>,
        save: SaveTo,
    },
    SaveMedia {
        path: PathBuf,
        opened: String,
        clips: Vec<Clip>,
        audio_only: bool,
        save: SaveTo,
    },
    /// Saves the frame at `seconds` as a picture beside the video.
    SaveFrame {
        path: PathBuf,
        opened: String,
        seconds: f64,
    },
    /// The frame at `seconds`, turned as the edit has it.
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
struct Begun {
    opened: String,
    width: u32,
    height: u32,
}

impl Ask {
    pub(super) fn answer(self, run: &Run) -> Answer {
        match self {
            Self::Open { path } => {
                let opened = Opened::read(&path)?;
                let (width, height) = details::dimensions(&path).unwrap_or_default();
                json(&Begun {
                    opened: serde_json::to_string(&opened).map_err(|e| e.to_string())?,
                    width,
                    height,
                })
            }
            Self::Render {
                path,
                steps,
                max_edge,
            } => {
                let picture = edits::render(&path, &steps)?;
                let size = (picture.width, picture.height);
                Ok(pixels(size, shown(shrunk(picture, max_edge)?)?))
            }
            Self::SavePicture {
                path,
                opened,
                steps,
                save,
            } => {
                let extension = chosen(&save).unwrap_or_else(|| edits::picture_extension(&path));
                saved(run, &path, &opened, save, &extension, |into| {
                    edits::flatten(&path, &steps, into).map(|_| ())
                })
            }
            Self::SaveMedia {
                path,
                opened,
                clips,
                audio_only,
                save,
            } => {
                let cancelled = || run.progress.is_cancelled();
                let own = || match path.extension() {
                    Some(own) if audio_only => own.to_string_lossy().into_owned(),
                    None if audio_only => "m4a".into(),
                    _ => edits::video_extension(&path),
                };
                let extension = chosen(&save).unwrap_or_else(own);
                saved(run, &path, &opened, save, &extension, |into| {
                    if audio_only {
                        edits::export_audio(&path, &clips, into, &cancelled)
                    } else {
                        edits::export(&path, &clips, into, &cancelled)
                    }
                })
            }
            Self::SaveFrame {
                path,
                opened,
                seconds,
            } => saved(run, &path, &opened, SaveTo::Copy, "png", |into| {
                edits::frame(&path, seconds, into)
            }),
            Self::FreezeFrame {
                path,
                seconds,
                turns,
            } => {
                let frame = shown(edits::frame_bitmap(&path, seconds)?)?;
                let frame = match turns.rem_euclid(4) {
                    1 => imageops::rotate90(&frame),
                    2 => imageops::rotate180(&frame),
                    3 => imageops::rotate270(&frame),
                    _ => frame,
                };
                Ok(pixels(frame.dimensions(), frame))
            }
            Self::Filmstrip {
                path,
                count,
                height,
            } => {
                let height = height.clamp(24, 96);
                let frames = edits::filmstrip(&path, count.clamp(3, 24), f64::from(height))?;
                let strip = strip(frames, height)?;
                Ok(pixels(strip.dimensions(), strip))
            }
        }
    }
}

/// The extension of the name someone chose to save as.
fn chosen(save: &SaveTo) -> Option<String> {
    let SaveTo::As { path } = save else {
        return None;
    };
    path.extension()
        .map(|extension| extension.to_string_lossy().into_owned())
}

/// Has `write` make the edited file under a hidden name beside where it's
/// going, then the owner put it in place.
fn saved(
    run: &Run,
    path: &Path,
    opened: &str,
    save: SaveTo,
    extension: &str,
    write: impl FnOnce(&Path) -> Result<(), String>,
) -> Answer {
    let source: Opened = serde_json::from_str(opened)
        .map_err(|_| "Couldn’t read the opened file state.".to_string())?;
    let beside = match &save {
        SaveTo::As { path } => path,
        SaveTo::Copy | SaveTo::Replace => path,
    };
    let folder = beside.parent().ok_or("That file has no folder.")?;
    let prepared = edits::prepared_path(folder, extension);
    let done = write(&prepared).and_then(|()| {
        // The last moment Cancel can still mean nothing happened.
        if run.progress.is_cancelled() {
            return Err("cancelled".into());
        }
        let request = Request::SaveEdit {
            source,
            prepared: prepared.clone(),
            save,
        };
        run.with_client(|owner| owner.submit(Origin::Window, request))
    });
    // Moved already when it worked, so this only clears a failure.
    edits::discard(&prepared);
    json(&done?)
}

fn shrunk(picture: Bitmap, side: u32) -> Result<Bitmap, String> {
    if side == 0 || picture.width.max(picture.height) <= side {
        return Ok(picture);
    }
    let picture = RgbaImage::from_raw(picture.width, picture.height, picture.bytes)
        .ok_or("Couldn't draw the picture.")?;
    let small = image::DynamicImage::from(picture)
        .thumbnail(side, side)
        .into_rgba8();
    Ok(Bitmap {
        width: small.width(),
        height: small.height(),
        bytes: small.into_raw(),
    })
}

/// `picture` as a window uploads it.
fn shown(picture: Bitmap) -> Result<RgbaImage, String> {
    details::from_bitmap(picture)
        .and_then(
            |Picture {
                 width,
                 height,
                 rgba,
             }| RgbaImage::from_raw(width, height, rgba),
        )
        .ok_or_else(|| "Couldn't draw the picture.".into())
}

/// `frames` side by side.
fn strip(frames: Vec<Bitmap>, height: u32) -> Result<RgbaImage, String> {
    let frames = frames
        .into_iter()
        .map(shown)
        .collect::<Result<Vec<_>, _>>()?;
    let width = frames.iter().map(RgbaImage::width).sum();
    if width == 0 {
        return Err("Couldn't build the filmstrip.".into());
    }
    let mut strip = RgbaImage::new(width, height);
    let mut across = 0;
    for frame in &frames {
        imageops::replace(&mut strip, frame, i64::from(across), 0);
        across += frame.width();
    }
    Ok(strip)
}

/// What a recipe's coordinates are out of, then the size of what's shown and
/// its pixels, which may have been shrunk.
fn pixels((width, height): (u32, u32), shown: RgbaImage) -> Vec<u8> {
    let sizes = [width, height, shown.width(), shown.height()];
    let mut answer = sizes.map(u32::to_le_bytes).concat();
    answer.append(&mut shown.into_raw());
    answer
}
