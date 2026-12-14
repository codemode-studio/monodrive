//! The Keyboard page: every command's shortcut, and recording a new one.

use super::*;

impl SettingsView {
    /// The search bar pinned above the Keyboard page's scrolling list.
    pub(super) fn keyboard_search_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focused = self.keyboard_search.focus_handle(cx).is_focused(window);
        let typed = !self.keyboard_search.read(cx).text().is_empty();
        div()
            .flex_shrink_0()
            .border_b_1()
            .border_color(content(0.06))
            .flex()
            .justify_center()
            .child(
                div().w_full().max_w(px(620.)).px_6().py_3().child(
                    theme::field(if focused { accent() } else { content(0.12) })
                        .debug_selector(|| "keyboard-search".into())
                        .h(px(theme::FIELD_HEIGHT))
                        .pl_2()
                        .pr_1()
                        .gap_2()
                        .child(icon("search", 14.).text_color(content(if focused || typed {
                            1.
                        } else {
                            0.55
                        })))
                        .child(div().flex_1().min_w_0().child(self.keyboard_search.clone()))
                        .when(typed, |d| {
                            d.child(
                                theme::tip_below(
                                    theme::row_icon_button(
                                        "clear-keyboard-search",
                                        "Clear Search",
                                        "cancel-01",
                                        content(0.55),
                                    ),
                                    "Clear Search",
                                )
                                .debug_selector(|| "clear-keyboard-search".into())
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.clear_keyboard_search(cx);
                                        let focus = this.keyboard_search.focus_handle(cx);
                                        window.focus(&focus, cx);
                                    },
                                )),
                            )
                        })
                        .when(!focused && !typed, |d| {
                            d.child(
                                div()
                                    .text_size(px(theme::TEXT_CAPTION))
                                    .text_color(content(0.65))
                                    .pr_2()
                                    .child(commands::label("cmd-f")),
                            )
                        }),
                ),
            )
    }

    /// Every command and its shortcut, grouped as in the menu bar.
    pub(super) fn keyboard(&self, p: &Preferences, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let query = self.keyboard_search.read(cx).text().trim().to_owned();
        let all: Vec<_> = commands::all()
            .into_iter()
            .filter(|command| !commands::hidden(command, p))
            .filter(|command| {
                let keys = command.shortcuts(&p.shortcuts);
                matches_query(command, &keys, &query)
            })
            .collect();
        let mut page = Vec::new();
        if let Some(error) = &self.recording_error {
            page.push(
                div()
                    .px_1()
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(theme::danger())
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        if all.is_empty() && !query.is_empty() {
            page.push(
                div()
                    .debug_selector(|| "keyboard-search-empty".into())
                    .py_8()
                    .text_center()
                    .text_size(px(theme::TEXT_BODY))
                    .text_color(content(0.65))
                    .child(format!("No shortcuts match \"{query}\"."))
                    .into_any_element(),
            );
            return page;
        }
        for group_of in Group::ALL {
            let rows: Vec<_> = all
                .iter()
                .filter(|command| command.group == group_of)
                .map(|command| {
                    let id = command.id();
                    let context = command.context;
                    let recording = self.recording == Some(id);
                    let changed = p.shortcuts.contains_key(id);
                    let keys = command.shortcuts(&p.shortcuts);
                    let shown = if recording {
                        "Type a shortcut…".to_string()
                    } else if keys.is_empty() {
                        "None".to_string()
                    } else {
                        keys.iter()
                            .map(|keys| commands::label(keys))
                            .collect::<Vec<_>>()
                            .join("  ")
                    };
                    let button = theme::button(id, ButtonLook::Secondary)
                        .aria_label(format!("{}: {shown}", command.title))
                        .min_w(px(96.))
                        .border_1()
                        .border_color(if recording {
                            accent()
                        } else {
                            gpui::transparent_black()
                        })
                        .when(recording, |d| d.bg(accent().opacity(0.2)))
                        .when(keys.is_empty() && !recording, |d| {
                            d.text_color(content(0.65))
                        })
                        .child(shown)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.start_recording(id, context, window, cx)
                        }));
                    row(
                        command.title,
                        None,
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(changed, |d| {
                                d.child(
                                    theme::tip(
                                        theme::row_icon_button(
                                            SharedString::from(format!("reset-{id}")),
                                            "Use the default",
                                            "rotate-ccw",
                                            content(0.55),
                                        ),
                                        "Use the default",
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| this.reset_shortcut(id, context, cx),
                                    )),
                                )
                            })
                            .child(self.focusable(id, true, button, cx)),
                    )
                })
                .collect();
            if !rows.is_empty() {
                page.push(group(group_of.label(), None, rows));
            }
        }
        page
    }

    /// Records the next key press as `id`'s shortcut, ahead of everything
    /// that would otherwise run it: ⌘, records rather than opening Settings.
    pub(super) fn start_recording(
        &mut self,
        id: &'static str,
        context: Option<&'static str>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recording = Some(id);
        self.recording_error = None;
        let this = cx.weak_entity();
        self.recorder = Some(cx.intercept_keystrokes(move |event, _, cx| {
            let keystroke = event.keystroke.clone();
            let m = keystroke.modifiers;
            // Tab gives up and moves on, so recording never traps the keyboard.
            let tab = keystroke.key == "tab" && !(m.platform || m.control || m.alt);
            if !tab {
                cx.stop_propagation();
            }
            let _ = this.update(cx, |this, cx| {
                if tab {
                    this.recording_error = None;
                    this.stop_recording(cx);
                } else {
                    this.record(id, context, &keystroke, cx);
                }
            });
        }));
        cx.notify();
    }

    /// Puts `id` back on its default keys, unless another command has taken
    /// one of them since.
    pub(super) fn reset_shortcut(
        &mut self,
        id: &'static str,
        context: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        let all = commands::all();
        let Some(command) = all.iter().find(|command| command.id() == id) else {
            return;
        };
        let taken = command.keys.iter().find_map(|keys| {
            let stroke = crate::keys::native(&gpui::Keystroke::parse(keys).ok()?)?;
            let other = commands::conflict(&stroke, id, context, cx)?;
            Some(format!(
                "{} is already used by {other}.",
                commands::label(keys)
            ))
        });
        match taken {
            Some(error) => self.recording_error = Some(error),
            None => {
                self.recording_error = None;
                preferences::update(cx, |p| {
                    p.shortcuts.remove(id);
                });
            }
        }
        cx.notify();
    }

    pub(super) fn stop_recording(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        self.recorder = None;
        cx.notify();
    }

    pub(super) fn record(
        &mut self,
        id: &'static str,
        context: Option<&'static str>,
        keystroke: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) {
        let m = keystroke.modifiers;
        let key = keystroke.key.as_str();
        match key {
            "escape" if !m.modified() => {
                self.recording_error = None;
                self.stop_recording(cx);
                return;
            }
            "backspace" | "delete" if !m.modified() => {
                preferences::update(cx, |p| {
                    p.shortcuts.insert(id.to_string(), None);
                });
                self.recording_error = None;
                self.stop_recording(cx);
                return;
            }
            _ => {}
        }
        if !cfg!(target_os = "macos") && m.platform {
            self.recording_error = Some("Super belongs to the desktop.".into());
            cx.notify();
            return;
        }
        let function_key = key.len() > 1 && key.starts_with('f') && key[1..].parse::<u8>().is_ok();
        if !(m.platform || m.control || m.alt || function_key) {
            self.recording_error = Some(
                if cfg!(target_os = "macos") {
                    "Use ⌘, ⌃ or ⌥ with a key, or a function key."
                } else {
                    "Use Ctrl or Alt with a key, or a function key."
                }
                .into(),
            );
            cx.notify();
            return;
        }
        // Kept as macOS writes it, as every shortcut is.
        let keys = crate::keys::mac_form(keystroke).unparse(gpui::OperatingSystem::Mac);
        if let Some(other) = commands::conflict(keystroke, id, context, cx) {
            self.recording_error = Some(format!(
                "{} is already used by {other}.",
                commands::label(&keys)
            ));
            cx.notify();
            return;
        }
        preferences::update(cx, |p| {
            p.shortcuts.insert(id.to_string(), Some(keys));
        });
        self.recording_error = None;
        self.stop_recording(cx);
    }
}

/// Whether `command` (with its active `keys`) matches `query`: every word in
/// `query` must appear in the title, group, displayed shortcut, raw binding,
/// or "none" when unbound.
pub(super) fn matches_query(command: &commands::Command, keys: &[String], query: &str) -> bool {
    let words: Vec<String> = query
        .split_whitespace()
        .map(|word| word.to_lowercase())
        .collect();
    if words.is_empty() {
        return true;
    }
    let mut haystack = format!(
        "{} {}",
        command.title.to_lowercase(),
        command.group.label().to_lowercase()
    );
    if keys.is_empty() {
        haystack.push_str(" none");
    } else {
        for raw in keys {
            let shown = commands::label(raw).to_lowercase();
            let raw_lower = raw.to_lowercase();
            haystack.push(' ');
            haystack.push_str(&shown);
            haystack.push(' ');
            haystack.push_str(&shown.replace('+', " "));
            haystack.push(' ');
            haystack.push_str(&raw_lower);
            haystack.push(' ');
            haystack.push_str(&raw_lower.replace('-', " "));
        }
    }
    words.iter().all(|word| haystack.contains(word.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keybind_search_matches_title_group_shortcut_and_unbound() {
        let all = commands::all();
        let new_tab = all.iter().find(|c| c.title == "New Tab").unwrap();
        let new_file = all.iter().find(|c| c.title == "New File").unwrap();
        let tab_keys = new_tab.shortcuts(&Default::default());
        let file_keys = new_file.shortcuts(&Default::default());

        assert!(matches_query(new_tab, &tab_keys, ""));
        assert!(matches_query(new_tab, &tab_keys, "tab"));
        assert!(matches_query(new_tab, &tab_keys, "file tab"));
        assert!(matches_query(new_tab, &tab_keys, "cmd-t"));
        assert!(matches_query(
            new_tab,
            &tab_keys,
            &commands::label(&tab_keys[0])
        ));
        assert!(!matches_query(new_tab, &tab_keys, "none"));
        assert!(!matches_query(new_tab, &tab_keys, "trash"));

        assert!(matches_query(new_file, &file_keys, "none"));
        assert!(matches_query(new_file, &file_keys, "file none"));
        assert!(!matches_query(new_file, &file_keys, "tab"));
    }
}
