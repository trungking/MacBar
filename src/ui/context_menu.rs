use crate::state::{
    execute_menu_action, hide_context_menu, AppModel, ContextMenuEntry,
};
use crate::ui::theme::Theme;
use gpui::{
    div, prelude::*, px, Context, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    Render, Subscription, Window,
};
use std::time::Duration;

pub struct ContextMenuView {
    model: Entity<AppModel>,
    focus_handle: FocusHandle,
    became_active_since_open: bool,
    _subs: Vec<Subscription>,
}

impl ContextMenuView {
    pub fn new(model: Entity<AppModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();

        let obs_model = cx.observe(&model, |_, model, cx| {
            if model.read(cx).context_menu_open {
                cx.notify();
            }
        });
        let obs_act = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.became_active_since_open = true;
                window.focus(&this.focus_handle, cx);
                return;
            }

            let (is_open, elapsed) = {
                let m = this.model.read(cx);
                (
                    m.context_menu_open,
                    m.context_menu_opened_at
                        .map(|t| t.elapsed())
                        .unwrap_or(Duration::from_secs(10)),
                )
            };

            if !is_open {
                return;
            }

            // Ignore transient deactivation events right as an Accessory app finishes activating
            let grace = if this.became_active_since_open {
                Duration::from_millis(160)
            } else {
                Duration::from_millis(420)
            };
            if elapsed >= grace {
                hide_context_menu(cx);
            }
        });

        Self {
            model,
            focus_handle,
            became_active_since_open: false,
            _subs: vec![obs_model, obs_act],
        }
    }

    pub fn reset_for_open(&mut self, cx: &mut Context<Self>) {
        self.became_active_since_open = false;
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.stop_propagation();
            hide_context_menu(cx);
        }
    }
}

impl Focusable for ContextMenuView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ContextMenuView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model_ref = self.model.read(cx);
        if !model_ref.context_menu_open {
            return div().id("context-menu-hidden").into_any_element();
        }
        let entries = model_ref.context_menu_entries.clone();

        div()
            .id("context-menu-root")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .flex()
            .flex_col()
            .p(px(5.0))
            .bg(Theme::menu_bg())
            .border_1()
            .border_color(Theme::menu_border())
            .rounded(px(10.0))
            .text_sm()
            .children(entries.into_iter().enumerate().map(|(idx, entry)| match entry {
                ContextMenuEntry::Separator => div()
                    .id(("ctx-sep", idx))
                    .h(px(1.0))
                    .my(px(4.0))
                    .mx(px(6.0))
                    .bg(Theme::divider())
                    .into_any_element(),
                ContextMenuEntry::Item {
                    label,
                    danger,
                    action,
                } => {
                    let text_color = if danger {
                        Theme::danger_text()
                    } else {
                        Theme::text_primary()
                    };
                    div()
                        .id(("ctx-item", idx))
                        .h(px(30.0))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .text_color(text_color)
                        .hover(|s| s.bg(Theme::row_hover_bg()))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            execute_menu_action(action.clone(), cx);
                        })
                        .child(label)
                        .into_any_element()
                }
            }))
            .into_any_element()
    }
}
