use crate::preferences::WindowPlacement;
use gpui::{App, Size, Window};
use monodrive_core::hyprland;

/// Whether a person is looking at the app. Only macOS is asked, so here a
/// notice always goes out.
pub fn in_front() -> bool {
    false
}

/// Leaves an open window's size alone: GPUI can't move a window here, so one
/// resized would grow from its corner off the screen, and a tiled one would
/// be cropped. Default size applies to new windows.
pub(super) fn resize(_part: Size<f32>, _in_place: bool, _window: &mut Window, _cx: &App) {}

/// Whether the desktop tiles windows and lets the app float them instead:
/// Hyprland does.
pub fn tiling() -> bool {
    hyprland::running()
}

/// Has a tiling desktop open the next window as `placement` says.
pub fn place(placement: WindowPlacement) {
    if !tiling() {
        return;
    }
    let float = placement == WindowPlacement::Floating;
    if let Err(error) = hyprland::float_windows(crate::APP_ID, float) {
        eprintln!("monodrive: Hyprland didn't take the window rule: {error}");
    }
}
