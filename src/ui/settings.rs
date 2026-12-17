use crate::config::{StartHotkey, TaskbarConfig};
use crate::macos::hotkey::open_input_monitoring_settings;
use crate::macos::windows::request_accessibility_permission;
use crate::state::{refresh_all_taskbar_frames, AppModel};
use crate::ui::theme::Theme;
use gpui::{
    div, prelude::*, px, Context, Entity, FontWeight, MouseButton, Render, ScrollHandle,
    Subscription, Window,
};

/// Returns the compiled MacBar version (prefers `MACBAR_VERSION` from release tag, else `Cargo.toml`).
pub fn app_version() -> &'static str {
    option_env!("MACBAR_VERSION")
        .filter(|v| !v.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// Scrollable, resizable Taskbar Settings window with live-applied sizing,
/// Safe Area, macOS Dock hiding, and a universal "Record Hotkey" recorder.
pub struct SettingsView {
    model: Entity<AppModel>,
    scroll_handle: ScrollHandle,
    _sub: Subscription,
}

impl SettingsView {
    pub fn new(model: Entity<AppModel>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            scroll_handle: ScrollHandle::new(),
            _sub: sub,
        }
    }
}

fn render_toggle_row(
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    checked: bool,
    on_toggle: impl Fn(&mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w_full()
        .flex_shrink_0()
        .py(px(10.0))
        .px(px(14.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(14.0))
        .cursor_pointer()
        .hover(|s| s.bg(Theme::row_hover_bg()))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            on_toggle(cx);
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(Theme::text_primary())
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(Theme::text_muted())
                        .child(subtitle),
                ),
        )
        .child(
            div()
                .w(px(40.0))
                .h(px(22.0))
                .px(px(2.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .when(checked, |s| s.justify_end().bg(Theme::toggle_on_bg()))
                .when(!checked, |s| s.justify_start().bg(Theme::toggle_off_bg()))
                .rounded_full()
                .child(
                    div()
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded_full()
                        .bg(Theme::toggle_knob_bg())
                        .shadow_sm(),
                ),
        )
}

fn render_stepper_button(
    id: (&'static str, usize),
    label: &'static str,
    disabled: bool,
    on_click: impl Fn(&mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(28.0))
        .h(px(26.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .bg(Theme::control_bg())
        .border_1()
        .border_color(Theme::settings_card_border())
        .text_size(px(14.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(if disabled {
            Theme::text_muted()
        } else {
            Theme::text_primary()
        })
        .when(!disabled, |s| {
            s.cursor_pointer()
                .hover(|h| h.bg(Theme::control_hover_bg()))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    on_click(cx);
                })
        })
        .when(disabled, |s| s.opacity(0.45))
        .child(label)
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (cfg, current_hotkey, is_recording, tap_active, carbon_active, last_key_seen) = {
            let m = self.model.read(cx);
            (
                m.config.clone(),
                m.hotkey_state.hotkey(),
                m.hotkey_state.is_recording(),
                m.hotkey_state.is_tap_active(),
                m.hotkey_state.is_carbon_active(),
                m.hotkey_state.last_key_seen(),
            )
        };
        let tab_width = cfg.tab_width;
        let bar_height = cfg.bar_height;
        let pinned_icon_size = cfg.pinned_icon_size;
        let reserve_space = cfg.reserve_taskbar_space;
        let hide_dock = cfg.hide_macos_dock;
        let launch_at_login = cfg.launch_at_login;

        let model = self.model.clone();

        // Tab width visual fill ratio (100..=320 px)
        let tab_ratio = ((tab_width - 100.0) / 220.0).clamp(0.0, 1.0);
        let tab_presets: [f32; 5] = [130.0, 160.0, 180.0, 220.0, 260.0];
        let slider_steps: Vec<f32> = (0..=22).map(|i| 100.0 + (i as f32) * 10.0).collect();

        let appearance_card = div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .rounded(px(11.0))
            .bg(Theme::settings_card_bg())
            .border_1()
            .border_color(Theme::settings_card_border())
            // Row 1: App Tab Width
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(Theme::text_primary())
                                            .child("App Tab Width"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(Theme::text_muted())
                                            .child("Equal fixed width for every open window tab"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(render_stepper_button(
                                        ("tab-w-dec", 0),
                                        "−",
                                        tab_width <= 100.0,
                                        {
                                            let m = model.clone();
                                            move |cx| {
                                                m.update(cx, |state, cx| {
                                                    let next = state.config.tab_width - 10.0;
                                                    state.set_tab_width(next);
                                                    cx.notify();
                                                });
                                            }
                                        },
                                    ))
                                    .child(
                                        div()
                                            .w(px(56.0))
                                            .flex()
                                            .justify_center()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Theme::text_primary())
                                            .child(format!("{} px", tab_width as i32)),
                                    )
                                    .child(render_stepper_button(
                                        ("tab-w-inc", 1),
                                        "+",
                                        tab_width >= 320.0,
                                        {
                                            let m = model.clone();
                                            move |cx| {
                                                m.update(cx, |state, cx| {
                                                    let next = state.config.tab_width + 10.0;
                                                    state.set_tab_width(next);
                                                    cx.notify();
                                                });
                                            }
                                        },
                                    )),
                            ),
                    )
                    // Interactive segmented slider
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(18.0))
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .w_full()
                                    .h(px(6.0))
                                    .rounded_full()
                                    .bg(Theme::slider_track_bg())
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(tab_ratio))
                                            .rounded_full()
                                            .bg(Theme::slider_fill_bg()),
                                    ),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .flex_row()
                                    .children(slider_steps.into_iter().enumerate().map(
                                        |(idx, val)| {
                                            let m = model.clone();
                                            div()
                                                .id(("tab-slider-stop", idx))
                                                .flex_1()
                                                .h_full()
                                                .cursor_pointer()
                                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    m.update(cx, |state, cx| {
                                                        state.set_tab_width(val);
                                                        cx.notify();
                                                    });
                                                })
                                        },
                                    )),
                            ),
                    )
                    // Quick width presets
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .children(tab_presets.into_iter().enumerate().map(|(idx, preset)| {
                                let active = (tab_width - preset).abs() < 1.0;
                                let m = model.clone();
                                div()
                                    .id(("tab-preset", idx))
                                    .px(px(10.0))
                                    .py(px(3.5))
                                    .rounded(px(6.0))
                                    .text_size(px(11.5))
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .cursor_pointer()
                                    .when(active, |s| {
                                        s.bg(Theme::accent())
                                            .text_color(Theme::text_primary())
                                    })
                                    .when(!active, |s| {
                                        s.bg(Theme::control_bg())
                                            .text_color(Theme::text_secondary())
                                            .hover(|h| h.bg(Theme::control_hover_bg()))
                                    })
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.stop_propagation();
                                        m.update(cx, |state, cx| {
                                            state.set_tab_width(preset);
                                            cx.notify();
                                        });
                                    })
                                    .child(format!("{}px", preset as i32))
                            })),
                    ),
            )
            .child(div().h(px(1.0)).mx(px(14.0)).bg(Theme::divider()))
            // Row 2: Taskbar Height
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(Theme::text_primary())
                                    .child("Bar Height"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(Theme::text_muted())
                                    .child("Height of the bottom bar across all displays"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(render_stepper_button(
                                ("bar-h-dec", 0),
                                "−",
                                bar_height <= 38.0,
                                {
                                    let m = model.clone();
                                    move |cx| {
                                        m.update(cx, |state, cx| {
                                            let next = state.config.bar_height - 2.0;
                                            state.set_bar_height(next);
                                            cx.notify();
                                        });
                                        refresh_all_taskbar_frames(cx);
                                    }
                                },
                            ))
                            .child(
                                div()
                                    .w(px(56.0))
                                    .flex()
                                    .justify_center()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Theme::text_primary())
                                    .child(format!("{} px", bar_height as i32)),
                            )
                            .child(render_stepper_button(
                                ("bar-h-inc", 1),
                                "+",
                                bar_height >= 56.0,
                                {
                                    let m = model.clone();
                                    move |cx| {
                                        m.update(cx, |state, cx| {
                                            let next = state.config.bar_height + 2.0;
                                            state.set_bar_height(next);
                                            cx.notify();
                                        });
                                        refresh_all_taskbar_frames(cx);
                                    }
                                },
                            )),
                    ),
            )
            .child(div().h(px(1.0)).mx(px(14.0)).bg(Theme::divider()))
            // Row 3: Pinned Icon Size
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(Theme::text_primary())
                                    .child("Icon Size"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(Theme::text_muted())
                                    .child("Uniform size for Start, pinned, and window tab icons"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(render_stepper_button(
                                ("icon-s-dec", 0),
                                "−",
                                pinned_icon_size <= 26.0,
                                {
                                    let m = model.clone();
                                    move |cx| {
                                        m.update(cx, |state, cx| {
                                            let next = state.config.pinned_icon_size - 2.0;
                                            state.set_pinned_icon_size(next);
                                            cx.notify();
                                        });
                                    }
                                },
                            ))
                            .child(
                                div()
                                    .w(px(56.0))
                                    .flex()
                                    .justify_center()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Theme::text_primary())
                                    .child(format!("{} px", pinned_icon_size as i32)),
                            )
                            .child(render_stepper_button(
                                ("icon-s-inc", 1),
                                "+",
                                pinned_icon_size >= 40.0,
                                {
                                    let m = model.clone();
                                    move |cx| {
                                        m.update(cx, |state, cx| {
                                            let next = state.config.pinned_icon_size + 2.0;
                                            state.set_pinned_icon_size(next);
                                            cx.notify();
                                        });
                                    }
                                },
                            )),
                    ),
            );

        let hotkey_presets = [
            (StartHotkey::preset_command(), "Win / ⌘"),
            (StartHotkey::preset_option(), "Alt / ⌥"),
            (StartHotkey::preset_control(), "Ctrl / ⌃"),
            (StartHotkey::Off, "Ctrl+Esc only"),
        ];

        let hotkey_block = div()
            .w_full()
            .flex_shrink_0()
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(Theme::text_primary())
                                    .child("Start Menu Hotkey"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(Theme::text_muted())
                                    .child(if carbon_active {
                                        "Record any external key or modifier tap (Ctrl+Esc always works)"
                                    } else {
                                        "Record any external key or solo modifier tap"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(2.5))
                            .flex_shrink_0()
                            .rounded_full()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .when(tap_active, |s| {
                                s.bg(Theme::toggle_on_bg().opacity(0.22))
                                    .text_color(Theme::toggle_on_bg())
                            })
                            .when(!tap_active, |s| {
                                s.bg(Theme::warning_bg())
                                    .border_1()
                                    .border_color(Theme::warning_border())
                                    .text_color(Theme::warning_text())
                            })
                            .child(if tap_active {
                                "Key Tap Active"
                            } else {
                                "Needs Permission"
                            }),
                    ),
            )
            // Current Hotkey readout + prominent Record Hotkey button
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(32.0))
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .rounded(px(7.0))
                            .bg(Theme::input_bg())
                            .border_1()
                            .border_color(if is_recording {
                                Theme::warning_border()
                            } else {
                                Theme::settings_card_border()
                            })
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_recording {
                                Theme::warning_text()
                            } else {
                                Theme::text_primary()
                            })
                            .child(if is_recording {
                                "Press Windows key or any combo... (Esc cancels)".to_string()
                            } else {
                                current_hotkey.display_label()
                            }),
                    )
                    .child(
                        div()
                            .id("record-hotkey-btn")
                            .h(px(32.0))
                            .px(px(12.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(7.0))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .when(is_recording, |s| {
                                s.bg(Theme::warning_bg())
                                    .border_1()
                                    .border_color(Theme::warning_border())
                                    .text_color(Theme::warning_text())
                            })
                            .when(!is_recording, |s| {
                                s.bg(Theme::accent())
                                    .text_color(Theme::text_primary())
                                    .hover(|h| h.opacity(0.9))
                            })
                            .on_mouse_down(MouseButton::Left, {
                                let m = model.clone();
                                move |_, _, cx| {
                                    cx.stop_propagation();
                                    m.update(cx, |state, cx| {
                                        state.toggle_hotkey_recording();
                                        cx.notify();
                                    });
                                }
                            })
                            .child(if is_recording {
                                "Cancel"
                            } else {
                                "Record Hotkey"
                            }),
                    ),
            )
            // Quick presets
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .children(hotkey_presets.into_iter().enumerate().map(|(idx, (hk, label))| {
                        let active = current_hotkey == hk && !is_recording;
                        let m = model.clone();
                        div()
                            .id(("start-key-preset", idx))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .text_size(px(11.5))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .cursor_pointer()
                            .when(active, |s| {
                                s.bg(Theme::accent()).text_color(Theme::text_primary())
                            })
                            .when(!active, |s| {
                                s.bg(Theme::control_bg())
                                    .text_color(Theme::text_secondary())
                                    .hover(|h| h.bg(Theme::control_hover_bg()))
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                let next = hk.clone();
                                m.update(cx, |state, cx| {
                                    state.set_start_hotkey(next);
                                    cx.notify();
                                });
                            })
                            .child(label)
                    })),
            )
            .when(!tap_active, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("settings-open-ax")
                                .px(px(8.0))
                                .py(px(3.5))
                                .rounded(px(6.0))
                                .bg(Theme::warning_bg())
                                .border_1()
                                .border_color(Theme::warning_border())
                                .text_size(px(11.0))
                                .text_color(Theme::warning_text())
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                    request_accessibility_permission();
                                })
                                .child("Open Accessibility"),
                        )
                        .child(
                            div()
                                .id("settings-open-input-mon")
                                .px(px(8.0))
                                .py(px(3.5))
                                .rounded(px(6.0))
                                .bg(Theme::control_bg())
                                .border_1()
                                .border_color(Theme::settings_card_border())
                                .text_size(px(11.0))
                                .text_color(Theme::text_secondary())
                                .cursor_pointer()
                                .hover(|s| s.bg(Theme::control_hover_bg()))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                    open_input_monitoring_settings();
                                })
                                .child("Open Input Monitoring"),
                        ),
                )
            })
            .when_some(last_key_seen, |el, last| {
                el.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(Theme::text_muted())
                        .child(format!("Last detected key: {}", last)),
                )
            });

        let system_card = div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .rounded(px(11.0))
            .bg(Theme::settings_card_bg())
            .border_1()
            .border_color(Theme::settings_card_border())
            .child(render_toggle_row(
                "toggle-safe-area",
                "Reserve MacBar Space (Safe Area)",
                "Automatically keep maximized windows above MacBar",
                reserve_space,
                {
                    let m = model.clone();
                    move |cx| {
                        m.update(cx, |state, cx| {
                            let next = !state.config.reserve_taskbar_space;
                            state.set_reserve_taskbar_space(next);
                            cx.notify();
                        });
                    }
                },
            ))
            .child(div().h(px(1.0)).mx(px(14.0)).bg(Theme::divider()))
            .child(render_toggle_row(
                "toggle-hide-dock",
                "Hide macOS Dock",
                "Auto-hide macOS Dock & disable bouncing icons while MacBar runs",
                hide_dock,
                {
                    let m = model.clone();
                    move |cx| {
                        m.update(cx, |state, cx| {
                            let next = !state.config.hide_macos_dock;
                            state.set_hide_macos_dock(next);
                            cx.notify();
                        });
                    }
                },
            ))
            .child(div().h(px(1.0)).mx(px(14.0)).bg(Theme::divider()))
            .child(render_toggle_row(
                "toggle-launch-at-login",
                "Launch at Login",
                "Automatically start MacBar when you log in to macOS",
                launch_at_login,
                {
                    let m = model.clone();
                    move |cx| {
                        m.update(cx, |state, cx| {
                            let next = !state.config.launch_at_login;
                            state.set_launch_at_login(next);
                            cx.notify();
                        });
                    }
                },
            ))
            .child(div().h(px(1.0)).mx(px(14.0)).bg(Theme::divider()))
            .child(hotkey_block);

        let footer = div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pt(px(4.0))
            .child(
                div()
                    .id("settings-reset-btn")
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .bg(Theme::control_bg())
                    .border_1()
                    .border_color(Theme::settings_card_border())
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(Theme::text_secondary())
                    .cursor_pointer()
                    .hover(|s| s.bg(Theme::control_hover_bg()).text_color(Theme::text_primary()))
                    .on_mouse_down(MouseButton::Left, {
                        let m = model.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            m.update(cx, |state, cx| {
                                state.reset_appearance_defaults();
                                cx.notify();
                            });
                            refresh_all_taskbar_frames(cx);
                        }
                    })
                    .child("Reset Sizing Defaults"),
            )
            .child(
                div()
                    .id("settings-config-btn")
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .bg(Theme::control_bg())
                    .border_1()
                    .border_color(Theme::settings_card_border())
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(Theme::text_secondary())
                    .cursor_pointer()
                    .hover(|s| s.bg(Theme::control_hover_bg()).text_color(Theme::text_primary()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                        let cfg_dir = TaskbarConfig::config_path()
                            .parent()
                            .map(|p| p.to_path_buf())
                            .unwrap_or_default();
                        std::thread::spawn(move || {
                            let _ = std::process::Command::new("/usr/bin/open")
                                .arg(cfg_dir)
                                .spawn();
                        });
                    })
                    .child("Open Config Folder"),
            );

        let version_label = format!("MacBar v{}", app_version());

        div()
            .id("settings-root")
            .size_full()
            .flex()
            .flex_col()
            .pt(px(32.0))
            .bg(Theme::settings_bg())
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll_handle)
                    .px(px(18.0))
                    .pb(px(18.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px(px(4.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Theme::text_muted())
                                    .child("APPEARANCE & SIZING"),
                            )
                            .child(
                                div()
                                    .px(px(8.0))
                                    .py(px(2.0))
                                    .rounded_full()
                                    .bg(Theme::control_bg())
                                    .border_1()
                                    .border_color(Theme::settings_card_border())
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(Theme::text_secondary())
                                    .child(version_label.clone()),
                            ),
                    )
                    .child(appearance_card)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Theme::text_muted())
                            .px(px(4.0))
                            .pt(px(2.0))
                            .child("SYSTEM & SHORTCUTS"),
                    )
                    .child(system_card)
                    .child(footer)
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .pt(px(2.0))
                            .flex()
                            .justify_center()
                            .text_size(px(11.0))
                            .text_color(Theme::text_muted())
                            .child(format!("{} • MIT License", version_label)),
                    ),
            )
    }
}
