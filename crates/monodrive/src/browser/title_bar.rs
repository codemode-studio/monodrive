//! The title bar: the sidebar's toggle, the tabs and the search field, with
//! its tokens and their menus and the completions under it.

use super::Browser;
use super::pane::drag::{Spot, Target, offers};
use crate::commands::{self, ToggleSplit, ViewAsColumns, ViewAsGrid, ViewAsList};
use crate::feedback::{self, Haptic};
use crate::preferences::{Preferences, View};
use crate::theme::{self, content, drag_area, icon_button, icon_toggle, row_icon_button};
use crate::traffic_lights::{self, Side};
use gpui::prelude::*;
use gpui::{
    Action, ClickEvent, Context, FontWeight, MouseButton, Render, Role, Stateful, Toggled, Window,
    div, point, px,
};

/// The widest and narrowest a tab gets. Past that they scroll.
const TAB_WIDEST: f32 = 180.;
const TAB_NARROWEST: f32 = 96.;
/// What the top bar always leaves for dragging the window.
const DRAG_ROOM: f32 = 24.;
/// The search field's width in the top bar, while the sidebar is closed.
const SEARCH_WIDTH: f32 = 200.;
/// The narrowest top bar with room for the view buttons beside a tab.
const VIEWS_FIT: f32 = 440.;

/// A tab being dragged to a new place in the strip.
#[derive(Clone)]
struct DraggedTab {
    ix: usize,
    label: String,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .h(px(theme::BUTTON_HEIGHT))
            .px_3()
            .map(crate::theme::pill)
            .flex()
            .items_center()
            .font_family(theme::ui_font())
            .text_size(px(theme::TEXT_BODY))
            .text_color(content(1.))
            .bg(content(0.14))
            .child(self.label.clone())
    }
}

/// A title bar button for `command`, filled while it's on. `id` names its
/// icon too.
fn chrome_toggle(
    id: &'static str,
    label: &'static str,
    command: &'static str,
    enabled: bool,
    on: bool,
) -> Stateful<gpui::Div> {
    theme::tip_below_with_keys(icon_toggle(id, label, id, enabled, on), label, move |cx| {
        commands::shortcut_label(command, cx)
    })
    .debug_selector(move || id.into())
    .aria_toggled(if on { Toggled::True } else { Toggled::False })
}

impl Browser {
    /// Where am I, among which tabs, and how it's shown.
    pub(super) fn title_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let pane = self.pane().read(cx);
        let (back, forward, up) = (pane.can_go_back(), pane.can_go_forward(), pane.can_go_up());
        let shareable = pane.shareable();
        // Until the sidebar has slid away, its field is still the one drawn.
        let closed = !cx.global::<Preferences>().show_sidebar && self.sidebar_fraction == 0.;
        // With no sidebar to hold it, the field shows while it's in use.
        let searching = closed && (pane.search_in_use(window, cx) || self.searches_open());
        // Back and Forward sit at the sidebar's edge, but never under its button.
        let leads = super::sidebar::TOGGLE_LEADS;
        let lead = if leads {
            8.
        } else {
            (super::sidebar::toggle_reach(window) - self.sidebar_drawn(window, cx)).max(0.)
        };
        let titles: Vec<String> = self.tabs.iter().map(|tab| tab.title(cx)).collect();
        let pills: Vec<_> = titles
            .into_iter()
            .enumerate()
            .map(|(ix, title)| self.tab_pill(ix, title, cx))
            .collect();
        let width = window.viewport_size().width.as_f32() - self.sidebar_drawn(window, cx);
        div()
            .h(px(theme::TITLE_BAR_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .pl(px(lead))
            .pr(px(traffic_lights::TRAILING))
            .children(traffic_lights::buttons(Side::Left, window, cx).map(|b| b.mr_2()))
            .when(leads, |d| d.child(self.toggle_button(cx)))
            .child(
                theme::tip_below(icon_button("back", "Back", "chevron-left", back), "Back")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.pane().update(cx, |pane, cx| pane.go_back(window, cx));
                    })),
            )
            .child(
                theme::tip_below(
                    icon_button("forward", "Forward", "chevron-right", forward),
                    "Forward",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pane().update(cx, |pane, cx| pane.step_history(1, cx));
                })),
            )
            .child(
                theme::tip_below(
                    icon_button("up", "Enclosing Folder", "arrow-up", up),
                    "Enclosing Folder",
                )
                .debug_selector(|| "up".into())
                .when(up, |d| {
                    d.on_click(cx.listener(|this, _, window, cx| {
                        this.pane().update(cx, |pane, cx| {
                            pane.go_up(cx);
                            pane.focus_list(window, cx);
                        });
                    }))
                }),
            )
            .child(
                div()
                    .id("tabs")
                    .role(Role::TabList)
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(theme::ROW_GAP))
                    .overflow_x_scroll()
                    .track_scroll(&self.tab_scroll)
                    .children(pills),
            )
            .child(
                theme::tip_below(icon_button("new-tab", "New Tab", "add-01", true), "New Tab")
                    .debug_selector(|| "new-tab".into())
                    .on_click(cx.listener(|this, _, window, cx| this.open_tab_here(window, cx))),
            )
            .child(drag_area().flex_1().min_w(px(DRAG_ROOM)).h_full())
            .when(width >= VIEWS_FIT, |d| d.children(self.view_buttons(cx)))
            .when(crate::sharing::AVAILABLE, |d| {
                d.child(
                    theme::tip_below(icon_button("share", "Share", "share", shareable), "Share")
                        .when(shareable, |d| {
                            d.on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                                let under = point(event.position().x, px(theme::TITLE_BAR_HEIGHT));
                                this.pane()
                                    .update(cx, |pane, cx| pane.share(window, under, cx));
                            }))
                        }),
                )
            })
            .when(searching, |d| {
                d.child(self.search_field(window, cx).w(px(SEARCH_WIDTH)))
            })
            .children(self.jobs.read(cx).ring().map(|ring| {
                ring.on_hover(
                    cx.listener(|this, over: &bool, _, cx| this.peek_jobs(false, *over, cx)),
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_jobs(window, cx)))
            }))
            .children(traffic_lights::buttons(Side::Right, window, cx).map(|b| b.ml_2()))
    }

    /// The views and Split View, for the pane commands act on. A view that
    /// can't draw what's on screen is dimmed.
    fn view_buttons(&self, cx: &mut Context<Self>) -> Vec<Stateful<gpui::Div>> {
        let pane = self.pane().read(cx);
        let listed = pane.lists_files();
        let views = [
            ("view-list", "View as List", View::List, ViewAsList.name()),
            ("view-grid", "View as Grid", View::Grid, ViewAsGrid.name()),
            (
                "view-columns",
                "View as Columns",
                View::Columns,
                ViewAsColumns.name(),
            ),
        ]
        .map(|(id, label, view, command)| {
            let fits = listed && pane.fits(view);
            let on = listed && pane.layout() == view;
            (id, label, view, command, fits, on)
        });
        let split = self.tabs[self.active].second.is_some();
        views
            .into_iter()
            .map(|(id, label, view, command, fits, on)| {
                chrome_toggle(id, label, command, fits, on).when(fits && !on, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        this.pane()
                            .update(cx, |pane, cx| pane.choose_view(view, cx));
                    }))
                })
            })
            .chain([
                chrome_toggle("split-view", "Split View", ToggleSplit.name(), true, split)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_split(window, cx))),
            ])
            .collect()
    }

    /// A tab in the strip.
    fn tab_pill(&self, ix: usize, title: String, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        let active = ix == self.active;
        let hovered = self.hovered_tab == Some(ix) && !self.drag.active();
        // A drop goes to the tab's folder, server, AirDrop or LocalSend page,
        // and resting on any inactive tab switches to it.
        let target = self.drag.active().then(|| &self.tabs[ix]).and_then(|tab| {
            let pane = tab.focused().read(cx);
            if let Some(at) = pane.remote_into().cloned() {
                Some(Target::Server {
                    spot: Spot::Tab(ix),
                    name: super::pane::remote::on_server(&at, cx),
                    at,
                })
            } else if pane.takes_files(cx) {
                Some(Target::Folder {
                    spot: Spot::Tab(ix),
                    path: pane.folder().to_path_buf(),
                    name: title.clone(),
                })
            } else if pane.showing_localsend() && cx.global::<Preferences>().localsend {
                Some(Target::LocalSendPage(Spot::Tab(ix)))
            } else if pane.showing_airdrop() && crate::sharing::AVAILABLE {
                Some(Target::AirDrop(Spot::Tab(ix)))
            } else if !active {
                Some(Target::Tab(ix))
            } else {
                None
            }
        });
        div()
            .id(("tab", ix))
            .debug_selector(move || format!("tab-{ix}"))
            .role(Role::Tab)
            .aria_label(title.clone())
            .aria_selected(active)
            .relative()
            .h(px(theme::BUTTON_HEIGHT))
            .px_3()
            .map(crate::theme::pill)
            .flex()
            .items_center()
            .text_size(px(theme::TEXT_BODY))
            .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
            .w(px(TAB_WIDEST))
            .min_w(px(TAB_NARROWEST))
            .flex_shrink(1.)
            .cursor_pointer()
            .map(|d| {
                if active {
                    d.bg(content(0.14))
                } else {
                    d.text_color(content(0.65))
                        .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                }
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.hovered_tab = Some(ix);
                } else if this.hovered_tab == Some(ix) {
                    this.hovered_tab = None;
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    if ix != this.active {
                        this.show_tab(ix, window, cx);
                    }
                }),
            )
            .on_drag(
                DraggedTab {
                    ix,
                    label: title.clone(),
                },
                |dragged, _, _, cx| cx.new(|_| dragged.clone()),
            )
            .drag_over::<DraggedTab>(|s, _, _, _| s.bg(content(0.14)))
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                if dragged.ix != ix {
                    feedback::haptic(Haptic::Generic, cx);
                }
                this.move_tab(dragged.ix, ix, cx);
            }))
            // ✕ sits over the name's end, so showing it moves nothing.
            .when(hovered, |d| d.pr(px(24.)))
            .when_some(target, |d, target| {
                let drag = self.drag.clone();
                offers(d, move |_| drag.offer(target.clone()))
            })
            .when(self.drag.outlines(&Spot::Tab(ix)), |d| {
                d.child(
                    self.drag
                        .pulsed(theme::drop_outline().map(crate::theme::pill)),
                )
            })
            .child(div().min_w_0().truncate().child(title))
            .when(hovered, |d| {
                d.child(
                    div().absolute().top(px(2.)).right(px(2.)).child(
                        theme::tip_below(
                            row_icon_button(
                                ("tab-close", ix),
                                "Close Tab",
                                "cancel-01",
                                content(0.55),
                            ),
                            "Close Tab",
                        )
                        .debug_selector(move || format!("tab-close-{ix}"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.close_tab(ix, window, cx)),
                        ),
                    ),
                )
            })
    }
}
