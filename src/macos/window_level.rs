use crossbeam_channel::Sender;
use raw_window_handle::RawWindowHandle;

#[cfg(target_os = "macos")]
use block2::RcBlock;
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::runtime::AnyObject;
#[cfg(target_os = "macos")]
use objc2::{msg_send, MainThreadMarker};
#[cfg(target_os = "macos")]
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDidChangeScreenParametersNotification,
    NSScreen, NSStatusWindowLevel, NSView, NSWindow, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWorkspace, NSWorkspaceDidWakeNotification,
    NSWorkspaceScreensDidWakeNotification, NSWorkspaceSessionDidBecomeActiveNotification,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSNumber, NSPoint, NSRect, NSSize, NSString,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ScreenRect {
    pub fn intersection_area(&self, other: &ScreenRect) -> f64 {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = (self.x + self.width).min(other.x + other.width);
        let y2 = (self.y + self.height).min(other.y + other.height);
        if x2 > x1 && y2 > y1 {
            (x2 - x1) * (y2 - y1)
        } else {
            0.0
        }
    }

    pub fn contains_point(&self, px: f64, py: f64) -> bool {
        px >= self.x && px < self.x + self.width && py >= self.y && py < self.y + self.height
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub display_id: u32,
    pub is_primary: bool,
    /// Quartz / CoreGraphics global coordinates (top-left origin of primary display, Y down).
    pub quartz_frame: ScreenRect,
    /// AppKit / Cocoa global coordinates (bottom-left origin of primary display, Y up).
    pub cocoa_frame: ScreenRect,
}

/// Disable macOS Touch Bar API integration for MacBar.
/// MacBar is an Accessory taskbar with no Touch Bar items; disabling AppKit's automatic
/// Touch Bar finder avoids unnecessary KVO observer churn on Touch Bar MacBooks.
#[cfg(target_os = "macos")]
pub fn disable_touch_bar_api() {
    unsafe {
        let defaults: *mut AnyObject =
            msg_send![objc2::class!(NSUserDefaults), standardUserDefaults];
        if !defaults.is_null() {
            let key = NSString::from_str("NSFunctionBarAPIEnabled");
            let no = NSNumber::new_bool(false);
            let dict: *mut AnyObject = msg_send![
                objc2::class!(NSDictionary),
                dictionaryWithObject: &*no,
                forKey: &*key
            ];
            if !dict.is_null() {
                let _: () = msg_send![defaults, registerDefaults: dict];
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn disable_touch_bar_api() {}

/// Set app to Accessory policy so it does not show in macOS Dock, Cmd+Tab, or hijack the menu bar.
#[cfg(target_os = "macos")]
pub fn set_accessory_activation_policy() {
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        unsafe {
            let _: () = msg_send![&*app, setAutomaticCustomizeTouchBarMenuItemEnabled: false];
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn set_accessory_activation_policy() {}

#[cfg(target_os = "macos")]
fn screen_display_id(screen: &NSScreen) -> u32 {
    let desc = screen.deviceDescription();
    let key = NSString::from_str("NSScreenNumber");
    let obj: Option<Retained<AnyObject>> = unsafe { msg_send![&desc, objectForKey: &*key] };
    if let Some(obj) = obj {
        if let Ok(num) = obj.downcast::<NSNumber>() {
            return num.unsignedIntValue();
        }
    }
    0
}

/// Enumerate all connected monitors with both Quartz (top-left) and Cocoa (bottom-left) frames.
/// Safe to call from any thread (uses CGGetActiveDisplayList / CGDisplayBounds).
#[cfg(target_os = "macos")]
pub fn list_monitors_quartz() -> Vec<MonitorInfo> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGGetActiveDisplayList(
            max_displays: u32,
            active_displays: *mut u32,
            display_count: *mut u32,
        ) -> i32;
        fn CGDisplayBounds(display: u32) -> objc2_core_foundation::CGRect;
    }

    let main_id = unsafe { CGMainDisplayID() };
    let mut ids = [0u32; 32];
    let mut count = 0u32;
    let err = unsafe { CGGetActiveDisplayList(32, ids.as_mut_ptr(), &mut count) };
    if err != 0 || count == 0 {
        return Vec::new();
    }

    let main_bounds = unsafe { CGDisplayBounds(main_id) };
    let primary_h = main_bounds.size.height;

    let mut monitors = Vec::with_capacity(count as usize);
    for &id in &ids[..count as usize] {
        let b = unsafe { CGDisplayBounds(id) };
        let quartz = ScreenRect {
            x: b.origin.x,
            y: b.origin.y,
            width: b.size.width,
            height: b.size.height,
        };
        let cocoa = ScreenRect {
            x: quartz.x,
            y: primary_h - (quartz.y + quartz.height),
            width: quartz.width,
            height: quartz.height,
        };
        monitors.push(MonitorInfo {
            display_id: id,
            is_primary: id == main_id,
            quartz_frame: quartz,
            cocoa_frame: cocoa,
        });
    }

    // Stable order: primary first, then left-to-right, top-to-bottom
    monitors.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| {
                a.quartz_frame
                    .x
                    .partial_cmp(&b.quartz_frame.x)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.display_id.cmp(&b.display_id))
    });

    monitors
}

#[cfg(not(target_os = "macos"))]
pub fn list_monitors_quartz() -> Vec<MonitorInfo> {
    Vec::new()
}

/// Find the display ID that best owns a Quartz bounding rect (largest intersection area).
pub fn display_id_for_quartz_rect(rect: ScreenRect, monitors: &[MonitorInfo]) -> u32 {
    if monitors.is_empty() {
        return 0;
    }

    let mut best_id = None;
    let mut best_area = 0.0f64;

    for m in monitors {
        let area = m.quartz_frame.intersection_area(&rect);
        if area > best_area {
            best_area = area;
            best_id = Some(m.display_id);
        }
    }

    if let Some(id) = best_id {
        return id;
    }

    // Fallback: center point containment
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;
    for m in monitors {
        if m.quartz_frame.contains_point(cx, cy) {
            return m.display_id;
        }
    }

    // Fallback: nearest monitor center
    let mut nearest_id = monitors[0].display_id;
    let mut best_dist = f64::MAX;
    for m in monitors {
        let mx = m.quartz_frame.x + m.quartz_frame.width * 0.5;
        let my = m.quartz_frame.y + m.quartz_frame.height * 0.5;
        let d = (cx - mx).powi(2) + (cy - my).powi(2);
        if d < best_dist {
            best_dist = d;
            nearest_id = m.display_id;
        }
    }
    nearest_id
}

#[cfg(target_os = "macos")]
fn extract_ns_view_ptr(raw: RawWindowHandle) -> Option<usize> {
    match raw {
        RawWindowHandle::AppKit(handle) => {
            let view_ptr = handle.ns_view.as_ptr() as usize;
            if view_ptr == 0 {
                None
            } else {
                Some(view_ptr)
            }
        }
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn make_gpui_view_first_responder(win: &NSWindow, view_ptr: Option<usize>) {
    if let Some(vp) = view_ptr {
        if vp != 0 {
            let view = unsafe { &*(vp as *const NSView) };
            let _ = win.makeFirstResponder(Some(view));
        }
    }
}

#[cfg(target_os = "macos")]
fn extract_ns_window(raw: RawWindowHandle) -> Option<Retained<NSWindow>> {
    match raw {
        RawWindowHandle::AppKit(handle) => {
            let view_ptr = handle.ns_view.as_ptr() as *const NSView;
            if view_ptr.is_null() {
                return None;
            }
            let view = unsafe { &*view_ptr };
            view.window()
        }
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn find_cocoa_screen_frame(display_id: u32) -> Option<NSRect> {
    let mtm = MainThreadMarker::new()?;
    let screens = NSScreen::screens(mtm);
    for screen in screens.iter() {
        if screen_display_id(&screen) == display_id {
            return Some(screen.frame());
        }
    }
    NSScreen::mainScreen(mtm).map(|s| s.frame())
}

#[cfg(target_os = "macos")]
fn dispatch_main_async<F: FnOnce() + 'static>(f: F) {
    use core::ffi::c_void;

    unsafe extern "C" {
        static _dispatch_main_q: c_void;
        fn dispatch_async_f(
            queue: *const c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    extern "C" fn trampoline<F: FnOnce()>(ctx: *mut c_void) {
        let boxed = unsafe { Box::from_raw(ctx as *mut F) };
        boxed();
    }

    let ctx = Box::into_raw(Box::new(f)) as *mut c_void;
    unsafe {
        let q = &_dispatch_main_q as *const c_void;
        dispatch_async_f(q, ctx, trampoline::<F>);
    }
}

#[cfg(target_os = "macos")]
fn dispatch_main_after_ms<F: FnOnce() + 'static>(delay_ms: u64, f: F) {
    use core::ffi::c_void;

    const DISPATCH_TIME_NOW: u64 = 0;

    unsafe extern "C" {
        static _dispatch_main_q: c_void;
        fn dispatch_time(when: u64, delta: i64) -> u64;
        fn dispatch_after_f(
            when: u64,
            queue: *const c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    extern "C" fn trampoline<F: FnOnce()>(ctx: *mut c_void) {
        let boxed = unsafe { Box::from_raw(ctx as *mut F) };
        boxed();
    }

    let ctx = Box::into_raw(Box::new(f)) as *mut c_void;
    unsafe {
        let q = &_dispatch_main_q as *const c_void;
        let when = dispatch_time(DISPATCH_TIME_NOW, (delay_ms as i64) * 1_000_000);
        dispatch_after_f(when, q, ctx, trampoline::<F>);
    }
}

/// Launch macOS Activity Monitor directly.
pub fn open_activity_monitor() {
    std::thread::spawn(|| {
        let _ = std::process::Command::new("/usr/bin/open")
            .arg("-a")
            .arg("Activity Monitor")
            .spawn();
    });
}

#[cfg(target_os = "macos")]
fn set_window_corner_radius(win: &NSWindow, radius: f64) {
    if let Some(content_view) = win.contentView() {
        content_view.setWantsLayer(true);
        unsafe {
            let layer: *mut AnyObject = msg_send![&content_view, layer];
            if !layer.is_null() {
                let _: () = msg_send![layer, setCornerRadius: radius];
                let _: () = msg_send![layer, setMasksToBounds: true];
            }
        }
    }
}

/// Configure a GPUI window to behave as a docked bottom taskbar on `display_id`.
/// Deferred to the next main runloop turn to avoid re-entrant GPUI RefCell borrows on resize/move.
#[cfg(target_os = "macos")]
pub fn configure_taskbar_window(
    raw: RawWindowHandle,
    display_id: u32,
    bar_height: f64,
    bar_offset: f64,
) {
    let Some(win) = extract_ns_window(raw) else {
        return;
    };

    let win_ptr = Retained::into_raw(win) as usize;
    dispatch_main_async(move || {
        let Some(win) = (unsafe { Retained::from_raw(win_ptr as *mut NSWindow) }) else {
            return;
        };

        win.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel);
        win.setLevel(NSStatusWindowLevel);
        win.setHidesOnDeactivate(false);
        win.setHasShadow(false);
        win.setMovable(false);
        win.setMovableByWindowBackground(false);
        // Omit `FullScreenAuxiliary` so macOS automatically hides MacBar on native Fullscreen Spaces.
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );

        if let Some(screen_frame) = find_cocoa_screen_frame(display_id) {
            let bar_frame = NSRect::new(
                NSPoint::new(screen_frame.origin.x, screen_frame.origin.y + bar_offset),
                NSSize::new(screen_frame.size.width, bar_height),
            );
            win.setFrame_display(bar_frame, true);
        }

        win.orderFrontRegardless();
    });
}

#[cfg(not(target_os = "macos"))]
pub fn configure_taskbar_window(
    _raw: RawWindowHandle,
    _display_id: u32,
    _bar_height: f64,
    _bar_offset: f64,
) {
}

/// Reposition an existing taskbar window when screen resolution/arrangement changes or after wake/unlock.
#[cfg(target_os = "macos")]
pub fn update_taskbar_frame(
    raw: RawWindowHandle,
    display_id: u32,
    bar_height: f64,
    bar_offset: f64,
    ensure_visible: bool,
) {
    let Some(win) = extract_ns_window(raw) else {
        return;
    };
    let win_ptr = Retained::into_raw(win) as usize;
    dispatch_main_async(move || {
        let Some(win) = (unsafe { Retained::from_raw(win_ptr as *mut NSWindow) }) else {
            return;
        };
        win.setLevel(NSStatusWindowLevel);
        if let Some(screen_frame) = find_cocoa_screen_frame(display_id) {
            let bar_frame = NSRect::new(
                NSPoint::new(screen_frame.origin.x, screen_frame.origin.y + bar_offset),
                NSSize::new(screen_frame.size.width, bar_height),
            );
            win.setFrame_display(bar_frame, true);
        }
        if ensure_visible {
            win.orderFrontRegardless();
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub fn update_taskbar_frame(
    _raw: RawWindowHandle,
    _display_id: u32,
    _bar_height: f64,
    _bar_offset: f64,
    _ensure_visible: bool,
) {
}

/// Hide or restore a monitor's docked bar when a fullscreen app/video occupies that monitor.
#[cfg(target_os = "macos")]
pub fn set_taskbar_fullscreen_hidden(raw: RawWindowHandle, hidden: bool) {
    let Some(win) = extract_ns_window(raw) else {
        return;
    };
    let win_ptr = Retained::into_raw(win) as usize;
    dispatch_main_async(move || {
        let Some(win) = (unsafe { Retained::from_raw(win_ptr as *mut NSWindow) }) else {
            return;
        };
        if hidden {
            win.orderOut(None);
        } else {
            win.orderFrontRegardless();
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub fn set_taskbar_fullscreen_hidden(_raw: RawWindowHandle, _hidden: bool) {}

/// Configure the floating Start Menu popup window (starts hidden via orderOut).
#[cfg(target_os = "macos")]
pub fn configure_start_menu_window(raw: RawWindowHandle) {
    let Some(win) = extract_ns_window(raw) else {
        return;
    };
    let view_ptr = extract_ns_view_ptr(raw);

    let win_ptr = Retained::into_raw(win) as usize;
    dispatch_main_async(move || {
        let Some(win) = (unsafe { Retained::from_raw(win_ptr as *mut NSWindow) }) else {
            return;
        };

        win.setStyleMask(NSWindowStyleMask::Borderless);
        win.setLevel(NSStatusWindowLevel + 1);
        win.setHidesOnDeactivate(false);
        win.setHasShadow(true);
        win.setMovable(false);
        win.setMovableByWindowBackground(false);
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Transient
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        set_window_corner_radius(&win, 14.0);
        // Restore GPUIView as firstResponder because `setStyleMask(Borderless)` resets it!
        make_gpui_view_first_responder(&win, view_ptr);
        win.orderOut(None);
    });
}

#[cfg(not(target_os = "macos"))]
pub fn configure_start_menu_window(_raw: RawWindowHandle) {}

/// Position and reveal the Start Menu popup above the bottom-left corner of `display_id`.
#[cfg(target_os = "macos")]
pub fn show_start_menu_on_display(
    raw: RawWindowHandle,
    display_id: u32,
    bar_height: f64,
    bar_offset: f64,
    width: f64,
    preferred_height: f64,
) {
    let Some(win) = extract_ns_window(raw) else {
        return;
    };
    let view_ptr = extract_ns_view_ptr(raw);

    let win_ptr = Retained::into_raw(win) as usize;
    dispatch_main_async(move || {
        let Some(win) = (unsafe { Retained::from_raw(win_ptr as *mut NSWindow) }) else {
            return;
        };

        if let Some(screen_frame) = find_cocoa_screen_frame(display_id) {
            let max_h = (screen_frame.size.height - bar_height - bar_offset - 44.0).max(320.0);
            let h = preferred_height.min(max_h);
            let x = screen_frame.origin.x + 8.0;
            let y = screen_frame.origin.y + bar_height + bar_offset + 8.0;
            let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(width, h));
            win.setFrame_display(rect, true);
        }

        win.orderFrontRegardless();
        if let Some(mtm) = MainThreadMarker::new() {
            let app = NSApplication::sharedApplication(mtm);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }
        win.makeKeyAndOrderFront(None);
        make_gpui_view_first_responder(&win, view_ptr);

        // On first activation of an Accessory app, WindowServer may complete activation
        // a few milliseconds after `makeKeyAndOrderFront`. Re-assert key & firstResponder if visible.
        let win_retry_ptr = Retained::into_raw(win) as usize;
        dispatch_main_after_ms(50, move || {
            let Some(win) = (unsafe { Retained::from_raw(win_retry_ptr as *mut NSWindow) }) else {
                return;
            };
            if win.isVisible() {
                if !win.isKeyWindow() {
                    if let Some(mtm) = MainThreadMarker::new() {
                        let app = NSApplication::sharedApplication(mtm);
                        #[allow(deprecated)]
                        app.activateIgnoringOtherApps(true);
                    }
                    win.makeKeyAndOrderFront(None);
                }
                make_gpui_view_first_responder(&win, view_ptr);
            }
        });
    });
}

#[cfg(not(target_os = "macos"))]
pub fn show_start_menu_on_display(
    _raw: RawWindowHandle,
    _display_id: u32,
    _bar_height: f64,
    _bar_offset: f64,
    _width: f64,
    _preferred_height: f64,
) {
}

/// Configure the floating Context Menu popup window (starts hidden).
#[cfg(target_os = "macos")]
pub fn configure_context_menu_window(raw: RawWindowHandle) {
    let Some(win) = extract_ns_window(raw) else {
        return;
    };
    let view_ptr = extract_ns_view_ptr(raw);

    let win_ptr = Retained::into_raw(win) as usize;
    dispatch_main_async(move || {
        let Some(win) = (unsafe { Retained::from_raw(win_ptr as *mut NSWindow) }) else {
            return;
        };

        win.setStyleMask(NSWindowStyleMask::Borderless);
        win.setLevel(NSStatusWindowLevel + 2);
        win.setHidesOnDeactivate(false);
        win.setHasShadow(true);
        win.setMovable(false);
        win.setMovableByWindowBackground(false);
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Transient
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        set_window_corner_radius(&win, 10.0);
        make_gpui_view_first_responder(&win, view_ptr);
        win.orderOut(None);
    });
}

#[cfg(not(target_os = "macos"))]
pub fn configure_context_menu_window(_raw: RawWindowHandle) {}

/// Show the Context Menu positioned cleanly relative to a source window & local GPUI point.
#[cfg(target_os = "macos")]
pub fn show_context_menu_at_window_point(
    menu_raw: RawWindowHandle,
    source_raw: RawWindowHandle,
    local_x: f64,
    local_y: f64,
    display_id: u32,
    bar_height: f64,
    from_taskbar: bool,
    menu_width: f64,
    menu_height: f64,
) {
    let Some(menu_win) = extract_ns_window(menu_raw) else {
        return;
    };
    let Some(src_win) = extract_ns_window(source_raw) else {
        return;
    };

    let src_frame = src_win.frame();
    let click_cocoa_x = src_frame.origin.x + local_x;
    let click_cocoa_y = src_frame.origin.y + src_frame.size.height - local_y;

    let mut target_x = click_cocoa_x;
    let mut target_y = if from_taskbar {
        src_frame.origin.y + bar_height + 6.0
    } else {
        click_cocoa_y - menu_height
    };

    if let Some(sf) = find_cocoa_screen_frame(display_id) {
        let min_x = sf.origin.x + 6.0;
        let max_x = sf.origin.x + sf.size.width - menu_width - 6.0;
        target_x = target_x.clamp(min_x, max_x.max(min_x));

        let min_y = sf.origin.y + bar_height + 6.0;
        let max_y = sf.origin.y + sf.size.height - menu_height - 6.0;
        target_y = target_y.clamp(min_y, max_y.max(min_y));
    }

    let rect = NSRect::new(
        NSPoint::new(target_x, target_y),
        NSSize::new(menu_width, menu_height),
    );
    let win_ptr = Retained::into_raw(menu_win) as usize;
    dispatch_main_async(move || {
        let Some(menu_win) = (unsafe { Retained::from_raw(win_ptr as *mut NSWindow) }) else {
            return;
        };
        menu_win.setFrame_display(rect, true);
        menu_win.orderFrontRegardless();
        if let Some(mtm) = MainThreadMarker::new() {
            let app = NSApplication::sharedApplication(mtm);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }
        menu_win.makeKeyAndOrderFront(None);

        let win_retry_ptr = Retained::into_raw(menu_win) as usize;
        dispatch_main_after_ms(45, move || {
            let Some(menu_win) = (unsafe { Retained::from_raw(win_retry_ptr as *mut NSWindow) })
            else {
                return;
            };
            if menu_win.isVisible() && !menu_win.isKeyWindow() {
                if let Some(mtm) = MainThreadMarker::new() {
                    let app = NSApplication::sharedApplication(mtm);
                    #[allow(deprecated)]
                    app.activateIgnoringOtherApps(true);
                }
                menu_win.makeKeyAndOrderFront(None);
            }
        });
    });
}

#[cfg(not(target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
pub fn show_context_menu_at_window_point(
    _menu_raw: RawWindowHandle,
    _source_raw: RawWindowHandle,
    _local_x: f64,
    _local_y: f64,
    _display_id: u32,
    _bar_height: f64,
    _from_taskbar: bool,
    _menu_width: f64,
    _menu_height: f64,
) {
}

/// Center and bring the Settings window to front on `display_id`.
#[cfg(target_os = "macos")]
pub fn show_settings_window_on_display(
    raw: RawWindowHandle,
    display_id: u32,
    width: f64,
    height: f64,
) {
    let Some(win) = extract_ns_window(raw) else {
        return;
    };
    let win_ptr = Retained::into_raw(win) as usize;
    dispatch_main_async(move || {
        let Some(win) = (unsafe { Retained::from_raw(win_ptr as *mut NSWindow) }) else {
            return;
        };
        win.setLevel(NSStatusWindowLevel + 1);
        win.setHidesOnDeactivate(false);
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::MoveToActiveSpace
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        if let Some(sf) = find_cocoa_screen_frame(display_id) {
            let x = sf.origin.x + (sf.size.width - width) * 0.5;
            let y = sf.origin.y + (sf.size.height - height) * 0.5;
            let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
            win.setFrame_display(rect, true);
        }
        win.orderFrontRegardless();
        if let Some(mtm) = MainThreadMarker::new() {
            let app = NSApplication::sharedApplication(mtm);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }
        win.makeKeyAndOrderFront(None);
    });
}

#[cfg(not(target_os = "macos"))]
pub fn show_settings_window_on_display(
    _raw: RawWindowHandle,
    _display_id: u32,
    _width: f64,
    _height: f64,
) {
}

/// Hide a popup window without destroying its GPUI view/textures.
#[cfg(target_os = "macos")]
pub fn hide_window(raw: RawWindowHandle) {
    if let Some(win) = extract_ns_window(raw) {
        let win_ptr = Retained::into_raw(win) as usize;
        dispatch_main_async(move || {
            if let Some(win) = unsafe { Retained::from_raw(win_ptr as *mut NSWindow) } {
                win.orderOut(None);
            }
        });
    }
}

#[cfg(not(target_os = "macos"))]
pub fn hide_window(_raw: RawWindowHandle) {}

/// Subscribe to macOS display reconfiguration, system wake, display wake, and lock-screen unlock
/// events so MacBar automatically reconciles and restores every display's bar after sleep/lock.
#[cfg(target_os = "macos")]
pub fn install_screen_change_observer(screen_tx: Sender<()>, wake_tx: Sender<()>) {
    let center = NSNotificationCenter::defaultCenter();
    let tx_screen = screen_tx.clone();
    let block = RcBlock::new(move |_notif: std::ptr::NonNull<NSNotification>| {
        let _ = tx_screen.try_send(());
    });
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
            None,
            &block,
        )
    };
    std::mem::forget(observer);

    // Also re-sync bars on system wake, screen wake, and session unlock (returning from Lock Screen).
    let ws_center = NSWorkspace::sharedWorkspace().notificationCenter();
    let wake_names = unsafe {
        [
            NSWorkspaceDidWakeNotification,
            NSWorkspaceScreensDidWakeNotification,
            NSWorkspaceSessionDidBecomeActiveNotification,
        ]
    };
    for name in wake_names {
        let tx_s = screen_tx.clone();
        let tx_w = wake_tx.clone();
        let ws_block = RcBlock::new(move |_notif: std::ptr::NonNull<NSNotification>| {
            let _ = tx_s.try_send(());
            let _ = tx_w.try_send(());
            // External monitors often finish renegotiating geometry 300-600ms after unlock/wake.
            let tx_s_later = tx_s.clone();
            let tx_w_later = tx_w.clone();
            dispatch_main_after_ms(600, move || {
                let _ = tx_s_later.try_send(());
                let _ = tx_w_later.try_send(());
            });
        });
        let obs = unsafe {
            ws_center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &ws_block)
        };
        std::mem::forget(obs);
    }
}

#[cfg(not(target_os = "macos"))]
pub fn install_screen_change_observer(_screen_tx: Sender<()>, _wake_tx: Sender<()>) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_monitor(id: u32, primary: bool, x: f64, y: f64, w: f64, h: f64) -> MonitorInfo {
        let rect = ScreenRect {
            x,
            y,
            width: w,
            height: h,
        };
        MonitorInfo {
            display_id: id,
            is_primary: primary,
            quartz_frame: rect,
            cocoa_frame: rect,
        }
    }

    #[test]
    fn assigns_windows_to_correct_monitor_side_by_side() {
        let monitors = vec![
            mk_monitor(1, true, 0.0, 0.0, 2560.0, 1440.0),
            mk_monitor(2, false, 2560.0, 0.0, 1920.0, 1080.0),
        ];

        // Window fully on primary monitor
        assert_eq!(
            display_id_for_quartz_rect(
                ScreenRect {
                    x: 100.0,
                    y: 100.0,
                    width: 1200.0,
                    height: 800.0,
                },
                &monitors
            ),
            1
        );

        // Window fully on secondary right monitor
        assert_eq!(
            display_id_for_quartz_rect(
                ScreenRect {
                    x: 2700.0,
                    y: 120.0,
                    width: 1000.0,
                    height: 700.0,
                },
                &monitors
            ),
            2
        );

        // Window straddling boundary (70% on monitor 2 -> belongs to monitor 2)
        assert_eq!(
            display_id_for_quartz_rect(
                ScreenRect {
                    x: 2260.0,
                    y: 100.0,
                    width: 1000.0,
                    height: 700.0,
                },
                &monitors
            ),
            2
        );
    }

    #[test]
    fn assigns_windows_to_monitor_stacked_vertically() {
        let monitors = vec![
            mk_monitor(1, true, 0.0, 0.0, 1728.0, 1117.0),
            mk_monitor(2, false, 0.0, -1440.0, 2560.0, 1440.0),
        ];

        assert_eq!(
            display_id_for_quartz_rect(
                ScreenRect {
                    x: 200.0,
                    y: -1200.0,
                    width: 1200.0,
                    height: 900.0,
                },
                &monitors
            ),
            2
        );
    }
}
