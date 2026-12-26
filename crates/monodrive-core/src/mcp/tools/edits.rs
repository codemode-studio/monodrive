//! Editing files: edit_image and edit_video.

use super::{Call, local_one};
use crate::edits;
use crate::mcp::contract::{Change, Reply, ToolError};
use crate::mcp::session::Session;
use crate::ops::{self, Request};
use schemars::JsonSchema;
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditImage {
    path: String,
    steps: Vec<edits::Step>,
    #[serde(default)]
    replace: bool,
    request_id: Option<String>,
}

impl Call for EditImage {
    type Out = Change;

    fn run(self, session: &mut Session) -> Result<Reply<Change>, ToolError> {
        let path = local_one(&self.path, "edit_image")?;
        let extension = edits::picture_extension(&path);
        let steps = self.steps;
        save_edit(
            session,
            &path,
            &extension,
            self.replace,
            self.request_id.as_deref(),
            |source, into| flatten(source, &steps, into),
        )
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditVideo {
    path: String,
    steps: edits::VideoRecipe,
    #[serde(default)]
    replace: bool,
    request_id: Option<String>,
}

impl Call for EditVideo {
    type Out = Change;

    fn run(self, session: &mut Session) -> Result<Reply<Change>, ToolError> {
        let path = local_one(&self.path, "edit_video")?;
        let extension = edits::video_extension(&path);
        let steps = self.steps;
        save_edit(
            session,
            &path,
            &extension,
            self.replace,
            self.request_id.as_deref(),
            |source, into| export(source, &steps, into),
        )
    }
}

#[cfg(target_os = "macos")]
fn flatten(source: &Path, steps: &[edits::Step], into: &Path) -> Result<(), String> {
    edits::flatten(source, steps, into).map(|_| ())
}

#[cfg(target_os = "macos")]
fn export(source: &Path, steps: &edits::VideoRecipe, into: &Path) -> Result<(), String> {
    edits::export(source, steps, into, &|| false)
}

/// Not offered where editing isn't here; see `Tool::is_here`.
#[cfg(not(target_os = "macos"))]
fn flatten(_: &Path, _: &[edits::Step], _: &Path) -> Result<(), String> {
    Err("edit_image isn't available on this platform.".into())
}

#[cfg(not(target_os = "macos"))]
fn export(_: &Path, _: &edits::VideoRecipe, _: &Path) -> Result<(), String> {
    Err("edit_video isn't available on this platform.".into())
}

/// Writes the edit under a hidden name, then has the owner put it in place.
/// Refused first if agents may not change files, so nothing's written.
fn save_edit(
    session: &mut Session,
    source: &Path,
    extension: &str,
    replace: bool,
    request_id: Option<&str>,
    write: impl FnOnce(&Path, &Path) -> Result<(), String>,
) -> Result<Reply<Change>, ToolError> {
    session.can_change()?;
    let opened = ops::Opened::read(source)?;
    let folder = source
        .parent()
        .ok_or_else(|| ToolError::invalid("That file has no folder."))?;
    let prepared = edits::prepared_path(folder, extension);
    let saved = write(source, &prepared)
        .map_err(ToolError::from)
        .and_then(|()| {
            let save = if replace {
                ops::SaveTo::Replace
            } else {
                ops::SaveTo::Copy
            };
            session.change(
                Request::SaveEdit {
                    source: opened,
                    prepared: prepared.clone(),
                    save,
                },
                request_id,
            )
        });
    // Already moved when it worked, so this only clears a failed one.
    edits::discard(&prepared);
    saved
}
