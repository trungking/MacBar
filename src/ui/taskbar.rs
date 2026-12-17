use crate::macos::windows::{
    activate_or_minimize_window, close_window, request_accessibility_permission, WindowItem,
};
use crate::state::{
    hide_context_menu, hide_start_menu, open_context_menu, toggle_start_menu, AppModel,
    ContextMenuEntry, MenuAction,
};
use crate::ui::theme::Theme;
use gpui::{
    div, img, prelude::*, px, Context, DragMoveEvent, Entity, FontWeight, MouseButton,
    MouseDownEvent, Render, RenderImage, SharedString, Subscription, Window,
};
use std::collections::HashSet;
use std::sync::Arc;

/// Drag payload for reordering open window tabs on the taskbar.
#[derive(Clone)]
struct DragWindowTab {
    win_id: u32,
    display_id: u32,
    title: String,
    app_name: String,
    icon: Option<Arc<RenderImage>>,
    icon_size: f32,
    tab_width: f32,
    tab_height: f32,
}

impl Render for DragWindowTab {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let icon = self.icon.clone();
        let title = self.title.clone();
        let fallback = self.app_name.chars().next().unwrap_or('W').to_string();
        let icon_size = self.icon_size;
        let icon_pad = ((self.tab_height - 2.0 - icon_size) / 2.0).max(1.0);

        div()
            .w(px(self.tab_width.min(200.0)))
            .h(px(self.tab_height))
            .pl(px(icon_pad))
            .pr(px(icon_pad + 6.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .rounded(px(8.0))
            .bg(Theme::tab_drag_preview_bg())
            .border_1()
            .border_color(Theme::tab_drop_border())
            .shadow_md()
            .child(if let Some(icon) = icon {
                img(icon)
                    .w(px(icon_size))
                    .h(px(icon_size))
                    .flex_shrink_0()
                    .rounded(px(6.0))
                    .into_any_element()
            } else {
                let fb_sz = (icon_size - 6.0).max(20.0);
                div()
                    .w(px(fb_sz))
                    .h(px(fb_sz))
                    .flex_shrink_0()
                    .rounded(px(6.0))
                    .bg(Theme::tab_hover_bg())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(Theme::text_primary())
                    .child(fallback)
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
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(Theme::text_primary())
                    .child(title),
            )
    }
}

/// Drag payload for reordering pinned app icons on the taskbar.
#[derive(Clone)]
struct DragPinnedApp {
    app_path: String,
    app_name: String,
    icon: Option<Arc<RenderImage>>,
    icon_size: f32,
    btn_size: f32,
}

impl Render for DragPinnedApp {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let icon = self.icon.clone();
        let fallback = self.app_name.chars().next().unwrap_or('A').to_string();
        let box_sz = self.btn_size;

        div()
            .w(px(box_sz))
            .h(px(box_sz))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .bg(Theme::tab_drag_preview_bg())
            .border_1()
            .border_color(Theme::tab_drop_border())
            .shadow_md()
            .child(if let Some(icon) = icon {
                img(icon)
                    .w(px(self.icon_size))
                    .h(px(self.icon_size))
                    .rounded(px(6.0))
                    .into_any_element()
            } else {
                div()
                    .text_size(px(12.0))
                    .text_color(Theme::text_primary())
                    .child(fallback)
                    .into_any_element()
            })
    }
}

/// Docked bottom taskbar view rendered independently on each connected monitor.
/// Shows the shared Start button, unopened pinned apps, and all open windows on `display_id`
/// (with opened pinned apps placed first in uniform-width draggable tabs).
pub struct TaskbarView {
    display_id: u32,
    model: Entity<AppModel>,
    _sub: Subscription,
}

impl TaskbarView {
    pub fn new(display_id: u32, model: Entity<AppModel>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            display_id,
            model,
            _sub: sub,
        }
    }
}

fn handle_pinned_click(
    model: &Entity<AppModel>,
    display_id: u32,
    app_path: String,
    cx: &mut gpui::App,
) {
    hide_context_menu(cx);
    hide_start_menu(cx);

    let matching_win = {
        let m = model.read(cx);
        // Prefer a window of this app on THIS display first, otherwise any display
        m.snapshot
            .windows
            .iter()
            .find(|w| w.app_path == app_path && w.display_id == display_id)
            .or_else(|| m.snapshot.windows.iter().find(|w| w.app_path == app_path))
            .cloned()
    };

    if let Some(win) = matching_win {
        let wake_tx = model.update(cx, |m, cx| {
            if win.is_focused && !win.is_minimized {
                m.optimistic_minimize_window(win.id);
            } else {
                m.optimistic_focus_window(win.id);
            }
            cx.notify();
            m.wake_watcher.clone()
        });
        activate_or_minimize_window(win, true, Some(wake_tx));
    } else {
        model.update(cx, |m, cx| {
            m.config.record_recent_app(&app_path);
            cx.notify();
        });
        crate::macos::apps::launch_app(&app_path);
        model.read(cx).wake_window_watcher();
    }
}

fn open_bar_context_menu(
    model: &Entity<AppModel>,
    display_id: u32,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let (hide_dock, launch_at_login) = {
        let cfg = &model.read(cx).config;
        (cfg.hide_macos_dock, cfg.launch_at_login)
    };
    let entries = vec![
        ContextMenuEntry::Item {
            label: "Activity Monitor".to_string(),
            danger: false,
            action: MenuAction::OpenActivityMonitor,
        },
        ContextMenuEntry::Separator,
        ContextMenuEntry::Item {
            label: "Settings...".to_string(),
            danger: false,
            action: MenuAction::OpenSettings(display_id),
        },
        ContextMenuEntry::Item {
            label: if hide_dock {
                "✓ Hide macOS Dock".to_string()
            } else {
                "Hide macOS Dock".to_string()
            },
            danger: false,
            action: MenuAction::ToggleHideMacosDock,
        },
        ContextMenuEntry::Item {
            label: if launch_at_login {
                "✓ Launch at Login".to_string()
            } else {
                "Launch at Login".to_string()
            },
            danger: false,
            action: MenuAction::ToggleLaunchAtLogin,
        },
        ContextMenuEntry::Item {
            label: "Rescan Applications".to_string(),
            danger: false,
            action: MenuAction::RefreshApps,
        },
        ContextMenuEntry::Separator,
        ContextMenuEntry::Item {
            label: "Quit MacBar".to_string(),
            danger: true,
            action: MenuAction::QuitTaskbar,
        },
    ];
    open_context_menu(window, event.position, display_id, true, entries, cx);
}

fn open_pinned_context_menu(
    model: &Entity<AppModel>,
    display_id: u32,
    app_path: String,
    app_name: String,
    is_running: bool,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let in_start = model.read(cx).config.is_pinned_to_start(&app_path);
    let mut entries = vec![
        ContextMenuEntry::Item {
            label: format!("Open {}", app_name),
            danger: false,
            action: MenuAction::LaunchApp(app_path.clone()),
        },
        ContextMenuEntry::Separator,
        ContextMenuEntry::Item {
            label: "Unpin from MacBar".to_string(),
            danger: false,
            action: MenuAction::TogglePinTaskbar(app_path.clone()),
        },
        ContextMenuEntry::Item {
            label: if in_start {
                "Unpin from Start Menu".to_string()
            } else {
                "Pin to Start Menu".to_string()
            },
            danger: false,
            action: MenuAction::TogglePinStart(app_path.clone()),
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

    open_context_menu(window, event.position, display_id, true, entries, cx);
}

fn open_window_context_menu(
    model: &Entity<AppModel>,
    display_id: u32,
    item: WindowItem,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let (in_taskbar, in_start, ax_trusted) = {
        let m = model.read(cx);
        (
            m.config.is_pinned_to_taskbar(&item.app_path),
            m.config.is_pinned_to_start(&item.app_path),
            m.snapshot.accessibility_trusted,
        )
    };

    let mut entries = Vec::new();
    if item.is_minimized || !item.is_focused {
        entries.push(ContextMenuEntry::Item {
            label: "Focus Window".to_string(),
            danger: false,
            action: MenuAction::FocusWindow(item.clone()),
        });
    } else {
        entries.push(ContextMenuEntry::Item {
            label: "Minimize Window".to_string(),
            danger: false,
            action: MenuAction::MinimizeWindow(item.clone()),
        });
    }

    if ax_trusted {
        entries.push(ContextMenuEntry::Item {
            label: "Close Window".to_string(),
            danger: false,
            action: MenuAction::CloseWindow(item.clone()),
        });
    }

    if !item.app_path.is_empty() {
        entries.push(ContextMenuEntry::Separator);
        entries.push(ContextMenuEntry::Item {
            label: if in_taskbar {
                "Unpin from MacBar".to_string()
            } else {
                "Pin to MacBar".to_string()
            },
            danger: false,
            action: MenuAction::TogglePinTaskbar(item.app_path.clone()),
        });
        entries.push(ContextMenuEntry::Item {
            label: if in_start {
                "Unpin from Start Menu".to_string()
            } else {
                "Pin to Start Menu".to_string()
            },
            danger: false,
            action: MenuAction::TogglePinStart(item.app_path.clone()),
        });
    }

    entries.push(ContextMenuEntry::Separator);
    entries.push(ContextMenuEntry::Item {
        label: format!("Quit {}", item.app_name),
        danger: true,
        action: MenuAction::QuitAppPid(item.pid),
    });

    open_context_menu(window, event.position, display_id, true, entries, cx);
}

impl Render for TaskbarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model_ref = self.model.read(cx);
        let icon_cache = model_ref.icon_cache.clone();
        let start_icon = icon_cache.get_start_icon();
        let start_active =
            model_ref.start_menu_open && model_ref.start_menu_display_id == self.display_id;
        let ax_trusted = model_ref.snapshot.accessibility_trusted;
        let bar_height = model_ref.config.bar_height;
        let tab_width = model_ref.config.tab_width;
        // Symmetric outer bar padding (top == bottom == left == right)
        // and uniform icon sizing across Start, pinned, and full-height recessed window tabs.
        let edge_pad: f32 = if bar_height >= 48.0 { 4.0 } else { 3.0 };
        let item_height = (bar_height - 2.0 * edge_pad).clamp(32.0, 50.0);
        let bar_icon_size = model_ref
            .config
            .pinned_icon_size
            .min((item_height - 4.0).max(24.0));
        // Full-height tab inner padding around icon: top == bottom == left == tab_icon_pad
        let tab_icon_pad = ((bar_height - 2.0 - bar_icon_size) / 2.0).max(2.0);
        let icon_btn_size = item_height;

        // Per-monitor window filtering: each monitor shows ONLY windows open on THIS monitor,
        // with pinned apps automatically placed first and preserving user drag order.
        let windows: Vec<WindowItem> = model_ref
            .windows_for_display(self.display_id)
            .into_iter()
            .cloned()
            .collect();

        // Hide the compact pinned icon on THIS monitor when the pinned app already has
        // an open window tab on THIS monitor (since its tab is already shown at the beginning!).
        let open_paths_on_display: HashSet<&str> =
            windows.iter().map(|w| w.app_path.as_str()).collect();

        let unopened_pinned_items: Vec<(String, String, bool)> = model_ref
            .config
            .pinned_taskbar_apps
            .iter()
            .filter(|p| !open_paths_on_display.contains(p.as_str()))
            .map(|p| {
                (
                    p.clone(),
                    model_ref.app_display_name(p),
                    model_ref.snapshot.running_app_paths.contains(p),
                )
            })
            .collect();

        let display_id = self.display_id;
        let model_entity = self.model.clone();

        // Start button: full-height & flush to left edge (x=0, y=0..bar_height) so Fitts's Law
        // bottom-left corner and bottom-edge clicks always hit reliably.
        let start_group: SharedString = format!("start-btn-{}", display_id).into();
        let start_btn = div()
            .id(("start-btn", display_id as usize))
            .group(start_group.clone())
            .h_full()
            .pl(px(edge_pad))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                toggle_start_menu(display_id, cx);
            })
            .on_mouse_down(MouseButton::Right, {
                let model = model_entity.clone();
                move |event, window, cx| {
                    cx.stop_propagation();
                    open_bar_context_menu(&model, display_id, event, window, cx);
                }
            })
            .child(
                div()
                    .relative()
                    .w(px(icon_btn_size))
                    .h(px(icon_btn_size))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .overflow_hidden()
                    .border_1()
                    .when(start_active, |s| {
                        s.bg(Theme::tab_active_bg())
                            .border_color(Theme::tab_active_border())
                    })
                    .when(!start_active, |s| {
                        s.border_color(gpui::transparent_black())
                            .group_hover(start_group, |h| h.bg(Theme::tab_hover_bg()))
                    })
                    .when(start_active, |s| {
                        s.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(1.0))
                                .bg(Theme::tab_active_inset_top()),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .h(px(1.0))
                                .bg(Theme::tab_active_inset_bottom()),
                        )
                    })
                    .when_some(start_icon, |el, icon| {
                        el.child(
                            img(icon)
                                .w(px(bar_icon_size))
                                .h(px(bar_icon_size))
                                .rounded(px(6.0)),
                        )
                    }),
            );

        // Unopened pinned app icons: full-height hit wrappers so clicking the bottom pixel works!
        let has_unopened_pinned = !unopened_pinned_items.is_empty();
        let pinned_strip = div()
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap(px(4.0))
            .children(unopened_pinned_items.into_iter().enumerate().map(
                |(idx, (path, name, is_running))| {
                    let icon = icon_cache.get(&path);
                    let model_click = model_entity.clone();
                    let model_rclick = model_entity.clone();
                    let model_drag_move = model_entity.clone();
                    let model_drop = model_entity.clone();
                    let path_click = path.clone();
                    let path_rclick = path.clone();
                    let path_drag_target = path.clone();
                    let path_drop_target = path.clone();
                    let name_rclick = name.clone();
                    let pinned_group: SharedString =
                        format!("pinned-{}-{}", display_id, idx).into();

                    let drag_payload = DragPinnedApp {
                        app_path: path.clone(),
                        app_name: name.clone(),
                        icon: icon.clone(),
                        icon_size: bar_icon_size,
                        btn_size: icon_btn_size,
                    };

                    div()
                        .id(("pinned-app", idx))
                        .group(pinned_group.clone())
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            handle_pinned_click(&model_click, display_id, path_click.clone(), cx);
                        })
                        .on_drag(drag_payload, |info: &DragPinnedApp, _, _, cx| {
                            cx.new(|_| info.clone())
                        })
                        .on_drag_move::<DragPinnedApp>(
                            move |event: &DragMoveEvent<DragPinnedApp>, _, cx| {
                                if event.bounds.contains(&event.event.position) {
                                    let dragged_path = event.drag(cx).app_path.clone();
                                    if dragged_path != path_drag_target {
                                        model_drag_move.update(cx, |m, cx| {
                                            if m.reorder_pinned_taskbar(
                                                &dragged_path,
                                                &path_drag_target,
                                            ) {
                                                cx.notify();
                                            }
                                        });
                                    }
                                }
                            },
                        )
                        .on_drop::<DragPinnedApp>(move |dragged, _, cx| {
                            if dragged.app_path != path_drop_target {
                                model_drop.update(cx, |m, cx| {
                                    if m.reorder_pinned_taskbar(
                                        &dragged.app_path,
                                        &path_drop_target,
                                    ) {
                                        cx.notify();
                                    }
                                });
                            }
                        })
                        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                            cx.stop_propagation();
                            open_pinned_context_menu(
                                &model_rclick,
                                display_id,
                                path_rclick.clone(),
                                name_rclick.clone(),
                                is_running,
                                event,
                                window,
                                cx,
                            );
                        })
                        .child(
                            div()
                                .relative()
                                .w(px(icon_btn_size))
                                .h(px(icon_btn_size))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(gpui::transparent_black())
                                .group_hover(pinned_group, |s| s.bg(Theme::tab_hover_bg()))
                                .child(if let Some(icon) = icon {
                                    img(icon)
                                        .w(px(bar_icon_size))
                                        .h(px(bar_icon_size))
                                        .rounded(px(6.0))
                                        .into_any_element()
                                } else {
                                    let fb_sz = (bar_icon_size - 6.0).max(20.0);
                                    div()
                                        .w(px(fb_sz))
                                        .h(px(fb_sz))
                                        .rounded(px(6.0))
                                        .bg(Theme::tab_hover_bg())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(12.0))
                                        .text_color(Theme::text_primary())
                                        .child(name.chars().next().unwrap_or('A').to_string())
                                        .into_any_element()
                                })
                                .when(is_running, |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .bottom(px(1.5))
                                            .w(px(6.0))
                                            .h(px(2.0))
                                            .rounded_full()
                                            .bg(Theme::running_dot()),
                                    )
                                }),
                        )
                },
            ));

        // Match open window tab icons to the exact same size as Start & pinned icons.
        let tab_icon_size = bar_icon_size;

        // Open window buttons for THIS monitor: full-height hit wrappers (Fitts's Law bottom-edge
        // clickable), equal uniform width, draggable to sort, NO blue underline!
        let windows_strip = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .overflow_x_hidden()
            .children(windows.into_iter().map(|win| {
                let icon = icon_cache.get(&win.app_path);
                let is_focused = win.is_focused;
                let is_minimized = win.is_minimized;
                let title = win.title.clone();
                let win_id = win.id;
                let win_left = win.clone();
                let win_mid = win.clone();
                let win_right = win.clone();
                let model_left = model_entity.clone();
                let model_mid = model_entity.clone();
                let model_right = model_entity.clone();
                let model_drag_move = model_entity.clone();
                let model_drop = model_entity.clone();
                let tab_group: SharedString = format!("win-tab-{}-{}", display_id, win_id).into();

                let drag_payload = DragWindowTab {
                    win_id,
                    display_id,
                    title: title.clone(),
                    app_name: win.app_name.clone(),
                    icon: icon.clone(),
                    icon_size: tab_icon_size,
                    tab_width,
                    tab_height: item_height,
                };

                let text_color = if is_focused {
                    Theme::text_primary()
                } else if is_minimized {
                    Theme::text_minimized()
                } else {
                    Theme::text_secondary()
                };

                div()
                    .id(("win-tab", win_id as usize))
                    .group(tab_group.clone())
                    .w(px(tab_width))
                    .min_w(px(64.0))
                    .max_w(px(tab_width))
                    .h_full()
                    .pt(px(1.0))
                    .flex_shrink(1.0)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        hide_context_menu(cx);
                        hide_start_menu(cx);
                        let wake_tx = model_left.update(cx, |m, cx| {
                            if win_left.is_focused && !win_left.is_minimized {
                                m.optimistic_minimize_window(win_left.id);
                            } else {
                                m.optimistic_focus_window(win_left.id);
                            }
                            cx.notify();
                            m.wake_watcher.clone()
                        });
                        activate_or_minimize_window(win_left.clone(), true, Some(wake_tx));
                    })
                    .on_drag(drag_payload, |info: &DragWindowTab, _, _, cx| {
                        cx.new(|_| info.clone())
                    })
                    .on_drag_move::<DragWindowTab>(
                        move |event: &DragMoveEvent<DragWindowTab>, _, cx| {
                            if event.bounds.contains(&event.event.position) {
                                let drag = event.drag(cx);
                                if drag.display_id == display_id && drag.win_id != win_id {
                                    let dragged_id = drag.win_id;
                                    model_drag_move.update(cx, |m, cx| {
                                        if m.reorder_window(dragged_id, win_id) {
                                            cx.notify();
                                        }
                                    });
                                }
                            }
                        },
                    )
                    .on_drop::<DragWindowTab>(move |dragged, _, cx| {
                        if dragged.display_id == display_id && dragged.win_id != win_id {
                            model_drop.update(cx, |m, cx| {
                                if m.reorder_window(dragged.win_id, win_id) {
                                    cx.notify();
                                }
                            });
                        }
                    })
                    .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                        cx.stop_propagation();
                        hide_context_menu(cx);
                        let wake_tx = model_mid.read(cx).wake_watcher.clone();
                        close_window(win_mid.clone(), Some(wake_tx));
                    })
                    .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        cx.stop_propagation();
                        open_window_context_menu(
                            &model_right,
                            display_id,
                            win_right.clone(),
                            event,
                            window,
                            cx,
                        );
                    })
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h_full()
                            .pl(px(tab_icon_pad))
                            .pr(px(tab_icon_pad + 5.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .rounded(px(5.0))
                            .overflow_hidden()
                            .border_1()
                            .when(is_focused, |s| {
                                s.bg(Theme::tab_active_bg())
                                    .border_color(Theme::tab_active_border())
                            })
                            .when(!is_focused, |s| {
                                s.border_color(gpui::transparent_black())
                                    .group_hover(tab_group, |h| h.bg(Theme::tab_hover_bg()))
                            })
                            .when(is_focused, |s| {
                                s.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .right_0()
                                        .h(px(1.5))
                                        .bg(Theme::tab_active_inset_top()),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .bottom_0()
                                        .left_0()
                                        .right_0()
                                        .h(px(1.0))
                                        .bg(Theme::tab_active_inset_bottom()),
                                )
                            })
                            .child(if let Some(icon) = icon {
                                img(icon)
                                    .w(px(tab_icon_size))
                                    .h(px(tab_icon_size))
                                    .flex_shrink_0()
                                    .rounded(px(6.0))
                                    .when(is_minimized, |el| el.opacity(0.55))
                                    .into_any_element()
                            } else {
                                let fb_sz = (tab_icon_size - 6.0).max(20.0);
                                div()
                                    .w(px(fb_sz))
                                    .h(px(fb_sz))
                                    .flex_shrink_0()
                                    .rounded(px(6.0))
                                    .bg(Theme::tab_hover_bg())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.0))
                                    .text_color(text_color)
                                    .child(win.app_name.chars().next().unwrap_or('W').to_string())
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
                                    .font_weight(if is_focused {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(text_color)
                                    .child(title),
                            ),
                    )
            }));

        // Optional right-side Accessibility prompt badge (hidden once Accessibility is granted)
        let has_right_strip = !ax_trusted;
        let right_strip = div()
            .h_full()
            .pr(px(edge_pad))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .flex_shrink_0()
            .when(!ax_trusted, |el| {
                el.child(
                    div()
                        .id("ax-grant-pill")
                        .h_full()
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                            request_accessibility_permission();
                        })
                        .child(
                            div()
                                .h(px(26.0))
                                .px(px(10.0))
                                .flex()
                                .items_center()
                                .rounded(px(7.0))
                                .bg(Theme::warning_bg())
                                .border_1()
                                .border_color(Theme::warning_border())
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(Theme::warning_text())
                                .hover(|s| s.opacity(0.9))
                                .child("Enable Accessibility"),
                        ),
                )
            });

        div()
            .id(("taskbar-root", display_id as usize))
            .relative()
            .size_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .bg(Theme::bar_bg())
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                hide_context_menu(cx);
                hide_start_menu(cx);
            })
            .on_mouse_down(MouseButton::Right, {
                let model = model_entity.clone();
                move |event, window, cx| {
                    open_bar_context_menu(&model, display_id, event, window, cx);
                }
            })
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(1.0))
                    .bg(Theme::bar_border()),
            )
            .child(start_btn)
            .when(has_unopened_pinned, |el| el.child(pinned_strip))
            .child(windows_strip.when(!has_right_strip, |el| el.pr(px(edge_pad))))
            .when(has_right_strip, |el| el.child(right_strip))
    }
}
