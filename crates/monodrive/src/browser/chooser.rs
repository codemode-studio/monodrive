//! A window answering another app's Open or Save dialog: the browser, with a
//! tray over the files that shows what it would answer with and answers it.
//! Opening a file picks it, and the files the dialog can't take are dimmed.
//! Save asks before replacing.

use super::Browser;
use super::pane::{TRAY_GAP, TRAY_HEIGHT};
use crate::chooser::{Answer, Ask, Filter, ForeignParent, Mode, Reply};
use crate::commands::OpenSelected;
use crate::motion;
use crate::preferences::Preferences;
use crate::text_field::{self, TextField};
use crate::theme::{self, ButtonLook, accent, content, icon, text_button};
use gpui::{
    App, Context, Entity, Focusable, KeyBinding, MouseButton, Role, SharedString, Task, Window,
    actions, div, point, prelude::*, px,
};
use monodrive_core::entries::{Entry, Kind};
use std::path::PathBuf;

actions!(chooser, [Accept]);

pub(super) fn bind(cx: &mut App) {
    crate::keys::bind(
        cx,
        [
            KeyBinding::new("enter", Accept, Some("ChooserName")),
            // While the tray asks to replace, the window has the keys.
            KeyBinding::new("enter", Accept, Some("Browser")),
            // In the files ↩ opens what's selected, which picks a file. It
            // renames elsewhere, and a pane in a dialog doesn't rename.
            KeyBinding::new("enter", OpenSelected, Some("Picking")),
        ],
    );
}

/// What a pane takes while its window answers a dialog.
#[derive(Clone)]
pub(crate) struct Pick {
    folders: bool,
    filter: Option<Filter>,
}

impl Pick {
    /// Whether the dialog takes `entry`. A folder it doesn't take still
    /// opens.
    fn takes(&self, entry: &Entry) -> bool {
        match (entry.kind, self.folders) {
            (Kind::Dir, folders) => folders,
            (_, true) => false,
            (_, false) => self
                .filter
                .as_ref()
                .is_none_or(|filter| filter.takes(&entry.name)),
        }
    }

    /// Whether `entry` shows dimmed: a file the dialog doesn't take.
    pub(super) fn dims(&self, entry: &Entry) -> bool {
        entry.kind != Kind::Dir && !self.takes(entry)
    }
}

pub(crate) struct Chooser {
    title: SharedString,
    mode: Mode,
    /// The asking app's window.
    parent: Option<gpui::ForeignParent>,
    accept: Option<String>,
    filters: Vec<Filter>,
    filter: usize,
    reply: Reply,
    /// Save's name.
    name: Option<Entity<TextField>>,
    /// What takes the keys on the next frame.
    keys: Option<Keys>,
    /// The filters' menu is open.
    menu: bool,
    /// The answer that would replace files, while the bar asks first.
    replacing: Option<Replacing>,
    /// What's on the disk where a save would go.
    checking: Task<()>,
    /// Closes the window once the app has its answer, or stopped asking.
    _done: Task<()>,
}

impl Browser {
    /// A window answering `ask`, on the folder it names or the home folder.
    pub fn dialog(ask: Ask, cx: &mut Context<Self>) -> Self {
        let Ask {
            title,
            mode,
            accept,
            filters,
            filter,
            folder,
            parent,
            reply,
        } = ask;
        let folder = folder
            .filter(|folder| folder.is_absolute())
            .unwrap_or_else(crate::home);
        let mut browser = Self::new(folder, cx);
        let name = match &mode {
            Mode::Save { name } => Some(name_field(name, cx)),
            _ => None,
        };
        let done = reply.done();
        browser.chooser = Some(Chooser {
            title: title.into(),
            parent: parent.map(|parent| match parent {
                ForeignParent::Wayland(handle) => gpui::ForeignParent::Wayland(handle),
                ForeignParent::X11(id) => gpui::ForeignParent::X11(id),
            }),
            keys: name.is_some().then_some(Keys::Name),
            mode,
            accept,
            filters,
            filter,
            reply,
            name,
            menu: false,
            replacing: None,
            checking: Task::ready(()),
            // Through its handle: a window out of sight draws nothing, so
            // nothing it draws would close it.
            _done: cx.spawn(async move |this, cx| {
                done.wait().await;
                let Some(this) = this.upgrade() else {
                    return;
                };
                cx.update(|cx| {
                    let window = cx.windows().into_iter().find_map(|window| {
                        let window = window.downcast::<Browser>()?;
                        (window.entity(cx).ok()? == this).then_some(window)
                    });
                    if let Some(window) = window {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                });
            }),
        });
        browser.share_pick(cx);
        browser
    }

    /// What the panes take, while the window answers a dialog.
    pub(super) fn pick(&self) -> Option<Pick> {
        let chooser = self.chooser.as_ref()?;
        Some(Pick {
            folders: matches!(
                chooser.mode,
                Mode::Open { folders: true, .. } | Mode::SaveFiles { .. }
            ),
            filter: chooser.filters.get(chooser.filter).cloned(),
        })
    }

    fn share_pick(&self, cx: &mut Context<Self>) {
        let pick = self.pick();
        let panes: Vec<_> = self
            .tabs
            .iter()
            .flat_map(|tab| tab.panes())
            .cloned()
            .collect();
        for pane in panes {
            pane.update(cx, |pane, cx| pane.set_pick(pick.clone(), cx));
        }
    }

    /// Files opened in a pane: Open takes them, and Save takes the first
    /// one's name.
    pub(super) fn picked(&mut self, mut paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(chooser) = &mut self.chooser else {
            return;
        };
        match &chooser.mode {
            Mode::Open {
                folders: false,
                multiple,
            } => {
                if !multiple {
                    paths.truncate(1);
                }
                self.answer(paths)
            }
            Mode::Save { .. } => {
                let name = paths.first().and_then(|path| path.file_name());
                if let (Some(field), Some(name)) = (&chooser.name, name) {
                    let name = name.to_string_lossy();
                    field.update(cx, |field, cx| field.set_text(&name, 0..stem(&name), cx));
                    chooser.keys = Some(Keys::Name);
                    cx.notify();
                }
            }
            Mode::Open { folders: true, .. } | Mode::SaveFiles { .. } => {}
        }
    }

    fn answer(&self, paths: Vec<PathBuf>) {
        if let Some(chooser) = &self.chooser
            && !paths.is_empty()
        {
            chooser.reply.give(Answer::Chose {
                paths,
                filter: chooser.filter,
            });
        }
    }

    fn cancel(&self) {
        if let Some(chooser) = &self.chooser {
            chooser.reply.give(Answer::Cancelled);
        }
    }

    /// Esc closes the filters' menu, then stops asking to replace, then
    /// cancels once the pane has nothing of its own to let go of.
    pub(super) fn escape_dialog(&mut self, cx: &mut Context<Self>) -> bool {
        let idle = self.pane().read(cx).settled();
        let Some(chooser) = &mut self.chooser else {
            return false;
        };
        if std::mem::take(&mut chooser.menu) {
            cx.notify();
            return true;
        }
        if chooser.replacing.take().is_some() {
            chooser.keys = chooser.name.is_some().then_some(Keys::Name);
            cx.notify();
            return true;
        }
        if idle {
            self.cancel();
        }
        idle
    }

    /// What the accept button would answer with now, or why it can't.
    fn ready(&self, cx: &App) -> Ready {
        let Some(chooser) = &self.chooser else {
            return Ready::No;
        };
        let pane = self.pane().read(cx);
        if pane.showing_remote() || pane.showing_archive() {
            return Ready::No;
        }
        let chosen = pane.chosen_entries();
        let pick = self.pick();
        let taken = |entry: &Entry| pick.as_ref().is_some_and(|pick| pick.takes(entry));
        let folder_here = || {
            pane.takes_files(cx)
                .then(|| pane.folder().to_path_buf())
                .into_iter()
                .collect()
        };
        match &chooser.mode {
            Mode::Open {
                folders: false,
                multiple,
            } => {
                let mut files: Vec<PathBuf> = chosen
                    .iter()
                    .filter(|entry| taken(entry))
                    .map(|entry| entry.path.clone())
                    .collect();
                if !multiple {
                    files.truncate(1);
                }
                match chosen.as_slice() {
                    _ if !files.is_empty() => Ready::Answer(files),
                    [only] if only.kind != Kind::Dir => Ready::No,
                    [_] => Ready::GoIn,
                    _ => Ready::No,
                }
            }
            Mode::Open {
                folders: true,
                multiple,
            } => {
                let mut folders: Vec<PathBuf> = chosen
                    .iter()
                    .filter(|entry| taken(entry))
                    .map(|entry| entry.path.clone())
                    .collect();
                if folders.is_empty() && chosen.is_empty() {
                    folders = folder_here();
                }
                if !multiple {
                    folders.truncate(1);
                }
                match folders.is_empty() {
                    true => Ready::No,
                    false => Ready::Answer(folders),
                }
            }
            Mode::SaveFiles { names } => {
                let into: Option<PathBuf> = match chosen.as_slice() {
                    [only] if taken(only) => Some(only.path.clone()),
                    [] => folder_here().pop(),
                    _ => None,
                };
                match into {
                    Some(into) => Ready::Check(names.iter().map(|name| into.join(name)).collect()),
                    None => Ready::No,
                }
            }
            Mode::Save { .. } => {
                let name = chooser
                    .name
                    .as_ref()
                    .map(|field| field.read(cx).text().trim().to_owned())
                    .unwrap_or_default();
                let usable = !name.is_empty() && !name.contains('/') && name != "." && name != "..";
                match folder_here().pop() {
                    Some(folder) if usable => Ready::Check(vec![folder.join(name)]),
                    _ => Ready::No,
                }
            }
        }
    }

    /// The accept button, or ↩ in Save's name.
    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chooser) = &self.chooser else {
            return;
        };
        if let Some(replacing) = &chooser.replacing {
            return self.answer(replacing.paths.clone());
        }
        // A check still on its way is for what was asked then.
        if let Some(chooser) = &mut self.chooser {
            chooser.checking = Task::ready(());
        }
        match self.ready(cx) {
            Ready::No => {}
            Ready::Answer(paths) => self.answer(paths),
            Ready::GoIn => {
                let pane = self.pane().clone();
                pane.update(cx, |pane, cx| pane.open_selection(window, cx));
            }
            Ready::Check(paths) => self.check(paths, cx),
        }
    }

    /// Answers with `paths` once the disk says nothing's there, asks first
    /// when something is, and goes into a folder Save was given the name of.
    fn check(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let asked = paths.clone();
        let there = cx.background_executor().spawn(async move {
            asked
                .into_iter()
                .map(|path| (path.is_dir(), std::fs::symlink_metadata(&path).is_ok()))
                .collect::<Vec<_>>()
        });
        let saving = self
            .chooser
            .as_ref()
            .is_some_and(|chooser| matches!(chooser.mode, Mode::Save { .. }));
        let checking = cx.spawn(async move |this, cx| {
            let there = there.await;
            let _ = this.update(cx, |this, cx| {
                // Where it would save moved while the disk answered.
                if !matches!(this.ready(cx), Ready::Check(now) if now == paths) {
                    return;
                }
                if let ([(true, _)], [folder]) = (there.as_slice(), paths.as_slice())
                    && saving
                {
                    let pane = this.pane().clone();
                    return pane.update(cx, |pane, cx| pane.navigate(folder.clone(), cx));
                }
                let taken: Vec<PathBuf> = paths
                    .iter()
                    .zip(&there)
                    .filter(|(_, (_, exists))| *exists)
                    .map(|(path, _)| path.clone())
                    .collect();
                if taken.is_empty() {
                    return this.answer(paths);
                }
                if let Some(chooser) = &mut this.chooser {
                    chooser.replacing = Some(Replacing { paths, taken });
                    chooser.keys = Some(Keys::Window);
                }
                cx.notify();
            });
        });
        if let Some(chooser) = &mut self.chooser {
            chooser.checking = checking;
        }
    }

    fn choose_filter(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(chooser) = &mut self.chooser {
            chooser.filter = ix;
            chooser.menu = false;
        }
        self.share_pick(cx);
        cx.notify();
    }

    /// Done each frame: the name takes the keys once asked, and asking to
    /// replace stops once where it would save has moved.
    pub(super) fn follow_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let moved = self.chooser.as_ref().is_some_and(|chooser| {
            chooser.replacing.as_ref().is_some_and(
                |replacing| !matches!(self.ready(cx), Ready::Check(now) if now == replacing.paths),
            )
        });
        let Some(chooser) = &mut self.chooser else {
            return;
        };
        if moved {
            chooser.replacing = None;
            chooser.keys = chooser.name.is_some().then_some(Keys::Name);
        }
        match (chooser.keys.take(), &chooser.name) {
            (Some(Keys::Name), Some(field)) => window.focus(&field.read(cx).focus_handle(cx), cx),
            (Some(Keys::Window), _) => window.focus(&self.focus, cx),
            _ => {}
        }
    }

    /// ↩ while the window has the keys: Replace, when the bar asks.
    pub(super) fn dialog_keys(&self, root: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        root.when(self.chooser.is_some(), |d| {
            d.on_action(cx.listener(|this, _: &Accept, window, cx| this.accept(window, cx)))
        })
    }

    /// The tray over the files that answers the dialog: what it would answer
    /// with, then the filter, Cancel and the accept button.
    pub(super) fn dialog_tray(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let chooser = self.chooser.as_ref()?;
        let tray = theme::floating(theme::Elevation::Popover)
            .id("dialog-tray")
            .debug_selector(|| "dialog-tray".into())
            .occlude()
            .role(Role::Group)
            .aria_label(chooser.title.clone())
            .min_w_0()
            .mx_4()
            .h(px(TRAY_HEIGHT))
            .pl(px(6.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(theme::TEXT_SMALL));
        let tray = match &chooser.replacing {
            Some(replacing) => {
                let said = match replacing.taken.as_slice() {
                    [only] => format!("{} already exists.", crate::jobs::quoted(only)),
                    many => format!("{} files already exist.", many.len()),
                };
                tray.child(div().pl_1().min_w_0().truncate().child(said))
                    .child(separator())
                    .child(
                        text_button("dialog-keep", "Cancel", ButtonLook::Secondary).on_click(
                            cx.listener(|this, _, _, cx| {
                                if let Some(chooser) = &mut this.chooser {
                                    chooser.replacing = None;
                                    chooser.keys = chooser.name.is_some().then_some(Keys::Name);
                                }
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        text_button("dialog-replace", "Replace", ButtonLook::Destructive)
                            .debug_selector(|| "dialog-replace".into())
                            .on_click(cx.listener(|this, _, window, cx| this.accept(window, cx))),
                    )
            }
            None => {
                let ready = self.ready(cx);
                let can = !matches!(ready, Ready::No);
                let label = chooser.accept.clone().unwrap_or_else(|| {
                    match chooser.mode {
                        Mode::Open { folders: false, .. } => "Open",
                        Mode::Open { folders: true, .. } => "Choose",
                        Mode::Save { .. } | Mode::SaveFiles { .. } => "Save",
                    }
                    .to_owned()
                });
                let chosen = match chooser.name.as_ref() {
                    Some(field) => {
                        let focused = field.read(cx).focus_handle(cx).is_focused(window);
                        theme::field(if focused { accent() } else { content(0.12) })
                            .key_context("ChooserName")
                            .on_action(
                                cx.listener(|this, _: &Accept, window, cx| this.accept(window, cx)),
                            )
                            .h(px(theme::FIELD_HEIGHT))
                            .px_2()
                            .min_w(px(120.))
                            .w(px(NAME_WIDTH))
                            .child(div().flex_1().min_w_0().child(field.clone()))
                            .into_any_element()
                    }
                    None => self.chips(&ready, window, cx).into_any_element(),
                };
                tray.child(chosen)
                    .child(separator())
                    .children((chooser.filters.len() > 1).then(|| self.filter_button(chooser, cx)))
                    .child(
                        text_button("dialog-cancel", "Cancel", ButtonLook::Secondary)
                            .debug_selector(|| "dialog-cancel".into())
                            .on_click(cx.listener(|this, _, _, _| this.cancel())),
                    )
                    .child(
                        text_button(
                            "dialog-accept",
                            label,
                            if can {
                                ButtonLook::Primary
                            } else {
                                ButtonLook::Disabled
                            },
                        )
                        .debug_selector(|| "dialog-accept".into())
                        .when(can, |d| {
                            d.on_click(cx.listener(|this, _, window, cx| this.accept(window, cx)))
                        }),
                    )
            }
        };
        let path_bar = if cx.global::<Preferences>().show_path_bar {
            theme::PATH_BAR_HEIGHT
        } else {
            0.
        };
        Some(
            div()
                .absolute()
                .bottom(px(TRAY_GAP + path_bar))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(motion::rise_in(tray, "dialog-tray-enter")),
        )
    }

    /// What the dialog would answer with, as chips: the first few, then how
    /// many more.
    fn chips(&self, ready: &Ready, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let paths: &[PathBuf] = match ready {
            Ready::Answer(paths) => paths,
            Ready::Check(paths) => &paths[..paths.len().min(1)],
            Ready::No | Ready::GoIn => &[],
        };
        // SaveFiles names the folder the files go in.
        let saving_into = matches!(ready, Ready::Check(_));
        let pane = self.pane().clone();
        let row = div()
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .overflow_hidden();
        if paths.is_empty() {
            return row.child(
                div()
                    .px_1()
                    .whitespace_nowrap()
                    .text_color(content(0.55))
                    .child("No file chosen"),
            );
        }
        let chips = paths.iter().take(CHIPS).map(|path| {
            let shown = if saving_into {
                path.parent().unwrap_or(path)
            } else {
                path
            };
            let name = shown
                .file_name()
                .map_or_else(|| shown.to_string_lossy(), |name| name.to_string_lossy())
                .into_owned();
            let listed = pane.read(cx).listed(shown).cloned();
            let art = match listed {
                Some(entry) => crate::file_icons::icon(&entry, 14., window, cx),
                None => icon("folder-01", 12.)
                    .text_color(content(0.65))
                    .into_any_element(),
            };
            chip()
                .child(art)
                .child(div().min_w_0().truncate().child(name))
        });
        let more = paths.len().saturating_sub(CHIPS);
        row.children(chips).when(more > 0 && !saving_into, |d| {
            d.child(chip().child(format!("+{more}")))
        })
    }

    /// The filter in use, which opens the others above it.
    fn filter_button(&self, chooser: &Chooser, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let name = chooser
            .filters
            .get(chooser.filter)
            .map(|filter| filter.name.clone())
            .unwrap_or_default();
        div()
            .relative()
            .flex_shrink_0()
            .child(
                theme::button("dialog-filter", ButtonLook::Secondary)
                    .debug_selector(|| "dialog-filter".into())
                    .aria_label(format!("Filter: {name}"))
                    .child(name)
                    .child(icon("chevron-down-hi", 12.).text_color(content(0.55)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(chooser) = &mut this.chooser {
                            chooser.menu = !chooser.menu;
                        }
                        cx.notify();
                    })),
            )
            .when(chooser.menu, |d| d.child(self.filter_menu(chooser, cx)))
    }

    fn filter_menu(&self, chooser: &Chooser, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows = chooser.filters.iter().enumerate().map(|(ix, filter)| {
            let on = ix == chooser.filter;
            theme::row_slot(("dialog-filter-choice", ix))
                .debug_selector(move || format!("dialog-filter-choice-{ix}"))
                .role(Role::MenuItem)
                .aria_label(filter.name.clone())
                .aria_selected(on)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.choose_filter(ix, cx);
                    }),
                )
                .child(
                    theme::row(false)
                        .child(theme::lead(
                            on.then(|| icon("check-hi", 12.).text_color(content(0.65))),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(filter.name.clone()),
                        ),
                )
        });
        div().absolute().right_0().bottom(gpui::relative(1.)).child(
            gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::BottomRight)
                    .offset(point(px(0.), px(-8.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        theme::floating(theme::Elevation::Popover)
                            .id("dialog-filters")
                            .role(Role::Menu)
                            .aria_label("Filter")
                            .w(px(MENU_WIDTH))
                            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                if let Some(chooser) = &mut this.chooser {
                                    chooser.menu = false;
                                }
                                cx.notify();
                            }))
                            .child(theme::inset_rows(div()).flex().flex_col().children(rows)),
                    ),
            )
            .with_priority(1),
        )
    }
}

/// Wide enough for a long name, narrow enough to leave the buttons room.
const NAME_WIDTH: f32 = 260.;
/// How many chosen files the tray names before it counts the rest.
const CHIPS: usize = 3;

fn chip() -> gpui::Div {
    div()
        .h(px(theme::BUTTON_HEIGHT))
        .pl(px(6.))
        .pr_2()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(6.))
        .map(theme::pill)
        .bg(content(0.08))
        .whitespace_nowrap()
}

fn separator() -> gpui::Div {
    div().w(px(1.)).h(px(16.)).flex_shrink_0().bg(content(0.08))
}
const MENU_WIDTH: f32 = 240.;

/// What the accept button does now.
enum Ready {
    No,
    Answer(Vec<PathBuf>),
    /// Into the folder that's selected.
    GoIn,
    /// Answer with these, once the disk says what's there.
    Check(Vec<PathBuf>),
}

impl Chooser {
    pub(super) fn parent(&self) -> Option<gpui::ForeignParent> {
        self.parent.clone()
    }

    /// The dialog's title, when the app gave one.
    pub(super) fn title(&self) -> Option<SharedString> {
        (!self.title.is_empty()).then(|| self.title.clone())
    }
}

enum Keys {
    Name,
    Window,
}

struct Replacing {
    /// The answer, once Replace is pressed.
    paths: Vec<PathBuf>,
    /// What of it is already there.
    taken: Vec<PathBuf>,
}

fn name_field(name: &str, cx: &mut Context<Browser>) -> Entity<TextField> {
    let field = cx.new(|cx| TextField::new("Name", "Name", cx).with_font_size(theme::TEXT_SMALL));
    field.update(cx, |field, cx| field.set_text(name, 0..stem(name), cx));
    // A new name asks again.
    cx.subscribe(&field, |this, _, _: &text_field::Changed, cx| {
        if let Some(chooser) = &mut this.chooser {
            chooser.replacing = None;
        }
        cx.notify();
    })
    .detach();
    field
}

/// Where a name's extension starts, or its end: what Save selects, so
/// typing keeps the extension.
fn stem(name: &str) -> usize {
    name.rfind('.').filter(|&at| at > 0).unwrap_or(name.len())
}
