mod config;
mod macos;
mod state;
mod ui;

use crate::config::TaskbarConfig;
use crate::macos::apps::{list_installed_app_paths, load_apps, AppInfo};
use crate::macos::autostart::{sync_launch_at_login, SingleInstanceGuard};
use crate::macos::dock::{apply_hide_macos_dock, capture_original_dock_state};
use crate::macos::hotkey::{
    install_carbon_ctrl_esc_hotkey, spawn_win_key_listener, HotkeyEvent, HotkeySharedState,
};
use crate::macos::icons::IconCache;
use crate::macos::window_level::{
    configure_context_menu_window, configure_start_menu_window, configure_taskbar_window,
    disable_touch_bar_api, install_screen_change_observer, list_monitors_quartz,
    set_accessory_activation_policy, MonitorInfo,
};
use crate::macos::windows::{
    install_workspace_observers, spawn_ax_resize_observer, spawn_window_watcher, WindowSnapshot,
};
use crate::state::{
    reconcile_monitor_taskbars, restore_dock_on_exit, sync_fullscreen_visibility,
    toggle_start_menu_at_cursor, AppModel, WindowRegistry,
};
use crate::ui::context_menu::ContextMenuView;
use crate::ui::start_menu::StartMenuView;
use crate::ui::taskbar::TaskbarView;
use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use gpui::{
    point, px, size, App, AppContext, Bounds, DisplayId, Entity, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions,
};
use raw_window_handle::HasWindowHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

enum UiEvent {
    Snapshot(WindowSnapshot),
    AppsUpdated(Vec<AppInfo>),
    IconsReady,
    ScreensChanged,
    Hotkey(HotkeyEvent),
}

pub fn open_taskbar_for_monitor(
    monitor: &MonitorInfo,
    model: Entity<AppModel>,
    cx: &mut App,
) {
    let display_id = monitor.display_id;
    let bar_height = model.read(cx).config.bar_height;
    let bar_offset = cx.global::<WindowRegistry>().bar_offset;

    let bounds = Bounds::new(
        point(
            px(0.0),
            px(monitor.quartz_frame.height as f32 - bar_height - bar_offset as f32),
        ),
        size(px(monitor.quartz_frame.width as f32), px(bar_height)),
    );

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: Some(DisplayId::new(display_id as u64)),
        window_background: WindowBackgroundAppearance::Blurred,
        ..Default::default()
    };

    let result = cx.open_window(options, move |window, cx| {
        let raw_opt = HasWindowHandle::window_handle(window)
            .ok()
            .map(|h| h.as_raw());
        if let Some(raw) = raw_opt {
            configure_taskbar_window(raw, display_id, bar_height as f64, bar_offset);
            let any_handle = gpui::Window::window_handle(window);
            cx.global_mut::<WindowRegistry>()
                .taskbar_windows
                .insert(display_id, (any_handle, raw));
        }

        cx.new(|cx| TaskbarView::new(display_id, model, cx))
    });

    cx.spawn(async move |_| {
        if let Err(err) = result.await {
            log::error!("Failed to open taskbar for display {}: {:?}", display_id, err);
        }
    })
    .detach();
}

fn open_start_menu_window(model: Entity<AppModel>, primary_display_id: u32, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(8.0), px(80.0)),
            size(px(548.0), px(660.0)),
        ))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::Floating,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: Some(DisplayId::new(primary_display_id as u64)),
        window_background: WindowBackgroundAppearance::Blurred,
        ..Default::default()
    };

    let result = cx.open_window(options, move |window, cx| {
        let raw_opt = HasWindowHandle::window_handle(window)
            .ok()
            .map(|h| h.as_raw());
        let any_handle = gpui::Window::window_handle(window);
        let view = cx.new(|cx| StartMenuView::new(model, window, cx));

        if let Some(raw) = raw_opt {
            configure_start_menu_window(raw);
            let reg = cx.global_mut::<WindowRegistry>();
            reg.start_menu_window = Some((any_handle, raw));
            reg.start_menu_entity = Some(view.clone());
        }

        view
    });

    cx.spawn(async move |_| {
        if let Err(err) = result.await {
            log::error!("Failed to open Start Menu window: {:?}", err);
        }
    })
    .detach();
}

fn open_context_menu_window(model: Entity<AppModel>, primary_display_id: u32, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(16.0), px(80.0)),
            size(px(224.0), px(180.0)),
        ))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::Floating,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: Some(DisplayId::new(primary_display_id as u64)),
        window_background: WindowBackgroundAppearance::Blurred,
        ..Default::default()
    };

    let result = cx.open_window(options, move |window, cx| {
        let raw_opt = HasWindowHandle::window_handle(window)
            .ok()
            .map(|h| h.as_raw());
        let any_handle = gpui::Window::window_handle(window);
        let view = cx.new(|cx| ContextMenuView::new(model, window, cx));

        if let Some(raw) = raw_opt {
            configure_context_menu_window(raw);
            let reg = cx.global_mut::<WindowRegistry>();
            reg.context_menu_window = Some((any_handle, raw));
            reg.context_menu_entity = Some(view.clone());
        }

        view
    });

    cx.spawn(async move |_| {
        if let Err(err) = result.await {
            log::error!("Failed to open Context Menu window: {:?}", err);
        }
    })
    .detach();
}

fn spawn_app_scanner(
    rescan_rx: Receiver<()>,
    preload_icons_rx: Receiver<()>,
    ui_tx: Sender<UiEvent>,
    icon_cache: Arc<IconCache>,
) {
    std::thread::Builder::new()
        .name("app-scanner".into())
        .spawn(move || {
            let mut preload_all_requested = false;
            let mut last_paths: Vec<String> = Vec::new();
            let rescan_tick = crossbeam_channel::tick(Duration::from_secs(300));

            let do_scan = |listing: &[String], last_paths: &mut Vec<String>, preload: bool| -> bool {
                #[cfg(target_os = "macos")]
                let apps = objc2::rc::autoreleasepool(|_| load_apps(listing));
                #[cfg(not(target_os = "macos"))]
                let apps = load_apps(listing);

                *last_paths = apps.iter().map(|a| a.path.clone()).collect();
                if ui_tx.send(UiEvent::AppsUpdated(apps)).is_err() {
                    return false;
                }
                if preload {
                    for chunk in last_paths.chunks(24) {
                        if icon_cache.preload_batch(chunk) > 0 {
                            let _ = ui_tx.send(UiEvent::IconsReady);
                        }
                    }
                }
                true
            };

            // Initial scan: populate app list immediately for instant search, while deferring
            // decoding ~200 Start Menu icons until the user actually opens the Start Menu!
            let mut last_listing = list_installed_app_paths();
            if !do_scan(&last_listing, &mut last_paths, false) {
                return;
            }

            loop {
                crossbeam_channel::select! {
                    recv(preload_icons_rx) -> msg => {
                        if msg.is_err() {
                            break;
                        }
                        while preload_icons_rx.try_recv().is_ok() {}
                        // Start Menu just opened: pick up apps installed or removed since last scan
                        let listing = list_installed_app_paths();
                        if listing != last_listing {
                            last_listing = listing;
                            if !do_scan(&last_listing, &mut last_paths, false) {
                                break;
                            }
                            preload_all_requested = false;
                        }
                        if !preload_all_requested {
                            preload_all_requested = true;
                            for chunk in last_paths.chunks(24) {
                                if icon_cache.preload_batch(chunk) > 0 {
                                    let _ = ui_tx.send(UiEvent::IconsReady);
                                }
                            }
                        }
                    }
                    recv(rescan_rx) -> msg => {
                        if msg.is_err() {
                            break;
                        }
                        while rescan_rx.try_recv().is_ok() {}
                        last_listing = list_installed_app_paths();
                        if !do_scan(&last_listing, &mut last_paths, preload_all_requested) {
                            break;
                        }
                    }
                    recv(rescan_tick) -> _ => {
                        last_listing = list_installed_app_paths();
                        if !do_scan(&last_listing, &mut last_paths, preload_all_requested) {
                            break;
                        }
                    }
                }
            }
        })
        .expect("failed to spawn app-scanner thread");
}

fn spawn_event_multiplexer(
    snapshot_rx: Receiver<WindowSnapshot>,
    screen_rx: Receiver<()>,
    hotkey_rx: Receiver<HotkeyEvent>,
    ui_tx: Sender<UiEvent>,
) {
    std::thread::Builder::new()
        .name("event-mux".into())
        .spawn(move || {
            loop {
                crossbeam_channel::select! {
                    recv(snapshot_rx) -> msg => {
                        match msg {
                            Ok(snap) => {
                                if ui_tx.send(UiEvent::Snapshot(snap)).is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    recv(screen_rx) -> msg => {
                        match msg {
                            Ok(()) => {
                                if ui_tx.send(UiEvent::ScreensChanged).is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    recv(hotkey_rx) -> msg => {
                        match msg {
                            Ok(ev) => {
                                if ui_tx.send(UiEvent::Hotkey(ev)).is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        })
        .expect("failed to spawn event-mux thread");
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // Optional CLI flags for side-by-side preview & testing:
    //   --bar-offset <px>    Lift bar above bottom edge (skips hiding macOS Dock)
    //   --open-start-menu    Auto-open the Start Menu shortly after launch
    //   --open-settings      Auto-open the Settings window shortly after launch
    let mut bar_offset: f64 = 0.0;
    let mut auto_open_start = false;
    let mut auto_open_settings = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bar-offset" => {
                if let Some(v) = args.next() {
                    bar_offset = v.parse::<f64>().unwrap_or(0.0).max(0.0);
                }
            }
            "--open-start-menu" => auto_open_start = true,
            "--open-settings" => auto_open_settings = true,
            _ => {}
        }
    }

    let preview_mode = bar_offset > 0.0;

    // Prevent duplicate MacBar processes (e.g., if Launch at Login already started MacBar)
    let _single_instance_guard = if preview_mode {
        None
    } else {
        match SingleInstanceGuard::try_acquire() {
            Some(guard) => Some(guard),
            None => {
                log::info!("MacBar is already running; exiting duplicate instance.");
                return;
            }
        }
    };

    let mut config = TaskbarConfig::load();

    if !preview_mode {
        sync_launch_at_login(config.launch_at_login);
    }

    // Hide default macOS Dock on launch if enabled (skip during side-by-side preview mode)
    if config.hide_macos_dock && !preview_mode {
        if config.saved_dock_state.is_none() {
            config.saved_dock_state = Some(capture_original_dock_state());
            config.save();
        }
        std::thread::spawn(|| {
            apply_hide_macos_dock();
        });
    }

    let icon_cache = IconCache::new();

    // Eagerly preload Start icon + pinned apps so frame 1 is 100% crisp with zero flicker
    let _ = icon_cache.get_start_icon();
    icon_cache.preload_batch(&config.pinned_taskbar_apps);
    icon_cache.preload_batch(&config.pinned_start_apps);
    icon_cache.preload_batch(&config.recent_apps);

    let (wake_tx, wake_rx) = bounded::<()>(8);
    let (snapshot_tx, snapshot_rx) = unbounded::<WindowSnapshot>();
    let (screen_tx, screen_rx) = bounded::<()>(8);
    let (hotkey_tx, hotkey_rx) = bounded::<HotkeyEvent>(16);
    let (rescan_apps_tx, rescan_apps_rx) = bounded::<()>(4);
    let (preload_icons_tx, preload_icons_rx) = bounded::<()>(2);
    let (ui_tx, ui_rx) = unbounded::<UiEvent>();

    let hotkey_state = HotkeySharedState::new(config.effective_start_hotkey());

    // Disable AppKit Touch Bar API before NSApplication initializes to prevent unnecessary
    // `_NSTouchBarFinderObservation` KVO observers on Touch Bar MacBooks.
    disable_touch_bar_api();

    let app = gpui_platform::application();
    app.run(move |cx: &mut App| {
        // Accessory policy: no Dock icon, no Cmd+Tab entry, never steals top macOS menu bar
        set_accessory_activation_policy();

        // Install instant native macOS Workspace, Display hot-plug/wake/unlock, and zero-permission Ctrl+Esc hotkey
        install_workspace_observers(wake_tx.clone());
        install_screen_change_observer(screen_tx.clone(), wake_tx.clone());
        install_carbon_ctrl_esc_hotkey(hotkey_state.clone(), hotkey_tx.clone());

        // Start background workers (0% UI thread overhead)
        spawn_window_watcher(wake_rx, snapshot_tx, icon_cache.clone());
        spawn_ax_resize_observer(wake_tx.clone());
        spawn_app_scanner(
            rescan_apps_rx,
            preload_icons_rx,
            ui_tx.clone(),
            icon_cache.clone(),
        );
        spawn_win_key_listener(hotkey_state.clone(), hotkey_tx);
        spawn_event_multiplexer(snapshot_rx, screen_rx, hotkey_rx, ui_tx);

        let model = cx.new(|_| {
            AppModel::new(
                config,
                icon_cache.clone(),
                hotkey_state.clone(),
                preview_mode,
                wake_tx.clone(),
                rescan_apps_tx,
                preload_icons_tx,
            )
        });
        cx.set_global(WindowRegistry::new(model.clone(), bar_offset));

        // Restore macOS Dock cleanly on graceful quit
        let dock_restored = Arc::new(AtomicBool::new(false));
        let quit_sub = cx.on_app_quit({
            let dock_restored = dock_restored.clone();
            move |cx| {
                if !dock_restored.swap(true, Ordering::SeqCst) {
                    restore_dock_on_exit(cx);
                }
                async {}
            }
        });
        std::mem::forget(quit_sub);

        let monitors = list_monitors_quartz();
        let primary_id = monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| monitors.first())
            .map(|m| m.display_id)
            .unwrap_or(0);

        // Open a dedicated docked taskbar bar on EVERY connected monitor
        log::info!(
            "Detected {} monitor(s): {:?}",
            monitors.len(),
            monitors
                .iter()
                .map(|m| (
                    m.display_id,
                    m.is_primary,
                    m.quartz_frame.width as i32,
                    m.quartz_frame.height as i32
                ))
                .collect::<Vec<_>>()
        );
        for monitor in &monitors {
            open_taskbar_for_monitor(monitor, model.clone(), cx);
        }

        // Pre-warm Start Menu & Context Menu windows (hidden until triggered -> <5ms open!)
        open_start_menu_window(model.clone(), primary_id, cx);
        open_context_menu_window(model.clone(), primary_id, cx);

        if auto_open_start {
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(600))
                    .await;
                cx.update(|cx| {
                    crate::state::toggle_start_menu(primary_id, cx);
                });
            })
            .detach();
        }

        if auto_open_settings {
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(700))
                    .await;
                cx.update(|cx| {
                    crate::state::open_settings_window(primary_id, cx);
                });
            })
            .detach();
        }

        // Trigger initial immediate window snapshot
        let _ = wake_tx.try_send(());

        // Zero-polling reactive event bridge into GPUI's foreground executor
        cx.spawn(async move |cx| {
            let mut last_monitors = monitors;

            loop {
                let event = cx
                    .background_executor()
                    .spawn({
                        let rx = ui_rx.clone();
                        async move { rx.recv().ok() }
                    })
                    .await;

                let Some(first) = event else { break };

                // Batch-drain any queued events to coalesce redraws into a single VSync frame
                let mut events = vec![first];
                while let Ok(ev) = ui_rx.try_recv() {
                    events.push(ev);
                }

                let mut latest_snapshot: Option<WindowSnapshot> = None;
                let mut latest_apps: Option<Vec<AppInfo>> = None;
                let mut icons_ready = false;
                let mut screens_changed = false;
                let mut win_key_toggle = false;
                let mut recorded_hotkey: Option<crate::config::StartHotkey> = None;
                let mut hotkey_ui_dirty = false;

                for ev in events {
                    match ev {
                        UiEvent::Snapshot(s) => latest_snapshot = Some(s),
                        UiEvent::AppsUpdated(a) => latest_apps = Some(a),
                        UiEvent::IconsReady => icons_ready = true,
                        UiEvent::ScreensChanged => screens_changed = true,
                        UiEvent::Hotkey(he) => match he {
                            HotkeyEvent::ToggleStart => win_key_toggle = true,
                            HotkeyEvent::Recorded(hk) => {
                                recorded_hotkey = Some(hk);
                                hotkey_ui_dirty = true;
                            }
                            HotkeyEvent::RecordingCancelled | HotkeyEvent::StatusChanged => {
                                hotkey_ui_dirty = true;
                            }
                        },
                    }
                }

                let updated_monitors = if screens_changed {
                    Some(list_monitors_quartz())
                } else {
                    latest_snapshot.as_ref().and_then(|s| {
                        if s.monitors != last_monitors {
                            Some(s.monitors.clone())
                        } else {
                            None
                        }
                    })
                };

                cx.update(|cx| {
                    if let Some(new_monitors) = &updated_monitors {
                        reconcile_monitor_taskbars(new_monitors, cx);
                    }

                    let fs_displays = latest_snapshot
                        .as_ref()
                        .map(|s| s.fullscreen_displays.clone());

                    model.update(cx, |m, cx| {
                        let mut dirty = icons_ready || hotkey_ui_dirty;

                        if let Some(hk) = recorded_hotkey {
                            m.set_start_hotkey(hk);
                            dirty = true;
                        }

                        if let Some(apps) = latest_apps {
                            m.set_installed_apps(apps);
                            dirty = true;
                        }

                        if let Some(snap) = latest_snapshot {
                            if let Some(front) = &snap.frontmost_app_path {
                                m.config.record_recent_app(front);
                            }
                            m.apply_snapshot(snap);
                            dirty = true;
                        }

                        if dirty {
                            cx.notify();
                        }
                    });

                    if let Some(fs) = fs_displays {
                        sync_fullscreen_visibility(&fs, cx);
                    }

                    if win_key_toggle {
                        toggle_start_menu_at_cursor(cx);
                    }
                });

                if let Some(new_monitors) = updated_monitors {
                    if !new_monitors.is_empty() {
                        last_monitors = new_monitors;
                    }
                }
            }
        })
        .detach();
    });
}
