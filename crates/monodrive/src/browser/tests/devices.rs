//! Phones and cameras in the window. Each is a made-up one over a temp folder,
//! so nothing here asks for a real device.

use super::drag::{carry, says};
use super::places::*;
use super::*;
use crate::browser::sidebar::Row;
use crate::commands::{NewFolder, Rename};
use gpui::TestAppContext;
use monodrive_core::remote::devices::Device;
use monodrive_core::volumes::VolumeKind;

#[gpui::test]
fn a_phone_comes_and_goes_and_opens_without_ways_to_change_it(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let world = world(vec![startup()], cx);
    let photos = world.dir.path().join("phone");
    std::fs::create_dir_all(photos.join("DCIM")).unwrap();
    std::fs::write(photos.join("notes.txt"), "a note").unwrap();
    let (browser, cx) = open(&world, &project, cx);
    assert!(browser.read_with(cx, |b, _| b.sidebar.devices.is_empty()));
    press(cx, "cmd-alt-s");

    let pixel = Device {
        id: "usb-1a2b3c".into(),
        name: "Pixel".into(),
        kind: VolumeKind::Android,
    };
    world.devices.plug_in(pixel, photos);
    world.volumes_changed.try_send(()).unwrap();
    cx.run_until_parked();
    let row = browser.read_with(cx, |b, _| {
        (0..100).find(|row| b.row_at(*row) == Some(Row::Device(0)))
    });
    press_on(cx, &format!("place-{}", row.expect("the phone has a row")));
    let listed = in_pane(&browser, cx, |pane, _| {
        let entries = pane.remote.entries.iter();
        entries.map(|entry| entry.name.clone()).collect::<Vec<_>>()
    });
    assert_eq!(listed, ["DCIM", "notes.txt"]);
    assert_eq!(in_pane(&browser, cx, |pane, cx| pane.title(cx)), "Pixel");
    press(cx, "down");
    let chosen = in_pane(&browser, cx, |pane, _| pane.remote_chosen().len());
    assert_eq!(chosen, 1);
    let changes = cx.update(|window, cx| {
        window.is_action_available(&NewFolder, cx) || window.is_action_available(&Rename, cx)
    });
    assert!(!changes, "nothing on a phone changes");
    let local = browser.read_with(cx, |b, _| b.tabs[b.active].pane.clone());
    let from = local.read_with(cx, |pane, _| pane.list_bounds.get().origin);
    let dcim = center(cx, "remote-row-0");
    carry(
        from + gpui::point(gpui::px(60.), gpui::px(14.)),
        dcim,
        "",
        cx,
    );
    let said = says(&browser, cx);
    assert!(
        !said.is_some_and(|said| said.starts_with("Copy")),
        "a phone takes no drops"
    );
    cx.simulate_mouse_up(dcim, gpui::MouseButton::Left, gpui::Modifiers::default());

    world.devices.unplug("usb-1a2b3c");
    world.volumes_changed.try_send(()).unwrap();
    cx.run_until_parked();
    assert!(!in_pane(&browser, cx, |pane, _| pane.showing_remote()));
    assert_eq!(
        toast(&browser, cx).map(|(said, ..)| said),
        Some("Pixel was disconnected.".into())
    );
}
