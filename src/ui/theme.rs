use gpui::{rgba, Hsla, Rgba};

/// Lifted, crisp translucent dark-frosted glass palette so the taskbar, tabs,
/// menus, and Settings window stay bright and clearly separated from dark apps.
pub struct Theme;

impl Theme {
    // Surfaces — lighter frosted charcoal with translucent alpha so macOS blur shines through
    pub fn bar_bg() -> Hsla {
        rgba(0x2f2f36c6).into()
    }

    pub fn bar_border() -> Hsla {
        rgba(0xffffff34).into()
    }

    pub fn menu_bg() -> Hsla {
        rgba(0x2d2d34e4).into()
    }

    pub fn menu_border() -> Hsla {
        rgba(0xffffff32).into()
    }

    pub fn settings_bg() -> Hsla {
        rgba(0x28282ff0).into()
    }

    pub fn settings_card_bg() -> Hsla {
        rgba(0xffffff12).into()
    }

    pub fn settings_card_border() -> Hsla {
        rgba(0xffffff22).into()
    }

    pub fn divider() -> Hsla {
        rgba(0xffffff20).into()
    }

    // Interactive pills / rows — sunken/recessed pressed-in active tab style
    pub fn tab_active_bg() -> Hsla {
        rgba(0x00000062).into()
    }

    pub fn tab_active_border() -> Hsla {
        rgba(0x00000048).into()
    }

    pub fn tab_active_inset_top() -> Hsla {
        rgba(0x00000058).into()
    }

    pub fn tab_active_inset_bottom() -> Hsla {
        rgba(0xffffff12).into()
    }

    pub fn tab_hover_bg() -> Hsla {
        rgba(0xffffff1a).into()
    }

    pub fn tab_drag_preview_bg() -> Hsla {
        rgba(0x3a3a44e8).into()
    }

    pub fn tab_drop_border() -> Hsla {
        rgba(0xffffff6e).into()
    }

    pub fn row_hover_bg() -> Hsla {
        rgba(0xffffff1e).into()
    }

    pub fn row_selected_bg() -> Hsla {
        rgba(0xffffff2c).into()
    }

    pub fn input_bg() -> Hsla {
        rgba(0xffffff1a).into()
    }

    pub fn input_border() -> Hsla {
        rgba(0xffffff2a).into()
    }

    pub fn input_focus_border() -> Hsla {
        rgba(0x4aa3ffdd).into()
    }

    pub fn control_bg() -> Hsla {
        rgba(0xffffff1a).into()
    }

    pub fn control_hover_bg() -> Hsla {
        rgba(0xffffff2a).into()
    }

    pub fn slider_track_bg() -> Hsla {
        rgba(0xffffff26).into()
    }

    pub fn slider_fill_bg() -> Hsla {
        rgba(0x4aa3ffff).into()
    }

    pub fn toggle_on_bg() -> Hsla {
        rgba(0x30d158ff).into()
    }

    pub fn toggle_off_bg() -> Hsla {
        rgba(0xffffff2e).into()
    }

    pub fn toggle_knob_bg() -> Hsla {
        rgba(0xffffffff).into()
    }

    // Text — bright and legible against frosted glass
    pub fn text_primary() -> Hsla {
        Rgba {
            r: 0.98,
            g: 0.98,
            b: 0.99,
            a: 1.0,
        }
        .into()
    }

    pub fn text_secondary() -> Hsla {
        Rgba {
            r: 0.93,
            g: 0.93,
            b: 0.96,
            a: 0.95,
        }
        .into()
    }

    pub fn text_muted() -> Hsla {
        Rgba {
            r: 0.80,
            g: 0.80,
            b: 0.85,
            a: 0.74,
        }
        .into()
    }

    pub fn text_minimized() -> Hsla {
        Rgba {
            r: 0.84,
            g: 0.84,
            b: 0.88,
            a: 0.62,
        }
        .into()
    }

    // Accents
    pub fn accent() -> Hsla {
        rgba(0x4aa3ffff).into()
    }

    pub fn running_dot() -> Hsla {
        rgba(0xffffffb8).into()
    }

    pub fn warning_bg() -> Hsla {
        rgba(0xff9f0a34).into()
    }

    pub fn warning_border() -> Hsla {
        rgba(0xff9f0a78).into()
    }

    pub fn warning_text() -> Hsla {
        rgba(0xffd60aff).into()
    }

    pub fn danger_text() -> Hsla {
        rgba(0xff5a4fff).into()
    }
}
