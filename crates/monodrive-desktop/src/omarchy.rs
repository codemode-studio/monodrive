//! The Omarchy desktop's theme as Blood's preset wears it.

use monodrive_core::omarchy::{self, Color, Watching};
use serde::Serialize;

#[derive(Serialize)]
pub(crate) struct Theme {
    light: bool,
    surface: u32,
    content: u32,
    accent: u32,
    selection: u32,
    corners: Option<u32>,
    font: Option<String>,
    /// In the order of `Syntax` in `app/palettes.blood`.
    syntax: [u32; 11],
}

/// The theme Omarchy applied, or None off Omarchy.
pub(crate) fn read() -> Option<Theme> {
    let colors = omarchy::colors()?;
    let text = colors.foreground;
    let or = |color: Option<Color>, fallback: Option<Color>| color.or(fallback).unwrap_or(text).0;
    Some(Theme {
        light: colors.light(),
        surface: colors.background.0,
        content: text.0,
        accent: colors.accent.0,
        selection: colors.selection().0,
        corners: omarchy::corners(),
        font: omarchy::font(),
        syntax: [
            or(colors.magenta, None),
            or(colors.blue, None),
            or(colors.green, None),
            or(colors.cyan, None),
            or(colors.red, None),
            or(colors.orange, colors.yellow),
            or(colors.muted, None),
            or(colors.bright_blue, colors.blue),
            or(colors.yellow, None),
            or(colors.bright_red, colors.red),
            or(colors.bright_magenta, colors.magenta),
        ],
    })
}

/// Hands `changed` the theme each time the desktop's changes.
pub(crate) fn watch(changed: impl Fn(Option<Theme>) + Send + Sync + 'static) -> Option<Watching> {
    omarchy::watch(move || changed(read()))
}

/// Applies `family` as the Linux text renderer's UI font (empty restores desktop default).
pub(crate) fn set_font(family: &str) {
    #[cfg(not(test))]
    {
        unsafe extern "C" {
            fn monodrive_ui_font(family: *const std::ffi::c_char);
        }
        let cleaned = family.replace('\0', "");
        if let Ok(name) = std::ffi::CString::new(cleaned) {
            unsafe { monodrive_ui_font(name.as_ptr()) };
        }
    }
    #[cfg(test)]
    let _ = family;
}
