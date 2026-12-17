use crate::macos::apps::AppInfo;
use crate::state::{
    hide_context_menu, hide_start_menu, open_context_menu, AppModel, ContextMenuEntry, MenuAction,
};
use crate::ui::theme::Theme;
use gpui::{
    canvas, div, img, prelude::*, px, Bounds, Context, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton,
    MouseDownEvent, Pixels, Point, Render, ScrollHandle, Subscription, UTF16Selection, Window,
};
use std::ops::Range;
use std::time::Duration;

/// Two-column floating Start Menu:
/// - Left column: Native-IME Search box + alphabetically grouped All Apps list (`A`, `B`, `C`, ...)
/// - Right column: 4-column "Pinned Apps" icon grid + vertical "Recent Apps" list
pub struct StartMenuView {
    model: Entity<AppModel>,
    focus_handle: FocusHandle,
    search_query: String,
    selected_range: Range<usize>,
    marked_range: Option<Range<usize>>,
    selected_index: usize,
    hovered_pinned_name: Option<String>,
    became_active_since_open: bool,
    apps_scroll: ScrollHandle,
    right_scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

impl StartMenuView {
    pub fn new(model: Entity<AppModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();

        // Skip background redraws while Start Menu is hidden (0% GPU/layout overhead at idle!)
        let obs_model = cx.observe(&model, |_, model, cx| {
            if model.read(cx).start_menu_open {
                cx.notify();
            }
        });
        let obs_act = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.became_active_since_open = true;
                window.focus(&this.focus_handle, cx);
                cx.notify();
                return;
            }

            let (is_open, ctx_open, elapsed) = {
                let m = this.model.read(cx);
                (
                    m.start_menu_open,
                    m.context_menu_open,
                    m.start_menu_opened_at
                        .map(|t| t.elapsed())
                        .unwrap_or(Duration::from_secs(10)),
                )
            };

            if !is_open || ctx_open {
                return;
            }

            // On first activation of an Accessory app, WindowServer may fire a transient
            // resign-key notification while activating; ignore blurs inside that short window.
            let grace = if this.became_active_since_open {
                Duration::from_millis(180)
            } else {
                Duration::from_millis(450)
            };

            if elapsed >= grace {
                hide_start_menu(cx);
            }
        });

        // Focus search immediately at creation so frame 0 already registers EntityInputHandler
        window.focus(&focus_handle, cx);

        Self {
            model,
            focus_handle,
            search_query: String::new(),
            selected_range: 0..0,
            marked_range: None,
            selected_index: 0,
            hovered_pinned_name: None,
            became_active_since_open: false,
            apps_scroll: ScrollHandle::new(),
            right_scroll: ScrollHandle::new(),
            _subs: vec![obs_model, obs_act],
        }
    }

    /// Reset search & focus search input each time Start Menu opens.
    pub fn reset_for_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_query.clear();
        self.selected_range = 0..0;
        self.marked_range = None;
        self.selected_index = 0;
        self.hovered_pinned_name = None;
        self.became_active_since_open = false;
        window.focus(&self.focus_handle, cx);
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn clear_search(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.search_query.clear();
        self.selected_range = 0..0;
        self.marked_range = None;
        self.selected_index = 0;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn clamp_to_char_boundary(&self, byte_idx: usize) -> usize {
        let mut idx = byte_idx.min(self.search_query.len());
        while idx > 0 && !self.search_query.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn offset_from_utf16(&self, utf16_offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.search_query.chars() {
            if utf16_count >= utf16_offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, utf8_offset: usize) -> usize {
        let clamped = self.clamp_to_char_boundary(utf8_offset);
        self.search_query[..clamped].encode_utf16().count()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn prev_char_boundary(&self, byte_idx: usize) -> usize {
        let idx = self.clamp_to_char_boundary(byte_idx);
        self.search_query[..idx]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn filtered_apps(&self, cx: &gpui::App) -> Vec<AppInfo> {
        let apps = &self.model.read(cx).installed_apps;
        let q = self.search_query.trim().to_lowercase();
        if q.is_empty() {
            return apps.clone();
        }

        let mut ranked: Vec<(u8, AppInfo)> = Vec::new();
        for app in apps {
            let lower = app.name.to_lowercase();
            if lower.starts_with(&q) {
                ranked.push((0, app.clone()));
            } else if lower
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w.starts_with(&q))
            {
                ranked.push((1, app.clone()));
            } else if lower.contains(&q) {
                ranked.push((2, app.clone()));
            } else if is_subsequence(&q, &lower) {
                ranked.push((3, app.clone()));
            }
        }

        ranked.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()))
        });
        ranked.into_iter().map(|(_, app)| app).collect()
    }

    fn launch_and_close(&self, app_path: String, cx: &mut gpui::App) {
        launch_and_close_app(&self.model, app_path, cx);
    }

    /// Control keys only; printable characters & IME composition are handled exclusively
    /// by `EntityInputHandler` so keys never duplicate and Vietnamese/CJK IME works natively.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // While an IME is composing marked text (e.g. macOS Telex), let IME process Backspace/Enter
        if self.marked_range.is_some() && event.keystroke.key != "escape" {
            return;
        }

        let ks = &event.keystroke;

        match ks.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                if !self.search_query.is_empty() || self.marked_range.is_some() {
                    self.clear_search(window, cx);
                } else {
                    hide_start_menu(cx);
                }
            }
            "backspace" => {
                cx.stop_propagation();
                if ks.modifiers.platform {
                    self.clear_search(window, cx);
                } else if !self.selected_range.is_empty() {
                    let start = self.clamp_to_char_boundary(self.selected_range.start);
                    let end = self.clamp_to_char_boundary(self.selected_range.end);
                    self.search_query.replace_range(start..end, "");
                    self.selected_range = start..start;
                    self.selected_index = 0;
                    window.notify_text_input_changed(&self.focus_handle);
                    cx.notify();
                } else if self.selected_range.start > 0 {
                    let end = self.clamp_to_char_boundary(self.selected_range.start);
                    let start = self.prev_char_boundary(end);
                    self.search_query.replace_range(start..end, "");
                    self.selected_range = start..start;
                    self.selected_index = 0;
                    window.notify_text_input_changed(&self.focus_handle);
                    cx.notify();
                }
            }
            "delete" => {
                cx.stop_propagation();
                if !self.selected_range.is_empty() {
                    let start = self.clamp_to_char_boundary(self.selected_range.start);
                    let end = self.clamp_to_char_boundary(self.selected_range.end);
                    self.search_query.replace_range(start..end, "");
                    self.selected_range = start..start;
                    self.selected_index = 0;
                    window.notify_text_input_changed(&self.focus_handle);
                    cx.notify();
                }
            }
            "down" => {
                cx.stop_propagation();
                let count = self.filtered_apps(cx).len();
                if count > 0 {
                    self.selected_index = (self.selected_index + 1).min(count - 1);
                    cx.notify();
                }
            }
            "up" => {
                cx.stop_propagation();
                if self.selected_index > 0 {
                    self.selected_index -= 1;
                    cx.notify();
                }
            }
            "enter" => {
                cx.stop_propagation();
                let apps = self.filtered_apps(cx);
                if let Some(app) = apps.get(self.selected_index).or_else(|| apps.first()) {
                    let path = app.path.clone();
                    self.launch_and_close(path, cx);
                }
            }
            "tab" => {
                cx.stop_propagation();
            }
            "v" if ks.modifiers.platform => {
                cx.stop_propagation();
                if let Some(item) = cx.read_from_clipboard() {
                    if let Some(text) = item.text() {
                        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                        if !clean.is_empty() {
                            self.replace_text_in_range(None, &clean, window, cx);
                        }
                    }
                }
            }
            "a" if ks.modifiers.platform => {
                cx.stop_propagation();
                self.selected_range = 0..self.search_query.len();
                window.notify_text_selection_changed(&self.focus_handle);
                cx.notify();
            }
            "u" if ks.modifiers.control => {
                cx.stop_propagation();
                self.clear_search(window, cx);
            }
            _ => {}
        }
    }
}

impl EntityInputHandler for StartMenuView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.search_query[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: false,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.search_query.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clean: String = new_text.chars().filter(|c| !c.is_control()).collect();
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());

        let start = self.clamp_to_char_boundary(range.start);
        let end = self.clamp_to_char_boundary(range.end).max(start);

        self.search_query.replace_range(start..end, &clean);
        let new_cursor = start + clean.len();
        self.selected_range = new_cursor..new_cursor;
        self.marked_range = None;
        self.selected_index = 0;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clean: String = new_text.chars().filter(|c| !c.is_control()).collect();
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());

        let start = self.clamp_to_char_boundary(range.start);
        let end = self.clamp_to_char_boundary(range.end).max(start);

        self.search_query.replace_range(start..end, &clean);
        if !clean.is_empty() {
            self.marked_range = Some(start..start + clean.len());
        } else {
            self.marked_range = None;
        }

        let start_utf16 = self.offset_to_utf16(start);
        let inserted_utf16 = clean.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|sel| {
                self.range_from_utf16(
                    &(start_utf16 + sel.start.min(inserted_utf16)
                        ..start_utf16 + sel.end.min(inserted_utf16)),
                )
            })
            .unwrap_or(start + clean.len()..start + clean.len());

        self.selected_index = 0;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.offset_to_utf16(self.search_query.len()))
    }
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = needle.chars();
    let mut current = match chars.next() {
        Some(c) => c,
        None => return true,
    };
    for h in haystack.chars() {
        if h == current {
            match chars.next() {
                Some(next) => current = next,
                None => return true,
            }
        }
    }
    false
}

impl Focusable for StartMenuView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for StartMenuView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model_ref = self.model.read(cx);
        if !model_ref.start_menu_open {
            return div().id("start-menu-hidden").into_any_element();
        }
        let icon_cache = model_ref.icon_cache.clone();
        let recent_apps = model_ref.resolved_recent_apps();

        let pinned_apps: Vec<AppInfo> = model_ref
            .config
            .pinned_start_apps
            .iter()
            .filter_map(|p| {
                model_ref
                    .apps_by_path
                    .get(p)
                    .cloned()
                    .or_else(|| AppInfo::from_path(std::path::Path::new(p)))
            })
            .collect();

        let is_searching = !self.search_query.trim().is_empty();
        let cached_groups = if is_searching {
            Vec::new()
        } else {
            model_ref.grouped_apps.clone()
        };
        let total_apps_len = model_ref.installed_apps.len();

        let filtered = if is_searching {
            self.filtered_apps(cx)
        } else {
            Vec::new()
        };
        let list_len = if is_searching {
            filtered.len()
        } else {
            total_apps_len
        };
        let is_focused = self.focus_handle.is_focused(window);
        let selected_idx = self.selected_index.min(list_len.saturating_sub(1));
        let query_text = self.search_query.clone();
        let has_selection = !self.selected_range.is_empty();
        let hovered_pinned = self.hovered_pinned_name.clone();
        let view_entity = cx.entity().clone();
        let model_entity = self.model.clone();

        // Register native NSTextInputClient / IME handler for the focused search box
        let input_handler_canvas = {
            let fh = self.focus_handle.clone();
            let view = view_entity.clone();
            canvas(
                move |_bounds, _window, _cx| {},
                move |bounds, _, window, cx| {
                    window.handle_input(
                        &fh,
                        ElementInputHandler::new(bounds, view.clone()),
                        cx,
                    );
                },
            )
            .absolute()
            .size_full()
        };

        // -------------------------------------------------------------------
        // Left Column: Search box + Alphabetically grouped All Apps list
        // -------------------------------------------------------------------
        let search_box = div()
            .id("start-search-box")
            .relative()
            .h(px(32.0))
            .w_full()
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .when(query_text.is_empty(), |s| s.justify_center())
            .when(!query_text.is_empty(), |s| s.justify_between())
            .rounded(px(8.0))
            .bg(Theme::input_bg())
            .border_1()
            .border_color(if is_focused {
                Theme::input_focus_border()
            } else {
                Theme::input_border()
            })
            .cursor_text()
            .on_mouse_down(MouseButton::Left, {
                let fh = self.focus_handle.clone();
                let view = view_entity.clone();
                move |_, window, cx| {
                    cx.stop_propagation();
                    hide_context_menu(cx);
                    window.focus(&fh, cx);
                    view.update(cx, |v, cx| {
                        let end = v.search_query.len();
                        v.selected_range = end..end;
                        window.notify_text_selection_changed(&v.focus_handle);
                        cx.notify();
                    });
                }
            })
            .child(input_handler_canvas)
            .child(if query_text.is_empty() {
                div()
                    .text_size(px(13.0))
                    .text_color(Theme::text_muted())
                    .child("Search")
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(13.0))
                    .text_color(Theme::text_primary())
                    .child(
                        div()
                            .when(has_selection, |el| {
                                el.bg(Theme::accent().opacity(0.35)).rounded(px(3.0))
                            })
                            .child(query_text.clone()),
                    )
                    .when(is_focused && !has_selection, |el| {
                        el.child(
                            div()
                                .w(px(1.5))
                                .h(px(14.0))
                                .ml(px(1.0))
                                .bg(Theme::accent()),
                        )
                    })
                    .into_any_element()
            })
            .when(!query_text.is_empty(), |el| {
                el.child(
                    div()
                        .id("clear-search-btn")
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .text_size(px(12.0))
                        .text_color(Theme::text_muted())
                        .cursor_pointer()
                        .hover(|s| s.bg(Theme::row_hover_bg()).text_color(Theme::text_primary()))
                        .on_mouse_down(MouseButton::Left, {
                            let view = view_entity.clone();
                            move |_, window, cx| {
                                cx.stop_propagation();
                                view.update(cx, |v, cx| {
                                    v.clear_search(window, cx);
                                });
                            }
                        })
                        .child("×"),
                )
            });

        let all_apps_list = if is_searching {
            if filtered.is_empty() {
                div()
                    .py(px(28.0))
                    .flex()
                    .justify_center()
                    .text_size(px(13.0))
                    .text_color(Theme::text_muted())
                    .child("No matching apps")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .children(filtered.into_iter().enumerate().map(|(idx, app)| {
                        let is_selected = idx == selected_idx;
                        render_app_row(
                            ("search-app", idx),
                            app,
                            icon_cache.clone(),
                            is_selected,
                            model_entity.clone(),
                        )
                    }))
                    .into_any_element()
            }
        } else {
            let mut global_idx = 0usize;

            div()
                .flex()
                .flex_col()
                .children(cached_groups.into_iter().map(|(letter, apps)| {
                    let section_rows: Vec<_> = apps
                        .into_iter()
                        .map(|app| {
                            let id_idx = global_idx;
                            global_idx += 1;
                            render_app_row(
                                ("all-app", id_idx),
                                app,
                                icon_cache.clone(),
                                false,
                                model_entity.clone(),
                            )
                        })
                        .collect();

                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .pt(px(10.0))
                                .pb(px(4.0))
                                .px(px(6.0))
                                .text_size(px(12.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(Theme::text_primary())
                                .child(letter.to_string()),
                        )
                        .children(section_rows)
                }))
                .into_any_element()
        };

        let left_column = div()
            .w(px(250.0))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .p(px(12.0))
            .gap(px(8.0))
            .border_r_1()
            .border_color(Theme::divider())
            .child(search_box)
            .child(
                div()
                    .id("all-apps-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.apps_scroll)
                    .pr(px(2.0))
                    .child(all_apps_list),
            );

        // -------------------------------------------------------------------
        // Right Column: "Pinned Apps" 4-column grid + "Recent Apps" list
        // -------------------------------------------------------------------
        let pinned_rows: Vec<Vec<(usize, AppInfo)>> = pinned_apps
            .into_iter()
            .enumerate()
            .collect::<Vec<_>>()
            .chunks(4)
            .map(|c| c.to_vec())
            .collect();

        let pinned_grid = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .children(pinned_rows.into_iter().enumerate().map(|(r_idx, chunk)| {
                let pad_count = 4usize.saturating_sub(chunk.len());
                div()
                    .id(("pinned-row", r_idx))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .children(chunk.into_iter().map(|(idx, app)| {
                        let icon = icon_cache.get(&app.path);
                        let path_click = app.path.clone();
                        let path_rclick = app.path.clone();
                        let name_rclick = app.name.clone();
                        let name_hover = app.name.clone();
                        let model_click = model_entity.clone();
                        let model_rclick = model_entity.clone();
                        let view_hover = view_entity.clone();

                        div()
                            .id(("pinned-tile", idx))
                            .w(px(62.0))
                            .h(px(56.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(11.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(Theme::row_hover_bg()))
                            .on_hover(move |hovered, _, cx| {
                                let label = if *hovered {
                                    Some(name_hover.clone())
                                } else {
                                    None
                                };
                                view_hover.update(cx, |v, cx| {
                                    if v.hovered_pinned_name != label {
                                        v.hovered_pinned_name = label;
                                        cx.notify();
                                    }
                                });
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                launch_and_close_app(&model_click, path_click.clone(), cx);
                            })
                            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                                cx.stop_propagation();
                                open_start_app_context_menu(
                                    &model_rclick,
                                    path_rclick.clone(),
                                    name_rclick.clone(),
                                    event,
                                    window,
                                    cx,
                                );
                            })
                            .child(if let Some(icon) = icon {
                                img(icon)
                                    .w(px(44.0))
                                    .h(px(44.0))
                                    .rounded(px(10.0))
                                    .into_any_element()
                            } else {
                                div()
                                    .w(px(42.0))
                                    .h(px(42.0))
                                    .rounded(px(10.0))
                                    .bg(Theme::tab_hover_bg())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Theme::text_primary())
                                    .child(app.name.chars().next().unwrap_or('A').to_string())
                                    .into_any_element()
                            })
                    }))
                    .children((0..pad_count).map(|p| {
                        div()
                            .id(("pinned-pad", r_idx * 4 + p))
                            .w(px(62.0))
                            .h(px(56.0))
                    }))
            }));

        let recent_list = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(recent_apps.into_iter().enumerate().map(|(idx, app)| {
                render_app_row(
                    ("recent-app", idx),
                    app,
                    icon_cache.clone(),
                    false,
                    model_entity.clone(),
                )
            }));

        let right_column = div()
            .id("start-right-scroll")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.right_scroll)
            .px(px(16.0))
            .py(px(16.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .mb(px(12.0))
                    .text_size(px(14.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::text_primary())
                    .child(hovered_pinned.unwrap_or_else(|| "Pinned Apps".to_string())),
            )
            .child(pinned_grid)
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .mt(px(16.0))
                    .mb(px(8.0))
                    .text_size(px(14.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::text_primary())
                    .child("Recent Apps"),
            )
            .child(recent_list);

        div()
            .id("start-menu-root")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .flex()
            .flex_row()
            .bg(Theme::menu_bg())
            .border_1()
            .border_color(Theme::menu_border())
            .rounded(px(14.0))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                hide_context_menu(cx);
            })
            .child(left_column)
            .child(right_column)
            .into_any_element()
    }
}

fn launch_and_close_app(model: &Entity<AppModel>, app_path: String, cx: &mut gpui::App) {
    hide_context_menu(cx);
    hide_start_menu(cx);
    model.update(cx, |m, cx| {
        m.config.record_recent_app(&app_path);
        cx.notify();
    });
    crate::macos::apps::launch_app(&app_path);
    model.read(cx).wake_window_watcher();
}

fn open_start_app_context_menu(
    model: &Entity<AppModel>,
    app_path: String,
    app_name: String,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let (display_id, in_start, in_taskbar, is_running) = {
        let m = model.read(cx);
        (
            m.start_menu_display_id,
            m.config.is_pinned_to_start(&app_path),
            m.config.is_pinned_to_taskbar(&app_path),
            m.snapshot.running_app_paths.contains(&app_path),
        )
    };

    let mut entries = vec![
        ContextMenuEntry::Item {
            label: format!("Open {}", app_name),
            danger: false,
            action: MenuAction::LaunchApp(app_path.clone()),
        },
        ContextMenuEntry::Separator,
        ContextMenuEntry::Item {
            label: if in_start {
                "Unpin from Start Menu".to_string()
            } else {
                "Pin to Start Menu".to_string()
            },
            danger: false,
            action: MenuAction::TogglePinStart(app_path.clone()),
        },
        ContextMenuEntry::Item {
            label: if in_taskbar {
                "Unpin from MacBar".to_string()
            } else {
                "Pin to MacBar".to_string()
            },
            danger: false,
            action: MenuAction::TogglePinTaskbar(app_path.clone()),
        },
    ];

    if is_running {
        entries.push(ContextMenuEntry::Separator);
        entries.push(ContextMenuEntry::Item {
            label: format!("Quit {}", app_name),
            danger: true,
            action: MenuAction::QuitAppPath(app_path),
        });
    }

    open_context_menu(window, event.position, display_id, false, entries, cx);
}

fn render_app_row(
    id: (&'static str, usize),
    app: AppInfo,
    icon_cache: std::sync::Arc<crate::macos::icons::IconCache>,
    is_selected: bool,
    model: Entity<AppModel>,
) -> impl IntoElement {
    let icon = icon_cache.get(&app.path);
    let path_click = app.path.clone();
    let path_rclick = app.path.clone();
    let name_rclick = app.name.clone();
    let model_click = model.clone();
    let model_rclick = model;

    div()
        .id(id)
        .h(px(33.0))
        .w_full()
        .px(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .rounded(px(7.0))
        .cursor_pointer()
        .when(is_selected, |s| s.bg(Theme::row_selected_bg()))
        .when(!is_selected, |s| s.hover(|h| h.bg(Theme::row_hover_bg())))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            launch_and_close_app(&model_click, path_click.clone(), cx);
        })
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            open_start_app_context_menu(
                &model_rclick,
                path_rclick.clone(),
                name_rclick.clone(),
                event,
                window,
                cx,
            );
        })
        .child(if let Some(icon) = icon {
            img(icon)
                .w(px(23.0))
                .h(px(23.0))
                .flex_shrink_0()
                .rounded(px(5.0))
                .into_any_element()
        } else {
            div()
                .w(px(23.0))
                .h(px(23.0))
                .flex_shrink_0()
                .rounded(px(5.0))
                .bg(Theme::tab_hover_bg())
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .text_color(Theme::text_primary())
                .child(app.name.chars().next().unwrap_or('A').to_string())
                .into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(13.0))
                .text_color(Theme::text_primary())
                .child(app.name),
        )
}
