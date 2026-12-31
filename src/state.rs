use crate::config::{
    default_bar_height, default_pinned_icon_size, default_tab_width, StartHotkey, StartKeyMode,
    TaskbarConfig,
};
use crate::macos::apps::{group_apps_by_letter, AppInfo};
use crate::macos::autostart::{
    is_launch_at_login_enabled, set_launch_at_login as apply_launch_at_login,
};
use crate::macos::dock::{
    apply_hide_macos_dock, capture_original_dock_state, restore_macos_dock,
};
use crate::macos::hotkey::{display_id_at_mouse_cursor, HotkeySharedState};
use crate::macos::icons::IconCache;
use crate::macos::window_level::{
    hide_window, list_monitors_quartz, open_activity_monitor, set_taskbar_fullscreen_hidden,
    show_context_menu_at_window_point, show_settings_window_on_display, show_start_menu_on_display,
    update_taskbar_frame, MonitorInfo,
};
use crate::macos::windows::{set_safe_area_config, WindowItem, WindowSnapshot};
use crossbeam_channel::Sender;
use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext, Bounds, DisplayId, Entity, Global, Pixels,
    Point, TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Action executed when a Context Menu item is clicked.
#[derive(Debug, Clone)]
pub enum MenuAction {
    FocusWindow(WindowItem),
    MinimizeWindow(WindowItem),
    CloseWindow(WindowItem),
    QuitAppPid(i32),
    QuitAppPath(String),
    LaunchApp(String),
    TogglePinTaskbar(String),
    TogglePinStart(String),
    OpenActivityMonitor,
    OpenSettings(u32),
    ToggleHideMacosDock,
    ToggleLaunchAtLogin,
    RefreshApps,
    OpenConfigFolder,
    QuitTaskbar,
}

#[derive(Debug, Clone)]
pub enum ContextMenuEntry {
    Item {
        label: String,
        danger: bool,
        action: MenuAction,
    },
    Separator,
}

/// Shared reactive model observed by every per-monitor Taskbar, Start Menu, Context Menu, and Settings.
pub struct AppModel {
    pub config: TaskbarConfig,
    pub snapshot: WindowSnapshot,
    /// Stable & user-draggable global order of live window IDs.
    /// Pinned apps' open windows are automatically inserted at the front in pinned order;
    /// users can freely drag any window tab left/right to customize the order.
    pub window_order: Vec<u32>,
    pub installed_apps: Vec<AppInfo>,
    /// Pre-grouped A-Z Start Menu sections rebuilt only when `installed_apps` changes.
    pub grouped_apps: Vec<(char, Vec<AppInfo>)>,
    pub apps_by_path: HashMap<String, AppInfo>,
    pub icon_cache: Arc<IconCache>,
    pub start_menu_open: bool,
    pub start_menu_display_id: u32,
    pub start_menu_opened_at: Option<Instant>,
    pub start_menu_closed_at: Option<Instant>,
    pub start_menu_last_display_id: u32,
    pub context_menu_open: bool,
    pub context_menu_opened_at: Option<Instant>,
    pub context_menu_entries: Vec<ContextMenuEntry>,
    pub hotkey_state: Arc<HotkeySharedState>,
    pub preview_mode: bool,
    pub wake_watcher: Sender<()>,
    pub rescan_apps_tx: Sender<()>,
    pub preload_all_icons_tx: Sender<()>,
    /// Short-lived optimistic UI focus/minimize state applied immediately on click (0ms latency)
    /// and reconciled once macOS confirms the window switch (prevents double-flicker).
    pub optimistic_focus: Option<(u32, Instant)>,
    pub optimistic_minimize: Option<(u32, Instant)>,
}

impl AppModel {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: TaskbarConfig,
        icon_cache: Arc<IconCache>,
        hotkey_state: Arc<HotkeySharedState>,
        preview_mode: bool,
        wake_watcher: Sender<()>,
        rescan_apps_tx: Sender<()>,
        preload_all_icons_tx: Sender<()>,
    ) -> Self {
        let effective_hk = config.effective_start_hotkey();
        hotkey_state.set_hotkey(effective_hk);
        set_safe_area_config(config.reserve_taskbar_space && !preview_mode, config.bar_height);
        Self {
            config,
            snapshot: WindowSnapshot::default(),
            window_order: Vec::new(),
            installed_apps: Vec::new(),
            grouped_apps: Vec::new(),
            apps_by_path: HashMap::new(),
            icon_cache,
            start_menu_open: false,
            start_menu_display_id: 0,
            start_menu_opened_at: None,
            start_menu_closed_at: None,
            start_menu_last_display_id: 0,
            context_menu_open: false,
            context_menu_opened_at: None,
            context_menu_entries: Vec::new(),
            hotkey_state,
            preview_mode,
            wake_watcher,
            rescan_apps_tx,
            preload_all_icons_tx,
            optimistic_focus: None,
            optimistic_minimize: None,
        }
    }

    pub fn set_installed_apps(&mut self, apps: Vec<AppInfo>) {
        self.apps_by_path.clear();
        for app in &apps {
            self.apps_by_path.insert(app.path.clone(), app.clone());
        }
        self.grouped_apps = group_apps_by_letter(&apps);
        self.installed_apps = apps;
    }

    pub fn app_display_name(&self, path: &str) -> String {
        if let Some(info) = self.apps_by_path.get(path) {
            return info.name.clone();
        }
        std::path::Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("App")
            .to_string()
    }

    /// Optimistically highlight `win_id` as focused on the exact click frame (0ms UI latency)
    /// while macOS completes app activation / `AXRaise` asynchronously.
    pub fn optimistic_focus_window(&mut self, win_id: u32) {
        self.optimistic_minimize = None;
        self.optimistic_focus = Some((win_id, Instant::now()));
        for w in &mut self.snapshot.windows {
            if w.id == win_id {
                w.is_focused = true;
                w.is_minimized = false;
            } else {
                w.is_focused = false;
            }
        }
    }

    /// Optimistically mark `win_id` as minimized/unfocused on the exact click frame.
    pub fn optimistic_minimize_window(&mut self, win_id: u32) {
        self.optimistic_focus = None;
        self.optimistic_minimize = Some((win_id, Instant::now()));
        for w in &mut self.snapshot.windows {
            if w.id == win_id {
                w.is_focused = false;
                w.is_minimized = true;
            }
        }
    }

    /// Update the live snapshot and reconcile `window_order` so:
    /// 1. Existing windows preserve the user's dragged order.
    /// 2. Newly opened windows of pinned apps appear at the front (in pinned order, before unpinned windows).
    /// 3. Newly opened windows of non-pinned apps are appended to the end.
    pub fn apply_snapshot(&mut self, mut snap: WindowSnapshot) {
        if let Some((target_id, at)) = self.optimistic_focus {
            let confirmed = snap
                .windows
                .iter()
                .any(|w| w.id == target_id && w.is_focused && !w.is_minimized);
            if confirmed || at.elapsed() > Duration::from_millis(300) {
                self.optimistic_focus = None;
            } else if snap.windows.iter().any(|w| w.id == target_id) {
                for w in &mut snap.windows {
                    if w.id == target_id {
                        w.is_focused = true;
                        w.is_minimized = false;
                    } else {
                        w.is_focused = false;
                    }
                }
            }
        }

        if let Some((target_id, at)) = self.optimistic_minimize {
            let confirmed = snap
                .windows
                .iter()
                .find(|w| w.id == target_id)
                .map(|w| w.is_minimized || !w.is_focused)
                .unwrap_or(true);
            if confirmed || at.elapsed() > Duration::from_millis(350) {
                self.optimistic_minimize = None;
            } else {
                for w in &mut snap.windows {
                    if w.id == target_id {
                        w.is_focused = false;
                        w.is_minimized = true;
                    }
                }
            }
        }

        self.snapshot = snap;
        self.sync_window_order();
    }

    pub fn sync_window_order(&mut self) {
        let win_by_id: HashMap<u32, &WindowItem> =
            self.snapshot.windows.iter().map(|w| (w.id, w)).collect();

        // Drop closed windows
        self.window_order.retain(|id| win_by_id.contains_key(id));
        let existing: HashSet<u32> = self.window_order.iter().copied().collect();

        // Collect newly discovered windows
        let mut new_pinned: Vec<(usize, u32)> = Vec::new();
        let mut new_unpinned: Vec<u32> = Vec::new();

        for w in &self.snapshot.windows {
            if !existing.contains(&w.id) {
                if let Some(rank) = self.config.pinned_taskbar_rank(&w.app_path) {
                    new_pinned.push((rank, w.id));
                } else {
                    new_unpinned.push(w.id);
                }
            }
        }

        // Sort new pinned windows by their pinned rank so multiple pinned windows insert in order
        new_pinned.sort_by_key(|(rank, _)| *rank);

        for (rank, win_id) in new_pinned {
            // Insert right after existing pinned-app windows whose pinned rank <= rank,
            // and before any unpinned windows or higher-rank pinned apps.
            let insert_pos = self
                .window_order
                .iter()
                .position(|existing_id| {
                    let existing_rank = win_by_id
                        .get(existing_id)
                        .and_then(|w| self.config.pinned_taskbar_rank(&w.app_path));
                    match existing_rank {
                        Some(r) => r > rank,
                        None => true,
                    }
                })
                .unwrap_or(self.window_order.len());
            self.window_order.insert(insert_pos, win_id);
        }

        for win_id in new_unpinned {
            self.window_order.push(win_id);
        }
    }

    /// Reorder a dragged window tab so `source_win_id` moves to `target_win_id`'s position.
    pub fn reorder_window(&mut self, source_win_id: u32, target_win_id: u32) -> bool {
        if source_win_id == target_win_id {
            return false;
        }
        let Some(from_idx) = self.window_order.iter().position(|&id| id == source_win_id) else {
            return false;
        };
        let Some(to_idx) = self.window_order.iter().position(|&id| id == target_win_id) else {
            return false;
        };
        if from_idx == to_idx {
            return false;
        }
        let id = self.window_order.remove(from_idx);
        self.window_order.insert(to_idx, id);
        true
    }

    /// Reorder pinned taskbar apps when dragged.
    pub fn reorder_pinned_taskbar(&mut self, source_path: &str, target_path: &str) -> bool {
        self.config.reorder_pinned_taskbar(source_path, target_path)
    }

    /// Pin/unpin an app on the taskbar; when newly pinned, promote its open windows to the front!
    pub fn toggle_pin_taskbar_and_reorder(&mut self, app_path: &str) {
        let now_pinned = self.config.toggle_pin_taskbar(app_path);
        if now_pinned {
            let matching_ids: Vec<u32> = self
                .snapshot
                .windows
                .iter()
                .filter(|w| w.app_path == app_path)
                .map(|w| w.id)
                .collect();
            if !matching_ids.is_empty() {
                let id_set: HashSet<u32> = matching_ids.iter().copied().collect();
                self.window_order.retain(|id| !id_set.contains(id));
                self.sync_window_order();
            }
        }
    }

    /// Returns windows currently belonging to `display_id`, ordered by `self.window_order`.
    pub fn windows_for_display(&self, display_id: u32) -> Vec<&WindowItem> {
        let order_idx: HashMap<u32, usize> = self
            .window_order
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();

        let mut list: Vec<&WindowItem> = self
            .snapshot
            .windows
            .iter()
            .filter(|w| w.display_id == display_id)
            .collect();

        list.sort_by_key(|w| order_idx.get(&w.id).copied().unwrap_or(usize::MAX));
        list
    }

    /// Toggle hiding the built-in macOS Dock and immediately apply/restore it.
    pub fn set_hide_macos_dock(&mut self, hide: bool) {
        if self.config.hide_macos_dock == hide {
            return;
        }
        self.config.hide_macos_dock = hide;

        if self.preview_mode {
            self.config.save();
            return;
        }

        if hide {
            if self.config.saved_dock_state.is_none() {
                self.config.saved_dock_state = Some(capture_original_dock_state());
            }
            self.config.save();
            std::thread::spawn(move || {
                apply_hide_macos_dock();
            });
        } else {
            let saved = self.config.saved_dock_state.take();
            self.config.save();
            std::thread::spawn(move || {
                restore_macos_dock(saved.as_ref());
            });
        }
    }

    pub fn set_reserve_taskbar_space(&mut self, reserve: bool) {
        if self.config.reserve_taskbar_space == reserve {
            return;
        }
        self.config.reserve_taskbar_space = reserve;
        set_safe_area_config(reserve && !self.preview_mode, self.config.bar_height);
        self.config.save();
        self.wake_window_watcher();
    }

    /// Enable or disable Launch at Login via macOS per-user LaunchAgent plist.
    pub fn set_launch_at_login(&mut self, enabled: bool) {
        if self.preview_mode {
            self.config.launch_at_login = enabled;
            self.config.save();
            return;
        }
        match apply_launch_at_login(enabled) {
            Ok(()) => {
                self.config.launch_at_login = enabled;
                self.config.save();
            }
            Err(err) => {
                log::warn!("Failed to update Launch at Login: {err}");
                self.config.launch_at_login = is_launch_at_login_enabled();
                self.config.save();
            }
        }
    }

    pub fn set_start_hotkey(&mut self, hotkey: StartHotkey) {
        self.hotkey_state.set_recording(false);
        self.hotkey_state.set_hotkey(hotkey.clone());
        self.config.win_key_opens_start = hotkey != StartHotkey::Off;
        self.config.start_key_mode = match &hotkey {
            StartHotkey::ModifierTap { modifier, .. } => match modifier.as_str() {
                "command" => StartKeyMode::Command,
                "option" => StartKeyMode::Option,
                "control" => StartKeyMode::Control,
                _ => StartKeyMode::Command,
            },
            StartHotkey::KeyCombo { .. } => StartKeyMode::Command,
            StartHotkey::Off => StartKeyMode::Off,
        };
        self.config.start_hotkey = Some(hotkey);
        self.config.save();
    }

    pub fn toggle_hotkey_recording(&mut self) {
        let next = !self.hotkey_state.is_recording();
        self.hotkey_state.set_recording(next);
    }

    pub fn stop_hotkey_recording(&mut self) {
        self.hotkey_state.set_recording(false);
    }

    pub fn set_tab_width(&mut self, width: f32) {
        let clamped = width.clamp(100.0, 320.0).round();
        if (self.config.tab_width - clamped).abs() > 0.01 {
            self.config.tab_width = clamped;
            self.config.save();
        }
    }

    pub fn set_bar_height(&mut self, height: f32) {
        let clamped = height.clamp(38.0, 56.0).round();
        if (self.config.bar_height - clamped).abs() > 0.01 {
            self.config.bar_height = clamped;
            set_safe_area_config(
                self.config.reserve_taskbar_space && !self.preview_mode,
                clamped,
            );
            self.config.save();
            self.wake_window_watcher();
        }
    }

    pub fn set_pinned_icon_size(&mut self, icon_size: f32) {
        let clamped = icon_size.clamp(26.0, 40.0).round();
        if (self.config.pinned_icon_size - clamped).abs() > 0.01 {
            self.config.pinned_icon_size = clamped;
            self.config.save();
        }
    }

    pub fn reset_appearance_defaults(&mut self) {
        self.config.tab_width = default_tab_width();
        self.config.bar_height = default_bar_height();
        self.config.pinned_icon_size = default_pinned_icon_size();
        set_safe_area_config(
            self.config.reserve_taskbar_space && !self.preview_mode,
            self.config.bar_height,
        );
        self.config.save();
        self.wake_window_watcher();
    }

    /// Returns recent apps resolved to `AppInfo`, combining persisted history and running apps.
    pub fn resolved_recent_apps(&self) -> Vec<AppInfo> {
        let mut out = Vec::with_capacity(self.config.max_recent_apps);
        let mut seen = HashSet::new();

        for path in &self.config.recent_apps {
            if seen.insert(path.clone()) {
                if let Some(info) = self.apps_by_path.get(path) {
                    out.push(info.clone());
                } else if let Some(info) = AppInfo::from_path(std::path::Path::new(path)) {
                    out.push(info);
                }
            }
        }

        // Seed with currently running regular apps if recent history is still short
        if out.len() < 12 {
            for path in &self.snapshot.running_app_paths {
                if out.len() >= 12 {
                    break;
                }
                if seen.insert(path.clone()) {
                    if let Some(info) = self.apps_by_path.get(path) {
                        out.push(info.clone());
                    } else if let Some(info) = AppInfo::from_path(std::path::Path::new(path)) {
                        out.push(info);
                    }
                }
            }
        }

        out
    }

    pub fn wake_window_watcher(&self) {
        let _ = self.wake_watcher.try_send(());
    }
}

/// Global registry tracking all live GPUI window handles (per-monitor bars + Start Menu + Context Menu + Settings).
pub struct WindowRegistry {
    pub model: Entity<AppModel>,
    pub bar_offset: f64,
    pub taskbar_windows: HashMap<u32, (AnyWindowHandle, RawWindowHandle)>,
    pub hidden_fullscreen_displays: HashSet<u32>,
    pub start_menu_window: Option<(AnyWindowHandle, RawWindowHandle)>,
    pub start_menu_entity: Option<Entity<crate::ui::start_menu::StartMenuView>>,
    pub context_menu_window: Option<(AnyWindowHandle, RawWindowHandle)>,
    pub context_menu_entity: Option<Entity<crate::ui::context_menu::ContextMenuView>>,
    pub settings_window: Option<(AnyWindowHandle, RawWindowHandle)>,
}

impl Global for WindowRegistry {}

impl WindowRegistry {
    pub fn new(model: Entity<AppModel>, bar_offset: f64) -> Self {
        Self {
            model,
            bar_offset,
            taskbar_windows: HashMap::new(),
            hidden_fullscreen_displays: HashSet::new(),
            start_menu_window: None,
            start_menu_entity: None,
            context_menu_window: None,
            context_menu_entity: None,
            settings_window: None,
        }
    }
}

pub fn toggle_start_menu(display_id: u32, cx: &mut App) {
    hide_context_menu(cx);

    let (model, bar_offset, start_win, start_entity) = {
        let reg = cx.global::<WindowRegistry>();
        (
            reg.model.clone(),
            reg.bar_offset,
            reg.start_menu_window,
            reg.start_menu_entity.clone(),
        )
    };

    let (should_open, bar_height) = model.update(cx, |m, cx| {
        // Prevent reopen race when clicking the Start button on the same display just blurred the menu
        let recently_closed_same_display = !m.start_menu_open
            && m.start_menu_last_display_id == display_id
            && m.start_menu_closed_at
                .map(|t| t.elapsed() < Duration::from_millis(220))
                .unwrap_or(false);

        if m.start_menu_open && m.start_menu_display_id == display_id {
            m.start_menu_open = false;
            m.start_menu_opened_at = None;
            m.start_menu_closed_at = Some(Instant::now());
            m.start_menu_last_display_id = display_id;
            cx.notify();
            (false, m.config.bar_height as f64)
        } else if recently_closed_same_display {
            m.start_menu_closed_at = None;
            (false, m.config.bar_height as f64)
        } else {
            m.start_menu_open = true;
            m.start_menu_display_id = display_id;
            m.start_menu_last_display_id = display_id;
            m.start_menu_opened_at = Some(Instant::now());
            m.start_menu_closed_at = None;
            // Pick up newly installed apps & lazily preload remaining Start Menu icons in background
            let _ = m.preload_all_icons_tx.try_send(());
            cx.notify();
            (true, m.config.bar_height as f64)
        }
    });

    if let Some((handle, raw)) = start_win {
        if should_open {
            if let Some(entity) = start_entity {
                let _ = handle.update(cx, |_, window, cx| {
                    entity.update(cx, |view, cx| {
                        view.reset_for_open(window, cx);
                    });
                });
            }
            show_start_menu_on_display(raw, display_id, bar_height, bar_offset, 548.0, 660.0);
        } else {
            hide_window(raw);
        }
    }
}

/// Triggered by global Windows / Command solo key tap:
/// closes Start Menu if currently open, otherwise opens it on the monitor under the mouse cursor.
pub fn toggle_start_menu_at_cursor(cx: &mut App) {
    let model = cx.global::<WindowRegistry>().model.clone();
    let is_open = model.read(cx).start_menu_open;
    if is_open {
        hide_start_menu(cx);
        return;
    }

    let monitors = {
        let m = model.read(cx);
        if m.snapshot.monitors.is_empty() {
            list_monitors_quartz()
        } else {
            m.snapshot.monitors.clone()
        }
    };
    let display_id = display_id_at_mouse_cursor(&monitors);
    toggle_start_menu(display_id, cx);
}

pub fn hide_start_menu(cx: &mut App) {
    let (model, start_win) = {
        let reg = cx.global::<WindowRegistry>();
        (reg.model.clone(), reg.start_menu_window)
    };

    let was_open = model.update(cx, |m, cx| {
        if m.start_menu_open {
            m.start_menu_open = false;
            m.start_menu_opened_at = None;
            m.start_menu_closed_at = Some(Instant::now());
            m.start_menu_last_display_id = m.start_menu_display_id;
            cx.notify();
            true
        } else {
            false
        }
    });

    if was_open {
        if let Some((_, raw)) = start_win {
            hide_window(raw);
        }
    }
}

pub fn open_context_menu(
    source_window: &Window,
    local_pos: Point<Pixels>,
    display_id: u32,
    from_taskbar: bool,
    entries: Vec<ContextMenuEntry>,
    cx: &mut App,
) {
    let Ok(src_handle) = HasWindowHandle::window_handle(source_window) else {
        return;
    };
    let source_raw = src_handle.as_raw();

    // Compute exact compact menu height
    let item_count = entries
        .iter()
        .filter(|e| matches!(e, ContextMenuEntry::Item { .. }))
        .count();
    let sep_count = entries
        .iter()
        .filter(|e| matches!(e, ContextMenuEntry::Separator))
        .count();
    let menu_height = (item_count as f64) * 30.0 + (sep_count as f64) * 9.0 + 12.0;
    let menu_width = 224.0;

    let (model, ctx_win, ctx_entity) = {
        let reg = cx.global::<WindowRegistry>();
        (
            reg.model.clone(),
            reg.context_menu_window,
            reg.context_menu_entity.clone(),
        )
    };

    let bar_height = model.update(cx, |m, cx| {
        m.context_menu_entries = entries;
        m.context_menu_open = true;
        m.context_menu_opened_at = Some(Instant::now());
        cx.notify();
        m.config.bar_height as f64
    });

    if let Some((handle, menu_raw)) = ctx_win {
        if let Some(entity) = ctx_entity {
            let _ = handle.update(cx, |_, _, cx| {
                entity.update(cx, |view, cx| {
                    view.reset_for_open(cx);
                });
            });
        }
        show_context_menu_at_window_point(
            menu_raw,
            source_raw,
            f32::from(local_pos.x) as f64,
            f32::from(local_pos.y) as f64,
            display_id,
            bar_height,
            from_taskbar,
            menu_width,
            menu_height,
        );
    }
}

pub fn hide_context_menu(cx: &mut App) {
    let (model, ctx_win) = {
        let reg = cx.global::<WindowRegistry>();
        (reg.model.clone(), reg.context_menu_window)
    };

    let was_open = model.update(cx, |m, cx| {
        if m.context_menu_open {
            m.context_menu_open = false;
            m.context_menu_opened_at = None;
            cx.notify();
            true
        } else {
            false
        }
    });

    if was_open {
        if let Some((_, raw)) = ctx_win {
            hide_window(raw);
        }
    }
}

/// Open (or reveal & focus) the Taskbar Settings window centered on `display_id`.
pub fn open_settings_window(display_id: u32, cx: &mut App) {
    hide_context_menu(cx);
    hide_start_menu(cx);

    const SETTINGS_W: f64 = 500.0;
    const SETTINGS_H: f64 = 660.0;

    let (model, existing) = {
        let reg = cx.global::<WindowRegistry>();
        (reg.model.clone(), reg.settings_window)
    };

    if let Some((_, raw)) = existing {
        show_settings_window_on_display(raw, display_id, SETTINGS_W, SETTINGS_H);
        return;
    }

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(200.0), px(160.0)),
            size(px(SETTINGS_W as f32), px(SETTINGS_H as f32)),
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("MacBar Settings".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_movable: true,
        is_resizable: true,
        is_minimizable: false,
        display_id: Some(DisplayId::new(display_id as u64)),
        window_background: WindowBackgroundAppearance::Blurred,
        ..Default::default()
    };

    let result = cx.open_window(options, move |window, cx| {
        let raw_opt = HasWindowHandle::window_handle(window)
            .ok()
            .map(|h| h.as_raw());
        let any_handle = gpui::Window::window_handle(window);

        if let Some(raw) = raw_opt {
            cx.global_mut::<WindowRegistry>().settings_window = Some((any_handle, raw));
            show_settings_window_on_display(raw, display_id, SETTINGS_W, SETTINGS_H);
        }

        let model_close = model.clone();
        model.read(cx).hotkey_state.set_diagnostics_active(true);
        window.on_window_should_close(cx, move |_, cx| {
            model_close.update(cx, |m, _| {
                m.stop_hotkey_recording();
                m.hotkey_state.set_diagnostics_active(false);
            });
            cx.global_mut::<WindowRegistry>().settings_window = None;
            true
        });

        cx.new(|cx| crate::ui::settings::SettingsView::new(model, cx))
    });

    cx.spawn(async move |_| {
        if let Err(err) = result.await {
            log::error!("Failed to open Settings window: {:?}", err);
        }
    })
    .detach();
}

/// Reposition & resize every monitor's taskbar immediately after `bar_height` changes in Settings.
pub fn refresh_all_taskbar_frames(cx: &App) {
    let reg = cx.global::<WindowRegistry>();
    let bar_height = reg.model.read(cx).config.bar_height as f64;
    let bar_offset = reg.bar_offset;
    for (&display_id, &(_, raw)) in &reg.taskbar_windows {
        let visible = !reg.hidden_fullscreen_displays.contains(&display_id);
        update_taskbar_frame(raw, display_id, bar_height, bar_offset, visible);
    }
}

/// Restore macOS Dock cleanly when Taskbar exits so the user is never left without a Dock.
/// Guaranteed idempotent so Dock is restarted at most once on quit.
pub fn restore_dock_on_exit(cx: &App) {
    static RESTORED: AtomicBool = AtomicBool::new(false);
    if RESTORED.swap(true, Ordering::SeqCst) {
        return;
    }
    let m = cx.global::<WindowRegistry>().model.read(cx);
    if m.config.hide_macos_dock && !m.preview_mode {
        restore_macos_dock(m.config.saved_dock_state.as_ref());
    }
}

pub fn execute_menu_action(action: MenuAction, cx: &mut App) {
    hide_context_menu(cx);

    let model = cx.global::<WindowRegistry>().model.clone();
    match action {
        MenuAction::FocusWindow(item) => {
            hide_start_menu(cx);
            let wake_tx = model.update(cx, |m, cx| {
                m.optimistic_focus_window(item.id);
                cx.notify();
                m.wake_watcher.clone()
            });
            crate::macos::windows::activate_or_minimize_window(item, false, Some(wake_tx));
        }
        MenuAction::MinimizeWindow(item) => {
            let wake_tx = model.update(cx, |m, cx| {
                m.optimistic_minimize_window(item.id);
                cx.notify();
                m.wake_watcher.clone()
            });
            crate::macos::windows::minimize_window(item, Some(wake_tx));
        }
        MenuAction::CloseWindow(item) => {
            let wake_tx = model.read(cx).wake_watcher.clone();
            crate::macos::windows::close_window(item, Some(wake_tx));
        }
        MenuAction::QuitAppPid(pid) => {
            crate::macos::windows::quit_app(pid);
            model.read(cx).wake_window_watcher();
        }
        MenuAction::QuitAppPath(path) => {
            crate::macos::windows::quit_app_by_path(&path);
            model.read(cx).wake_window_watcher();
        }
        MenuAction::LaunchApp(path) => {
            hide_start_menu(cx);
            model.update(cx, |m, cx| {
                m.config.record_recent_app(&path);
                cx.notify();
            });
            crate::macos::apps::launch_app(&path);
            model.read(cx).wake_window_watcher();
        }
        MenuAction::TogglePinTaskbar(path) => {
            model.update(cx, |m, cx| {
                m.toggle_pin_taskbar_and_reorder(&path);
                cx.notify();
            });
        }
        MenuAction::TogglePinStart(path) => {
            model.update(cx, |m, cx| {
                m.config.toggle_pin_start(&path);
                cx.notify();
            });
        }
        MenuAction::OpenActivityMonitor => {
            hide_start_menu(cx);
            open_activity_monitor();
        }
        MenuAction::OpenSettings(display_id) => {
            open_settings_window(display_id, cx);
        }
        MenuAction::ToggleHideMacosDock => {
            model.update(cx, |m, cx| {
                let next = !m.config.hide_macos_dock;
                m.set_hide_macos_dock(next);
                cx.notify();
            });
        }
        MenuAction::ToggleLaunchAtLogin => {
            model.update(cx, |m, cx| {
                let next = !m.config.launch_at_login;
                m.set_launch_at_login(next);
                cx.notify();
            });
        }
        MenuAction::RefreshApps => {
            let _ = model.read(cx).rescan_apps_tx.try_send(());
        }
        MenuAction::OpenConfigFolder => {
            let cfg_dir = TaskbarConfig::config_path()
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_default();
            std::thread::spawn(move || {
                let _ = std::process::Command::new("/usr/bin/open")
                    .arg(cfg_dir)
                    .spawn();
            });
        }
        MenuAction::QuitTaskbar => {
            restore_dock_on_exit(cx);
            cx.quit();
        }
    }
}

/// Hide MacBar on any display currently covered by a fullscreen app or fullscreen video,
/// and restore it immediately when exiting fullscreen (per-monitor independent).
pub fn sync_fullscreen_visibility(fullscreen_displays: &HashSet<u32>, cx: &mut App) {
    let (to_hide, to_show, model) = {
        let reg = cx.global_mut::<WindowRegistry>();
        let mut hide_list = Vec::new();
        let mut show_list = Vec::new();

        for (&display_id, &(_, raw)) in &reg.taskbar_windows {
            let want_hidden = fullscreen_displays.contains(&display_id);
            let is_hidden = reg.hidden_fullscreen_displays.contains(&display_id);
            if want_hidden && !is_hidden {
                reg.hidden_fullscreen_displays.insert(display_id);
                hide_list.push(raw);
            } else if !want_hidden && is_hidden {
                reg.hidden_fullscreen_displays.remove(&display_id);
                show_list.push(raw);
            }
        }

        (hide_list, show_list, reg.model.clone())
    };

    let (close_start, close_ctx) = {
        let m = model.read(cx);
        (
            m.start_menu_open && fullscreen_displays.contains(&m.start_menu_display_id),
            m.context_menu_open && !to_hide.is_empty(),
        )
    };

    for raw in to_hide {
        set_taskbar_fullscreen_hidden(raw, true);
    }
    for raw in to_show {
        set_taskbar_fullscreen_hidden(raw, false);
    }
    if close_start {
        hide_start_menu(cx);
    }
    if close_ctx {
        hide_context_menu(cx);
    }
}

/// Reconcile docked taskbar windows whenever monitors are plugged, unplugged, resized, or wake.
pub fn reconcile_monitor_taskbars(monitors: &[MonitorInfo], cx: &mut App) {
    // During display sleep or lock-screen transitions CoreGraphics can briefly report 0 active
    // displays. Never tear down all taskbar windows on a transient empty list.
    if monitors.is_empty() {
        return;
    }

    let live_ids: HashSet<u32> = monitors.iter().map(|m| m.display_id).collect();
    let (model, bar_offset) = {
        let reg = cx.global::<WindowRegistry>();
        (reg.model.clone(), reg.bar_offset)
    };
    let bar_height = model.read(cx).config.bar_height as f64;

    let (existing_ids, removed_handles) = {
        let reg = cx.global_mut::<WindowRegistry>();

        let mut removed = Vec::new();
        reg.taskbar_windows.retain(|&id, (handle, _)| {
            if live_ids.contains(&id) {
                true
            } else {
                removed.push(*handle);
                false
            }
        });
        reg.hidden_fullscreen_displays
            .retain(|id| live_ids.contains(id));

        let existing: Vec<(u32, RawWindowHandle, bool)> = reg
            .taskbar_windows
            .iter()
            .map(|(&id, (_, raw))| (id, *raw, !reg.hidden_fullscreen_displays.contains(&id)))
            .collect();

        (existing, removed)
    };

    // Close bars belonging to unplugged displays
    for handle in removed_handles {
        let _ = handle.update(cx, |_, window, _| {
            window.remove_window();
        });
    }

    // Reposition & re-surface existing bars (in case resolution changed or WindowServer hid them on lock)
    for (id, raw, ensure_visible) in &existing_ids {
        update_taskbar_frame(*raw, *id, bar_height, bar_offset, *ensure_visible);
    }

    // Open new bars for newly connected displays
    let existing_set: HashSet<u32> = existing_ids.iter().map(|(id, _, _)| *id).collect();
    for monitor in monitors {
        if !existing_set.contains(&monitor.display_id) {
            crate::open_taskbar_for_monitor(monitor, model.clone(), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::bounded;

    fn mk_win(id: u32, app_path: &str, display_id: u32) -> WindowItem {
        WindowItem {
            id,
            pid: id as i32,
            app_name: app_path.to_string(),
            app_path: app_path.to_string(),
            bundle_id: None,
            title: format!("Win {}", id),
            display_id,
            is_focused: false,
            is_minimized: false,
            ax_index: 0,
        }
    }

    fn mk_model(pinned: Vec<&str>) -> AppModel {
        let mut cfg = TaskbarConfig::default();
        cfg.pinned_taskbar_apps = pinned.into_iter().map(|s| s.to_string()).collect();
        let (tx1, _rx1) = bounded(1);
        let (tx2, _rx2) = bounded(1);
        let (tx3, _rx3) = bounded(1);
        AppModel::new(
            cfg,
            IconCache::new(),
            HotkeySharedState::new(StartHotkey::preset_command()),
            true,
            tx1,
            tx2,
            tx3,
        )
    }

    #[test]
    fn pinned_apps_appear_first_when_opened() {
        let mut model = mk_model(vec!["/Apps/Finder.app", "/Apps/Telegram.app", "/Apps/ChatGPT.app"]);

        // Initially only unpinned apps are open
        model.apply_snapshot(WindowSnapshot {
            windows: vec![
                mk_win(10, "/Apps/Chrome.app", 1),
                mk_win(11, "/Apps/VSCode.app", 1),
            ],
            ..Default::default()
        });
        assert_eq!(model.window_order, vec![10, 11]);

        // Open ChatGPT (pinned rank 2) -> jumps to index 0 (before unpinned windows!)
        model.apply_snapshot(WindowSnapshot {
            windows: vec![
                mk_win(10, "/Apps/Chrome.app", 1),
                mk_win(11, "/Apps/VSCode.app", 1),
                mk_win(20, "/Apps/ChatGPT.app", 1),
            ],
            ..Default::default()
        });
        assert_eq!(model.window_order, vec![20, 10, 11]);

        // Open Finder (pinned rank 0) -> inserts BEFORE ChatGPT at index 0!
        model.apply_snapshot(WindowSnapshot {
            windows: vec![
                mk_win(10, "/Apps/Chrome.app", 1),
                mk_win(11, "/Apps/VSCode.app", 1),
                mk_win(20, "/Apps/ChatGPT.app", 1),
                mk_win(30, "/Apps/Finder.app", 1),
            ],
            ..Default::default()
        });
        assert_eq!(model.window_order, vec![30, 20, 10, 11]);

        // Open Telegram (pinned rank 1) -> inserts between Finder and ChatGPT!
        model.apply_snapshot(WindowSnapshot {
            windows: vec![
                mk_win(10, "/Apps/Chrome.app", 1),
                mk_win(11, "/Apps/VSCode.app", 1),
                mk_win(20, "/Apps/ChatGPT.app", 1),
                mk_win(30, "/Apps/Finder.app", 1),
                mk_win(40, "/Apps/Telegram.app", 1),
            ],
            ..Default::default()
        });
        assert_eq!(model.window_order, vec![30, 40, 20, 10, 11]);
    }

    #[test]
    fn drag_reorder_persists_across_snapshots() {
        let mut model = mk_model(vec!["/Apps/Finder.app"]);
        let snap = WindowSnapshot {
            windows: vec![
                mk_win(1, "/Apps/Chrome.app", 1),
                mk_win(2, "/Apps/VSCode.app", 1),
                mk_win(3, "/Apps/Lark.app", 1),
            ],
            ..Default::default()
        };
        model.apply_snapshot(snap.clone());
        assert_eq!(model.window_order, vec![1, 2, 3]);

        // Drag win 3 to position of win 1
        assert!(model.reorder_window(3, 1));
        assert_eq!(model.window_order, vec![3, 1, 2]);

        // Next poll arrives -> order must stay [3, 1, 2]
        model.apply_snapshot(snap);
        let ids: Vec<u32> = model
            .windows_for_display(1)
            .into_iter()
            .map(|w| w.id)
            .collect();
        assert_eq!(ids, vec![3, 1, 2]);
    }

    #[test]
    fn optimistic_focus_prevents_stale_snapshot_flicker() {
        let mut model = mk_model(vec![]);
        let mut w1 = mk_win(1, "/Apps/Chrome.app", 1);
        w1.is_focused = true;
        let w2 = mk_win(2, "/Apps/Telegram.app", 1);

        model.apply_snapshot(WindowSnapshot {
            windows: vec![w1.clone(), w2.clone()],
            ..Default::default()
        });

        // User clicks Telegram (win 2) -> instant optimistic focus
        model.optimistic_focus_window(2);
        assert!(model.snapshot.windows.iter().find(|w| w.id == 2).unwrap().is_focused);
        assert!(!model.snapshot.windows.iter().find(|w| w.id == 1).unwrap().is_focused);

        // A stale snapshot arrives mid-switch still claiming win 1 is focused -> shielded!
        model.apply_snapshot(WindowSnapshot {
            windows: vec![w1.clone(), w2.clone()],
            ..Default::default()
        });
        assert!(model.snapshot.windows.iter().find(|w| w.id == 2).unwrap().is_focused);
        assert!(model.optimistic_focus.is_some());

        // Real post-switch snapshot confirms win 2 is focused -> clears optimistic guard cleanly
        let mut w1_off = w1;
        w1_off.is_focused = false;
        let mut w2_on = w2;
        w2_on.is_focused = true;
        model.apply_snapshot(WindowSnapshot {
            windows: vec![w1_off, w2_on],
            ..Default::default()
        });
        assert!(model.snapshot.windows.iter().find(|w| w.id == 2).unwrap().is_focused);
        assert!(model.optimistic_focus.is_none());
    }
}
