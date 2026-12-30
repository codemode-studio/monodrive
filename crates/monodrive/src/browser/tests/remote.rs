//! Saved SFTP servers in the window: the sidebar's rows, a server folder in
//! a pane, Connect to Server, and copies through the owner. Every server is
//! OpenSSH's own `sftp-server` over pipes on a temp folder (`local_sftp`), so
//! nothing here reaches ssh, the network or a real machine.

use super::places::*;
use super::*;
use crate::browser::pane::remote::Listing;
use crate::browser::sidebar::Row;
use crate::browser::*;
use crate::preferences::{Location, LocationName, Preferences};
use crate::system::Link;
use gpui::{TestAppContext, VisualTestContext};
use monodrive_core::remote::RemoteError;
use monodrive_core::remote::devices::made_up::MadeUpDevices;

/// The folder a server starts in: `docs/` holding `inner.md`, `a.txt`, and
/// the hidden `.profile`.
fn far(world: &World) -> PathBuf {
    let far = world.dir.path().canonicalize().unwrap().join("far");
    std::fs::create_dir_all(far.join("docs")).unwrap();
    std::fs::write(far.join("docs/inner.md"), "inner").unwrap();
    std::fs::write(far.join("a.txt"), "remote text").unwrap();
    std::fs::write(far.join(".profile"), "").unwrap();
    far
}

/// The sidebar's selector for saved server `ix`.
fn server_row(browser: &Entity<Browser>, ix: usize, cx: &mut VisualTestContext) -> String {
    let row = browser.read_with(cx, |b, _| {
        (0..100)
            .find(|row| b.row_at(*row) == Some(Row::Server(ix)))
            .expect("the server has a row")
    });
    format!("place-{row}")
}

/// The server folder's rows, and the selected ones.
fn listed(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> (Vec<String>, Vec<String>) {
    in_pane(browser, cx, |pane, _| {
        let rows = pane.remote.entries.iter().map(|e| e.name.clone()).collect();
        let selected = pane
            .remote_chosen()
            .iter()
            .filter_map(|path| path.name().map(str::to_owned))
            .collect();
        (rows, selected)
    })
}

fn listing(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> Listing {
    in_pane(browser, cx, |pane, _| pane.remote.listing.clone())
}

fn link(id: &str, cx: &mut VisualTestContext) -> Option<Link> {
    cx.update(|_, cx| crate::system::link(id, cx).cloned())
}

#[gpui::test]
fn a_saved_server_opens_in_the_pane_and_back_leaves_it(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    let far = far(&world);
    let start = far.display().to_string();
    world
        .store
        .add_remote("box.example", Some("box"), Some(&start))
        .unwrap();
    let (browser, cx) = open(&world, &project, cx);
    let row = server_row(&browser, 0, cx);
    press_on(cx, &row);
    // It connected and read its start folder alone, folders first, without
    // the hidden file.
    assert_eq!(link("box", cx), Some(Link::Connected));
    assert_eq!(listed(&browser, cx).0, ["docs", "a.txt"]);
    assert_eq!(in_pane(&browser, cx, |pane, cx| pane.title(cx)), "far");
    assert!(in_pane(&browser, cx, |pane, _| pane.showing_remote()));
    // Nothing local is on screen, so nothing local can be chosen.
    assert!(shown(&browser, cx).0.is_empty());
    // Into a folder, up again with the folder selected, and Back through it.
    press(cx, "down cmd-down");
    assert_eq!(listed(&browser, cx).0, ["inner.md"]);
    assert!(in_pane(&browser, cx, |pane, _| pane.can_go_up()));
    click(cx, "up");
    assert_eq!(
        listed(&browser, cx),
        (vec!["docs".into(), "a.txt".into()], vec!["docs".into()])
    );
    press(cx, "cmd-[");
    assert_eq!(listed(&browser, cx).0, ["inner.md"]);
    press(cx, "cmd-up");
    assert_eq!(
        listed(&browser, cx),
        (vec!["docs".into(), "a.txt".into()], vec!["docs".into()])
    );
    press(cx, "cmd-[");
    assert_eq!(listed(&browser, cx).0, ["inner.md"]);
    press(cx, "cmd-[ cmd-[");
    assert!(!in_pane(&browser, cx, |pane, _| pane.showing_remote()));
    assert_eq!(shown(&browser, cx).0, ["docs", "zeta", "a.txt"]);
    // Forward comes back to the server, where it was.
    press(cx, "cmd-]");
    assert_eq!(listed(&browser, cx).0, ["docs", "a.txt"]);
    // Show Hidden Files lists the dotfile.
    press(cx, "cmd->");
    assert_eq!(listed(&browser, cx).0, ["docs", ".profile", "a.txt"]);
    // The last row, selected, goes from the server; ⇧ extends from what's left.
    press(cx, "down down down");
    assert_eq!(listed(&browser, cx).1, ["a.txt"]);
    // Copy Path names it as agents do, and says so.
    press(cx, "cmd-alt-c");
    assert_eq!(copied(cx), format!("box:{start}/a.txt"));
    assert_eq!(
        toast(&browser, cx),
        Some(("Copied the path of \"a.txt\"".into(), false, false))
    );
    std::fs::rename(far.join("a.txt"), far.join("docs/a.txt")).unwrap();
    on_pane(&browser, cx, |pane, cx| pane.list(true, cx));
    cx.run_until_parked();
    press(cx, "shift-up");
    assert_eq!(listed(&browser, cx).0, ["docs", ".profile"]);
    press(cx, "shift-up");
    assert_eq!(listed(&browser, cx).1, ["docs", ".profile"]);
    press(cx, "cmd-alt-c");
    assert_eq!(
        copied(cx),
        format!("box:{start}/docs\nbox:{start}/.profile")
    );
    assert_eq!(
        toast(&browser, cx),
        Some(("Copied 2 paths".into(), false, false))
    );
    // A folder that lands above them moves their rows, not where ⇧ works from.
    std::fs::create_dir(far.join("c")).unwrap();
    on_pane(&browser, cx, |pane, cx| pane.list(true, cx));
    cx.run_until_parked();
    press(cx, "shift-up");
    assert_eq!(listed(&browser, cx).1, ["c", "docs", ".profile"]);
    // Go › AirDrop leaves the server for the AirDrop page.
    #[cfg(target_os = "macos")]
    {
        press(cx, "cmd-shift-r");
        assert!(in_pane(&browser, cx, |pane, _| pane.showing_airdrop()));
    }
}

#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn space_on_a_server_file_downloads_it_into_the_pane_preview(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    let far = far(&world);
    let start = far.display().to_string();
    world
        .store
        .add_remote("box.example", Some("box"), Some(&start))
        .unwrap();
    let (browser, cx) = open(&world, &project, cx);
    let row = server_row(&browser, 0, cx);
    press_on(cx, &row);
    let previewed = |cx: &mut VisualTestContext| {
        browser.read_with(cx, |browser, _| {
            let preview = browser.preview.as_ref()?;
            let (path, _) = preview.items.first()?;
            Some(std::fs::read_to_string(path).unwrap())
        })
    };
    press(cx, "down down space");
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(previewed(cx).as_deref(), Some("remote text"));
    // Drawn in the server folder's place.
    assert!(cx.debug_bounds("preview-name").is_some());
    // Space again plays or pauses there rather than fetching it again.
    let view = |cx: &mut VisualTestContext| {
        browser.read_with(cx, |browser, _| {
            browser
                .previewing
                .as_ref()
                .map(|(_, view)| view.entity_id())
        })
    };
    let open = view(cx);
    press(cx, "space");
    cx.run_until_parked();
    assert_eq!(view(cx), open);
    // It isn't the selection's, so moving the selection keeps it, and Esc
    // closes it.
    press(cx, "up");
    assert_eq!(previewed(cx).as_deref(), Some("remote text"));
    press(cx, "escape");
    assert_eq!(previewed(cx), None);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("preview-name").is_none());
    // Another of the server's folders closes it.
    press(cx, "down space");
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(previewed(cx).as_deref(), Some("remote text"));
    press(cx, "cmd-up");
    cx.run_until_parked();
    assert!(in_pane(&browser, cx, |pane, _| pane.showing_remote()));
    assert_eq!(previewed(cx), None);
}

/// The text on the clipboard.
fn copied(cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default()
}

#[gpui::test]
fn a_server_that_wont_connect_says_why_in_the_pane_and_the_sidebar(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    world
        .store
        .add_remote("changed.example", Some("moved"), None)
        .unwrap();
    let (browser, cx) = open(&world, &project, cx);
    let row = server_row(&browser, 0, cx);
    press_on(cx, &row);
    let changed = RemoteError::HostKeyChanged("changed.example".into());
    assert_eq!(listing(&browser, cx), Listing::Failed(changed.clone()));
    assert_eq!(link("moved", cx), Some(Link::Failed(changed)));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("remote-failed").is_some());
    let why = row.replace("place", "source-failed");
    assert!(cx.debug_bounds(why.leak()).is_some());
    // Back leaves it for the folder it was opened from.
    press(cx, "cmd-[");
    assert_eq!(shown(&browser, cx).0, ["docs", "zeta", "a.txt"]);
}

#[gpui::test]
fn disconnecting_waits_to_be_asked_and_forgetting_leaves_the_server_alone(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    let far = far(&world);
    let start = far.display().to_string();
    world
        .store
        .add_remote("box.example", Some("box"), Some(&start))
        .unwrap();
    let (browser, cx) = open(&world, &project, cx);
    let row = server_row(&browser, 0, cx);
    press_on(cx, &row);
    assert_eq!(listed(&browser, cx).0, ["docs", "a.txt"]);
    // The row's Eject disconnects; the pane says so and doesn't reconnect.
    press_on(cx, "server-disconnect-0");
    assert_eq!(link("box", cx), None);
    assert_eq!(listing(&browser, cx), Listing::Disconnected);
    assert!(in_pane(&browser, cx, |pane, _| !pane.can_go_up()));
    let connected = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| cx.global::<Places>().remote.is_connected("box"))
    };
    assert!(!connected(cx));
    press_on(cx, "remote-retry");
    assert_eq!(listed(&browser, cx).0, ["docs", "a.txt"]);
    assert!(connected(cx));
    // Remove from Sidebar on its row forgets it, and only that.
    let ix: usize = row.trim_start_matches("place-").parse().unwrap();
    browser.update_in(cx, |b, window, cx| {
        b.sidebar_cursor = ix;
        window.focus(&b.sidebar_focus, cx);
        cx.notify();
    });
    cx.run_until_parked();
    press(cx, "cmd-backspace");
    assert_eq!(world.store.remotes(), Ok(Vec::new()));
    assert!(!connected(cx));
    assert!(far.join("a.txt").exists() && far.join("docs/inner.md").exists());
    assert_eq!(browser.read_with(cx, |b, _| b.sidebar.remotes.len()), 0);
}

#[gpui::test]
fn a_server_goes_by_the_name_it_was_given_and_keeps_its_id(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let world = world(vec![startup()], cx);
    world
        .store
        .add_remote("box.example", Some("box"), None)
        .unwrap();
    let (browser, cx) = open(&world, &project, cx);
    let row = server_row(&browser, 0, cx);
    let at = center(cx, &row);
    right_click(cx, at);
    assert!(menu(&browser, cx).unwrap().0.contains(&"Rename Location"));
    press(cx, "escape");
    cx.dispatch_action(RenameLocation);
    cx.simulate_input("PC");
    press(cx, "enter");
    let names = cx.update(|_, cx| cx.global::<Preferences>().location_names.clone());
    assert_eq!(
        names,
        [LocationName {
            name: "PC".into(),
            location: Location::Server("box".into()),
        }]
    );
    assert_eq!(
        world.store.remote("box").map(|source| source.id),
        Ok("box".into())
    );
}

#[gpui::test]
fn forgetting_a_server_above_the_keys_leaves_them_on_theirs(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let world = world(vec![startup()], cx);
    for id in ["one", "two", "three"] {
        let host = format!("{id}.example");
        world.store.add_remote(&host, Some(id), None).unwrap();
    }
    let (browser, cx) = open(&world, &project, cx);
    let row = server_row(&browser, 1, cx);
    let ix: usize = row.trim_start_matches("place-").parse().unwrap();
    browser.update(cx, |b, cx| {
        b.sidebar_cursor = ix;
        b.forget_server("one", cx);
    });
    cx.run_until_parked();
    let on = browser.read_with(cx, |b, _| match b.row_at(b.sidebar_cursor) {
        Some(Row::Server(at)) => Some(b.sidebar.remotes[at].id.clone()),
        _ => None,
    });
    assert_eq!(on.as_deref(), Some("two"));
}

#[gpui::test]
fn the_palette_opens_a_server_and_disconnects_a_connected_one(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    let far = far(&world);
    let start = far.display().to_string();
    world
        .store
        .add_remote("box.example", Some("box"), Some(&start))
        .unwrap();
    let (browser, cx) = open(&world, &project, cx);
    let about = |view: &Entity<crate::palette::PaletteView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| {
            v.rows[v.active.unwrap()]
                .subtitle
                .as_ref()
                .map(ToString::to_string)
        })
    };
    press(cx, "cmd-k");
    let view = palette(&browser, cx);
    type_in(cx, "remote");
    press(cx, "enter");
    assert_eq!(under_keys(&view, cx).as_deref(), Some("box"));
    assert_eq!(
        about(&view, cx).as_deref(),
        Some("Not connected · box.example")
    );
    press(cx, "enter");
    assert_eq!(listed(&browser, cx).0, ["docs", "a.txt"]);
    press(cx, "cmd-k");
    let view = palette(&browser, cx);
    type_in(cx, "remote");
    press(cx, "enter");
    assert_eq!(about(&view, cx).as_deref(), Some("Connected · box.example"));
    press(cx, "cmd-e");
    assert_eq!(link("box", cx), None);
    assert_eq!(listing(&browser, cx), Listing::Disconnected);
    assert_eq!(
        about(&view, cx).as_deref(),
        Some("Not connected · box.example")
    );
}

#[gpui::test]
fn connect_to_server_saves_an_sftp_server_only_once_it_connects(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    let far = far(&world);
    let (browser, cx) = open(&world, &project, cx);
    press(cx, "cmd-shift-k");
    type_in(cx, "sftp://changed.example/srv");
    press(cx, "enter");
    let error = browser.read_with(cx, |b, cx| match &b.sheet {
        Some(Sheet::Connect(view)) => view.read(cx).error.clone(),
        _ => None,
    });
    assert!(error.unwrap().contains("host key changed"));
    assert_eq!(world.store.remotes(), Ok(Vec::new()));
    press(cx, "cmd-a backspace");
    type_in(cx, &format!("sftp://me@box{}", far.display()));
    press(cx, "enter");
    assert!(browser.read_with(cx, |b, _| b.sheet.is_none()));
    let saved = world.store.remotes().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(
        (saved[0].host.as_str(), saved[0].start.as_deref()),
        ("me@box", Some(far.to_str().unwrap()))
    );
    assert_eq!(listed(&browser, cx).0, ["docs", "a.txt"]);
}

#[gpui::test]
fn new_folder_and_rename_change_the_server_and_never_replace(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    let far = far(&world);
    let start = far.display().to_string();
    world
        .store
        .add_remote("box.example", Some("box"), Some(&start))
        .unwrap();
    let (browser, cx) = open(&world, &project, cx);
    let row = server_row(&browser, 0, cx);
    press_on(cx, &row);
    press(cx, "cmd-shift-n");
    assert!(far.join("untitled folder").is_dir());
    // Its name is being edited; a name that's taken is refused in place.
    press(cx, "cmd-a");
    type_in(cx, "docs");
    press(cx, "enter");
    assert!(far.join("untitled folder").is_dir());
    let said = in_pane(&browser, cx, |pane, _| {
        pane.remote.renaming.as_ref().and_then(|r| r.error.clone())
    });
    assert!(said.unwrap().contains("already exists"));
    press(cx, "cmd-a");
    type_in(cx, "made");
    press(cx, "enter");
    assert!(far.join("made").is_dir() && !far.join("untitled folder").exists());
    assert_eq!(listed(&browser, cx).1, ["made"]);
    // Move to Trash has nothing to run on a server.
    let trash = cx.update(|window, cx| window.is_action_available(&MoveToTrash, cx));
    assert!(!trash);
}

#[gpui::test]
fn a_phone_comes_and_goes_and_opens_without_ways_to_change_it(cx: &mut TestAppContext) {
    use crate::commands::{NewFolder, Rename};
    use monodrive_core::remote::devices::Device;
    use monodrive_core::volumes::VolumeKind;
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    let photos = far(&world);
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
    assert_eq!(listed(&browser, cx).0, ["docs", "a.txt"]);
    assert_eq!(in_pane(&browser, cx, |pane, cx| pane.title(cx)), "Pixel");
    press(cx, "down");
    assert_eq!(listed(&browser, cx).1, ["docs"]);
    let changes = cx.update(|window, cx| {
        window.is_action_available(&NewFolder, cx) || window.is_action_available(&Rename, cx)
    });
    assert!(!changes, "nothing on a phone changes");
    let local = browser.read_with(cx, |b, _| b.tabs[b.active].pane.clone());
    let from = local.read_with(cx, |pane, _| pane.list_bounds.get().origin);
    let docs = center(cx, "remote-row-0");
    super::drag::carry(
        from + gpui::point(gpui::px(60.), gpui::px(14.)),
        docs,
        "",
        cx,
    );
    let said = super::drag::says(&browser, cx);
    assert!(
        !said.is_some_and(|said| said.starts_with("Copy")),
        "a phone takes no drops"
    );
    cx.simulate_mouse_up(docs, gpui::MouseButton::Left, gpui::Modifiers::default());

    world.devices.unplug("usb-1a2b3c");
    world.volumes_changed.try_send(()).unwrap();
    cx.run_until_parked();
    assert!(!in_pane(&browser, cx, |pane, _| pane.showing_remote()));
    assert_eq!(
        toast(&browser, cx).map(|(said, ..)| said),
        Some("Pixel was disconnected.".into())
    );
}

#[gpui::test]
fn copy_to_other_pane_downloads_from_a_server_and_uploads_to_one(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    let far = far(&world);
    let start = far.display().to_string();
    world
        .store
        .add_remote("box.example", Some("box"), Some(&start))
        .unwrap();
    // An owner whose saved list is the window's, reaching the same servers.
    let real = world.dir.path().canonicalize().unwrap();
    let paths = ops::Paths {
        state: real.join("state"),
        settings: real.join("support/settings.json"),
        trash: real.join("Trash"),
    };
    let serve = |cx: &mut VisualTestContext| {
        let owner = ops::Owner::bind_with(
            paths.clone(),
            local_sftp(&[]),
            Arc::new(MadeUpDevices::default()),
        )
        .unwrap();
        let serving = std::thread::spawn(move || owner.serve());
        let client = ops::Client::new(paths.clone(), None);
        cx.update(|_, cx| cx.set_global(Operations(Arc::new(Mutex::new(client)))));
        serving
    };
    // The window lets go, and the owner ends once its jobs are done.
    let finish = |serving: std::thread::JoinHandle<std::io::Result<()>>,
                  cx: &mut VisualTestContext| {
        cx.update(|_, cx| drop(cx.remove_global::<Operations>()));
        serving.join().unwrap().unwrap();
    };
    std::fs::write(far.join("notes.md"), "from the server").unwrap();
    std::fs::write(project.join("up.txt"), "from this Mac").unwrap();
    let (browser, cx) = open(&world, &project, cx);
    press(cx, "cmd-alt-s");
    let row = server_row(&browser, 0, cx);
    press_on(cx, &row);
    assert_eq!(listed(&browser, cx).0, ["docs", "a.txt", "notes.md"]);

    let serving = serve(cx);
    press(cx, "down down down");
    assert_eq!(listed(&browser, cx).1, ["notes.md"]);
    press(cx, "alt-f5");
    finish(serving, cx);
    assert_eq!(
        std::fs::read_to_string(project.join("notes.md"))
            .ok()
            .as_deref(),
        Some("from the server")
    );
    // Moving off a server isn't offered: there's no Trash to recover from.
    let moves = cx.update(|window, cx| window.is_action_available(&MoveToOtherPane, cx));
    assert!(!moves);

    // From the local pane, a file goes up into the server's folder.
    let local = browser.read_with(cx, |b, _| b.tabs[b.active].pane.clone());
    local.update_in(cx, |pane, window, cx| pane.focus_list(window, cx));
    local.update(cx, |pane, cx| pane.reload(cx));
    cx.run_until_parked();
    let serving = serve(cx);
    press(cx, "down down down down down");
    assert_eq!(shown(&browser, cx).1, ["up.txt"]);
    let moves = cx.update(|window, cx| window.is_action_available(&MoveToOtherPane, cx));
    assert!(!moves, "nothing moves onto a server");
    press(cx, "alt-f5");
    finish(serving, cx);
    assert_eq!(
        std::fs::read_to_string(far.join("up.txt")).ok().as_deref(),
        Some("from this Mac")
    );
}

#[gpui::test]
fn dragging_between_a_server_and_a_local_pane_copies_and_never_moves(cx: &mut TestAppContext) {
    use super::drag::{carry, hover, says};
    use gpui::MouseButton;
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    let far = far(&world);
    let start = far.display().to_string();
    world
        .store
        .add_remote("box.example", Some("box"), Some(&start))
        .unwrap();
    std::fs::write(far.join("b.md"), "b").unwrap();
    std::fs::write(far.join("notes.md"), "from the server").unwrap();
    std::fs::write(project.join("up.txt"), "from this Mac").unwrap();
    let real = world.dir.path().canonicalize().unwrap();
    let paths = ops::Paths {
        state: real.join("state"),
        settings: real.join("support/settings.json"),
        trash: real.join("Trash"),
    };
    let serve = |cx: &mut VisualTestContext| {
        let owner = ops::Owner::bind_with(
            paths.clone(),
            local_sftp(&[]),
            Arc::new(MadeUpDevices::default()),
        )
        .unwrap();
        let serving = std::thread::spawn(move || owner.serve());
        let client = ops::Client::new(paths.clone(), None);
        cx.update(|_, cx| cx.set_global(Operations(Arc::new(Mutex::new(client)))));
        serving
    };
    let finish = |serving: std::thread::JoinHandle<std::io::Result<()>>,
                  cx: &mut VisualTestContext| {
        cx.update(|_, cx| drop(cx.remove_global::<Operations>()));
        serving.join().unwrap().unwrap();
    };
    let (browser, cx) = open(&world, &project, cx);
    press(cx, "cmd-alt-s");
    let row = server_row(&browser, 0, cx);
    press_on(cx, &row);
    assert_eq!(
        listed(&browser, cx).0,
        ["docs", "a.txt", "b.md", "notes.md"]
    );
    let local = browser.read_with(cx, |b, _| b.tabs[b.active].pane.clone());
    let into_local = local.read_with(cx, |pane, _| pane.list_bounds.get().center());

    // Down: ⌘ adds the row a drag starts on to the selection, as a click
    // would, and asks for a move. It copies.
    let serving = serve(cx);
    press_on(cx, "remote-row-2");
    let notes = center(cx, "remote-row-3");
    carry(notes, into_local, "cmd", cx);
    assert_eq!(listed(&browser, cx).1, ["b.md", "notes.md"]);
    assert_eq!(
        says(&browser, cx).as_deref(),
        Some("Copy 2 items to project")
    );
    cx.simulate_mouse_up(into_local, MouseButton::Left, with("cmd"));
    finish(serving, cx);
    assert_eq!(
        std::fs::read_to_string(project.join("notes.md"))
            .ok()
            .as_deref(),
        Some("from the server")
    );
    assert!(project.join("b.md").exists());
    assert!(far.join("notes.md").exists(), "nothing moves off a server");

    // Over its own folder it takes nothing.
    let below = center(cx, "remote-row-3") + gpui::point(gpui::px(0.), gpui::px(120.));
    carry(center(cx, "remote-row-3"), below, "", cx);
    assert_eq!(says(&browser, cx).as_deref(), Some("Already in far on box"));
    press(cx, "escape");
    cx.simulate_mouse_up(below, MouseButton::Left, with(""));

    // Up: a file here onto a folder on the server.
    local.update_in(cx, |pane, window, cx| {
        pane.focus_list(window, cx);
        pane.reload(cx);
    });
    cx.run_until_parked();
    let names = shown(&browser, cx).0;
    let up = names.iter().position(|name| name == "up.txt").unwrap();
    let serving = serve(cx);
    // Started plainly, which carries it alone: the copies that just landed
    // are selected whenever their job's end is heard, and ⌘ would add this
    // one to them. ⌘ comes down on the way, asking for a move.
    let docs = center(cx, "remote-row-0");
    carry(super::row(&browser, up, cx), docs, "", cx);
    hover(docs, "cmd", cx);
    assert_eq!(
        says(&browser, cx).as_deref(),
        Some("Copy up.txt to docs on box")
    );
    cx.simulate_mouse_up(docs, MouseButton::Left, with("cmd"));
    finish(serving, cx);
    assert_eq!(
        std::fs::read_to_string(far.join("docs/up.txt"))
            .ok()
            .as_deref(),
        Some("from this Mac")
    );
    assert!(
        project.join("up.txt").exists(),
        "nothing moves onto a server"
    );
}

#[gpui::test]
fn copy_and_paste_transfers_between_a_server_and_a_local_folder(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    let far = far(&world);
    let start = far.display().to_string();
    world
        .store
        .add_remote("box.example", Some("box"), Some(&start))
        .unwrap();
    std::fs::write(far.join("notes.md"), "from the server").unwrap();
    std::fs::write(project.join("up.txt"), "from local").unwrap();
    let real = world.dir.path().canonicalize().unwrap();
    let paths = ops::Paths {
        state: real.join("state"),
        settings: real.join("support/settings.json"),
        trash: real.join("Trash"),
    };
    let serve = |cx: &mut VisualTestContext| {
        let owner = ops::Owner::bind_with(
            paths.clone(),
            local_sftp(&[]),
            Arc::new(MadeUpDevices::default()),
        )
        .unwrap();
        let serving = std::thread::spawn(move || owner.serve());
        let client = ops::Client::new(paths.clone(), None);
        cx.update(|_, cx| cx.set_global(Operations(Arc::new(Mutex::new(client)))));
        serving
    };
    let finish = |serving: std::thread::JoinHandle<std::io::Result<()>>,
                  cx: &mut VisualTestContext| {
        cx.update(|_, cx| drop(cx.remove_global::<Operations>()));
        serving.join().unwrap().unwrap();
    };
    let (browser, cx) = open(&world, &project, cx);
    cx.update(|_, cx| cx.set_global(crate::pasteboard::Pasteboard::unique()));
    // Open the server in a second tab.
    press(cx, "cmd-t");
    let row = server_row(&browser, 0, cx);
    press_on(cx, &row);
    assert_eq!(listed(&browser, cx).0, ["docs", "a.txt", "notes.md"]);

    // Copy on the server, then Paste in the local tab downloads it.
    press(cx, "down down down");
    assert_eq!(listed(&browser, cx).1, ["notes.md"]);
    press(cx, "cmd-c");
    assert_eq!(
        toast(&browser, cx),
        Some(("Copied \"notes.md\" to the clipboard".into(), false, false))
    );
    // Pasting back into a server folder explains the constraint.
    press(cx, "cmd-v");
    assert!(
        toast(&browser, cx)
            .unwrap()
            .0
            .starts_with("Copy between a server and ")
    );
    // Move Here in the local tab refuses to move off a server.
    press(cx, "ctrl-tab");
    press(cx, "cmd-alt-v");
    assert_eq!(
        toast(&browser, cx),
        Some((
            "Server files can only be copied, not moved.".into(),
            true,
            false
        ))
    );
    assert!(!project.join("notes.md").exists());

    // Paste in the local tab downloads the copied server file.
    let serving = serve(cx);
    press(cx, "cmd-v");
    finish(serving, cx);
    assert_eq!(
        std::fs::read_to_string(project.join("notes.md"))
            .ok()
            .as_deref(),
        Some("from the server")
    );
    assert!(far.join("notes.md").exists());

    // Overwriting the clipboard with plain text invalidates copied remote files.
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("other".into())));
    on_pane(&browser, cx, |pane, cx| {
        pane.navigate(project.join("docs"), cx)
    });
    cx.run_until_parked();
    press(cx, "cmd-v");
    assert!(!project.join("docs/notes.md").exists());
    press(cx, "cmd-[");

    // Copy in the local tab, then Paste in the server tab uploads it.
    on_pane(&browser, cx, |pane, cx| pane.reload(cx));
    cx.run_until_parked();
    let names = shown(&browser, cx).0;
    let up = names.iter().position(|n| n == "up.txt").unwrap();
    on_pane(&browser, cx, |pane, cx| {
        let entry = pane.entries[up].clone();
        pane.selection.select(&entry);
        cx.notify();
    });
    cx.run_until_parked();
    press(cx, "cmd-c");
    press(cx, "ctrl-tab");
    let serving = serve(cx);
    press(cx, "cmd-v");
    finish(serving, cx);
    assert_eq!(
        std::fs::read_to_string(far.join("up.txt")).ok().as_deref(),
        Some("from local")
    );
    cx.update(|_, cx| {
        cx.remove_global::<crate::pasteboard::Pasteboard>()
            .release()
    });
}

#[gpui::test]
fn dragging_onto_a_server_tab_uploads_and_resting_springs_into_it(cx: &mut TestAppContext) {
    use super::drag::{carry, draw, hover, says};
    use crate::browser::pane::drag::SPRING_DELAY;
    use gpui::MouseButton;
    let (_dir, project) = folder();
    let project = project.canonicalize().unwrap();
    let world = world(vec![startup()], cx);
    let far = far(&world);
    let start = far.display().to_string();
    world
        .store
        .add_remote("box.example", Some("box"), Some(&start))
        .unwrap();
    std::fs::write(project.join("up.txt"), "from local").unwrap();
    let real = world.dir.path().canonicalize().unwrap();
    let paths = ops::Paths {
        state: real.join("state"),
        settings: real.join("support/settings.json"),
        trash: real.join("Trash"),
    };
    let serve = |cx: &mut VisualTestContext| {
        let owner = ops::Owner::bind_with(
            paths.clone(),
            local_sftp(&[]),
            Arc::new(MadeUpDevices::default()),
        )
        .unwrap();
        let serving = std::thread::spawn(move || owner.serve());
        let client = ops::Client::new(paths.clone(), None);
        cx.update(|_, cx| cx.set_global(Operations(Arc::new(Mutex::new(client)))));
        serving
    };
    let finish = |serving: std::thread::JoinHandle<std::io::Result<()>>,
                  cx: &mut VisualTestContext| {
        cx.update(|_, cx| drop(cx.remove_global::<Operations>()));
        serving.join().unwrap().unwrap();
    };
    let (browser, cx) = open(&world, &project, cx);
    // Tab 0 is local `project`, Tab 1 is server `box:far`.
    press(cx, "cmd-t");
    let row = server_row(&browser, 0, cx);
    press_on(cx, &row);
    assert_eq!(listed(&browser, cx).0, ["docs", "a.txt"]);
    // Back on Tab 0.
    press(cx, "ctrl-tab");
    draw(cx);
    let names = shown(&browser, cx).0;
    let up = names.iter().position(|n| n == "up.txt").unwrap();
    let tab1 = cx.debug_bounds("tab-1").unwrap().center();

    // Drag up.txt onto the server tab: pill says Copy to far on box, and
    // resting switches to Tab 1 and then into docs on box.
    carry(super::row(&browser, up, cx), tab1, "", cx);
    assert_eq!(
        says(&browser, cx).as_deref(),
        Some("Copy up.txt to far on box")
    );
    cx.executor().advance_clock(SPRING_DELAY);
    cx.run_until_parked();
    draw(cx);
    assert_eq!(browser.read_with(cx, |b, _| b.active), 1);

    // Rest on server subfolder `docs` to spring inside it, then drop.
    let docs = center(cx, "remote-row-0");
    hover(docs, "", cx);
    assert_eq!(
        says(&browser, cx).as_deref(),
        Some("Copy up.txt to docs on box")
    );
    let serving = serve(cx);
    cx.simulate_mouse_up(docs, MouseButton::Left, with(""));
    finish(serving, cx);
    assert_eq!(
        std::fs::read_to_string(far.join("docs/up.txt"))
            .ok()
            .as_deref(),
        Some("from local")
    );
}
