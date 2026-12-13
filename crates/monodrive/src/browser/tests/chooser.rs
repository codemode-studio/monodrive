//! Other apps' Open and Save dialogs, answered in a window.

use super::*;
use crate::chooser::{Answer, Ask, Filter, Mode, Reply};

/// A window answering a dialog of `mode` on `folder`, active, where its
/// answer arrives, and what keeps it open. The list has the keys, or Save's
/// name: a key typed in the list would start the index.
fn dialog<'a>(
    folder: &Path,
    mode: Mode,
    filters: Vec<Filter>,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Browser>,
    &'a mut VisualTestContext,
    async_channel::Receiver<Answer>,
    async_channel::Sender<()>,
) {
    cx.update(|cx| {
        cx.set_global(Preferences::default());
        crate::apply_keymap(cx);
    });
    let saving = matches!(mode, Mode::Save { .. });
    let (reply, answered, alive) = Reply::new();
    let ask = Ask {
        title: "Open File".into(),
        mode,
        accept: None,
        filters,
        filter: 0,
        folder: Some(folder.to_path_buf()),
        parent: None,
        reply,
    };
    let (browser, cx) = cx.add_window_view(|_, cx| Browser::dialog(ask, cx));
    cx.update(|window, cx| {
        window.activate_window();
        if !saving {
            let list = browser.read(cx).focus_handle(cx);
            window.focus(&list, cx);
        }
    });
    cx.run_until_parked();
    (browser, cx, answered, alive)
}

fn dimmed(browser: &Entity<Browser>, name: &str, cx: &mut VisualTestContext) -> bool {
    in_pane(browser, cx, |pane, _| {
        let entry = pane.entries.iter().find(|entry| entry.name == name);
        pane.refuses(entry.unwrap())
    })
}

#[gpui::test]
fn return_picks_the_file_and_skips_what_the_filter_leaves_out(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let markdown = Filter::new("Markdown", vec!["*.MD".into()]);
    let mode = Mode::Open {
        multiple: false,
        folders: false,
    };
    let (browser, cx, answered, _alive) = dialog(&project, mode, vec![markdown], cx);
    assert!(dimmed(&browser, "a.txt", cx));
    assert!(!dimmed(&browser, "docs", cx));
    press(cx, "down down down enter");
    assert_eq!(shown(&browser, cx).1, ["a.txt"]);
    assert!(answered.try_recv().is_err());
    // A folder goes in, and a file it takes answers.
    press(cx, "up up enter");
    assert_eq!(shown(&browser, cx).0, ["inner.md"]);
    press(cx, "down enter");
    assert_eq!(
        answered.try_recv(),
        Ok(Answer::Chose {
            paths: vec![project.join("docs/inner.md")],
            filter: 0
        })
    );
}

#[gpui::test]
fn another_filter_from_the_menu_takes_what_it_matches(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let filters = vec![
        Filter::new("Markdown", vec!["*.md".into()]),
        Filter::new("Text", vec!["*.txt".into()]),
    ];
    let mode = Mode::Open {
        multiple: false,
        folders: false,
    };
    let (browser, cx, answered, _alive) = dialog(&project, mode, filters, cx);
    assert!(dimmed(&browser, "a.txt", cx));
    click(cx, "dialog-filter");
    click(cx, "dialog-filter-choice-1");
    assert!(!dimmed(&browser, "a.txt", cx));
    press(cx, "down down down enter");
    assert_eq!(
        answered.try_recv(),
        Ok(Answer::Chose {
            paths: vec![project.join("a.txt")],
            filter: 1
        })
    );
}

#[gpui::test]
fn save_asks_before_replacing_a_file_that_is_there(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let mode = Mode::Save {
        name: "a.txt".into(),
    };
    let (_browser, cx, answered, _alive) = dialog(&project, mode, Vec::new(), cx);
    press(cx, "enter");
    assert!(answered.try_recv().is_err());
    assert!(cx.debug_bounds("dialog-replace").is_some());
    press(cx, "enter");
    assert_eq!(
        answered.try_recv(),
        Ok(Answer::Chose {
            paths: vec![project.join("a.txt")],
            filter: 0
        })
    );
}

#[gpui::test]
fn a_new_name_saves_without_asking(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let mode = Mode::Save {
        name: "b.txt".into(),
    };
    let (_browser, cx, answered, _alive) = dialog(&project, mode, Vec::new(), cx);
    press(cx, "enter");
    assert_eq!(
        answered.try_recv(),
        Ok(Answer::Chose {
            paths: vec![project.join("b.txt")],
            filter: 0
        })
    );
}

#[gpui::test]
fn a_folder_dialog_takes_the_folder_on_screen(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let mode = Mode::Open {
        multiple: false,
        folders: true,
    };
    let (browser, cx, answered, _alive) = dialog(&project, mode, Vec::new(), cx);
    assert!(dimmed(&browser, "a.txt", cx));
    click(cx, "dialog-accept");
    assert_eq!(
        answered.try_recv(),
        Ok(Answer::Chose {
            paths: vec![project.clone()],
            filter: 0
        })
    );
}

#[gpui::test]
fn escape_cancels_once_nothing_is_selected(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let mode = Mode::Open {
        multiple: true,
        folders: false,
    };
    let (_browser, cx, answered, _alive) = dialog(&project, mode, Vec::new(), cx);
    press(cx, "down escape");
    assert!(answered.try_recv().is_err());
    press(cx, "escape");
    assert_eq!(answered.try_recv(), Ok(Answer::Cancelled));
}

#[gpui::test]
fn rename_from_the_palette_never_answers_the_dialog(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let mode = Mode::Open {
        multiple: false,
        folders: false,
    };
    let (browser, cx, answered, _alive) = dialog(&project, mode, Vec::new(), cx);
    press(cx, "down down down");
    assert_eq!(shown(&browser, cx).1, ["a.txt"]);
    cx.dispatch_action(crate::commands::Rename);
    cx.run_until_parked();
    assert!(answered.try_recv().is_err());
}

#[gpui::test]
fn going_elsewhere_stops_asking_to_replace(cx: &mut TestAppContext) {
    let (_dir, project) = folder();
    let mode = Mode::Save {
        name: "a.txt".into(),
    };
    let (_browser, cx, answered, _alive) = dialog(&project, mode, Vec::new(), cx);
    press(cx, "enter");
    assert!(cx.debug_bounds("dialog-replace").is_some());
    // The keys are the window's while it asks: into docs, where no a.txt is.
    press(cx, "down cmd-down");
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("dialog-replace").is_none());
    assert!(answered.try_recv().is_err());
}
