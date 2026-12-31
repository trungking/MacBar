use crate::macos::window_level::{
    display_id_for_quartz_rect, list_monitors_quartz, MonitorInfo, ScreenRect,
};
use crossbeam_channel::{Receiver, Sender};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::time::Duration;

#[cfg(target_os = "macos")]
use block2::RcBlock;
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication,
    NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification,
    NSWorkspaceDidActivateApplicationNotification, NSWorkspaceDidHideApplicationNotification,
    NSWorkspaceDidLaunchApplicationNotification, NSWorkspaceDidTerminateApplicationNotification,
    NSWorkspaceDidUnhideApplicationNotification,
};
#[cfg(target_os = "macos")]
use objc2_foundation::NSNotification;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowItem {
    /// CoreGraphics Window ID (stable across refreshes; synthetic fallback if unavailable).
    pub id: u32,
    pub pid: i32,
    pub app_name: String,
    pub app_path: String,
    pub bundle_id: Option<String>,
    pub title: String,
    /// Display (`CGDirectDisplayID`) this window currently lives on.
    pub display_id: u32,
    pub is_focused: bool,
    pub is_minimized: bool,
    /// Fallback index within the app's AX windows list.
    pub ax_index: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WindowSnapshot {
    pub windows: Vec<WindowItem>,
    pub running_app_paths: HashSet<String>,
    pub frontmost_app_path: Option<String>,
    pub accessibility_trusted: bool,
    pub monitors: Vec<MonitorInfo>,
    /// Displays currently covered by a fullscreen app or fullscreen video (MacBar auto-hides on these).
    pub fullscreen_displays: HashSet<u32>,
}

impl Default for WindowSnapshot {
    fn default() -> Self {
        Self {
            windows: Vec::new(),
            running_app_paths: HashSet::new(),
            frontmost_app_path: None,
            accessibility_trusted: is_accessibility_trusted(),
            monitors: list_monitors_quartz(),
            fullscreen_displays: HashSet::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct RunningAppMeta {
    pid: i32,
    app_name: String,
    app_path: String,
    bundle_id: Option<String>,
    is_active: bool,
    is_hidden: bool,
    is_regular: bool,
}

#[derive(Debug, Clone)]
struct CgWindowEntry {
    id: u32,
    pid: i32,
    bounds: ScreenRect,
    title: Option<String>,
    layer: i32,
    alpha: f64,
    is_onscreen: bool,
    z_order: usize,
}

static MINIMIZED_WIN_IDS: std::sync::LazyLock<parking_lot::Mutex<HashMap<u32, std::time::Instant>>> =
    std::sync::LazyLock::new(|| parking_lot::Mutex::new(HashMap::new()));
static SPACE_CHANGED_FLAG: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static AX_EVENT_FLAG: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static SAFE_AREA_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static SAFE_AREA_BAR_HEIGHT_BITS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

/// Update live Safe Area clamping settings (reserves `bar_height` px at the bottom of every monitor).
pub fn set_safe_area_config(enabled: bool, bar_height: f32) {
    SAFE_AREA_ENABLED.store(enabled, std::sync::atomic::Ordering::Relaxed);
    SAFE_AREA_BAR_HEIGHT_BITS.store(bar_height.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

fn safe_area_config() -> (bool, f64) {
    let enabled = SAFE_AREA_ENABLED.load(std::sync::atomic::Ordering::Relaxed);
    let h = f32::from_bits(SAFE_AREA_BAR_HEIGHT_BITS.load(std::sync::atomic::Ordering::Relaxed))
        as f64;
    (enabled, h)
}

/// Returns `true` when `win` covers the entire `monitor` (borderless/video/native fullscreen),
/// as opposed to a regular maximized window sitting below the macOS menu bar.
pub fn is_fullscreen_window_on_monitor(win: ScreenRect, monitor: ScreenRect) -> bool {
    monitor.width > 100.0
        && monitor.height > 100.0
        && win.x <= monitor.x + 2.0
        && win.y <= monitor.y + 2.0
        && win.width >= monitor.width - 2.0
        && win.height >= monitor.height - 2.0
}

/// Pure safe-area height clamp for a standard window on `monitor`.
/// Returns `Some(new_height)` when the window overlaps the bottom taskbar region and should be
/// shrunk so its bottom sits flush above the taskbar. Leaves native fullscreen windows untouched.
pub fn compute_safe_area_clamped_height(
    win: ScreenRect,
    monitor: ScreenRect,
    bar_height: f64,
) -> Option<f64> {
    if bar_height <= 0.0 || win.height < 160.0 {
        return None;
    }

    // Leave native / borderless fullscreen windows untouched
    if is_fullscreen_window_on_monitor(win, monitor) {
        return None;
    }

    let safe_bottom = monitor.y + monitor.height - bar_height;
    let win_bottom = win.y + win.height;
    if win_bottom <= safe_bottom + 2.0 {
        return None;
    }

    let target_height = (safe_bottom - win.y).floor();
    if target_height < 160.0 || (win.height - target_height).abs() < 2.0 {
        return None;
    }

    Some(target_height)
}

fn mark_window_minimized(win_id: u32) {
    MINIMIZED_WIN_IDS
        .lock()
        .insert(win_id, std::time::Instant::now());
}

/// Keeps `win_id` protected from disappearing during the unminimize animation, while allowing
/// `poll_snapshot` to clear the minimized flag the instant the window is genuinely back on screen.
fn mark_window_unminimizing(win_id: u32) {
    let past = std::time::Instant::now()
        .checked_sub(Duration::from_secs(2))
        .unwrap_or_else(std::time::Instant::now);
    MINIMIZED_WIN_IDS.lock().insert(win_id, past);
}

fn unmark_window_minimized(win_id: u32) {
    MINIMIZED_WIN_IDS.lock().remove(&win_id);
}

fn is_window_marked_minimized(win_id: u32) -> bool {
    MINIMIZED_WIN_IDS.lock().contains_key(&win_id)
}

fn can_auto_unmark_minimized(win_id: u32) -> bool {
    let map = MINIMIZED_WIN_IDS.lock();
    match map.get(&win_id) {
        Some(&marked_at) => marked_at.elapsed() >= Duration::from_millis(450),
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Raw macOS Accessibility & CoreFoundation FFI (lightweight, zero extra crates)
// ---------------------------------------------------------------------------
#[cfg(target_os = "macos")]
mod ax_ffi {
    use core::ffi::c_void;

    pub type CFTypeRef = *const c_void;
    pub type CFStringRef = *const c_void;
    pub type CFArrayRef = *const c_void;
    pub type CFDictionaryRef = *const c_void;
    pub type CFBooleanRef = *const c_void;
    pub type CFNumberRef = *const c_void;
    pub type AXUIElementRef = *const c_void;
    pub type AXValueRef = *const c_void;
    pub type AXObserverRef = *mut c_void;
    pub type CFRunLoopRef = *mut c_void;
    pub type CFRunLoopSourceRef = *mut c_void;
    pub type AXError = i32;
    pub type CFIndex = isize;

    pub type AXObserverCallback = unsafe extern "C" fn(
        observer: AXObserverRef,
        element: AXUIElementRef,
        notification: CFStringRef,
        refcon: *mut c_void,
    );

    pub const K_CF_RUN_LOOP_RUN_FINISHED: i32 = 1;
    pub const K_AX_ERROR_SUCCESS: AXError = 0;
    pub const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    pub const K_AX_VALUE_CGPOINT_TYPE: u32 = 1;
    pub const K_AX_VALUE_CGSIZE_TYPE: u32 = 2;
    pub const K_CF_NUMBER_SINT32_TYPE: i32 = 3;
    pub const K_CF_NUMBER_FLOAT64_TYPE: i32 = 6;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct RawCGPoint {
        pub x: f64,
        pub y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct RawCGSize {
        pub width: f64,
        pub height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct RawCGRect {
        pub origin: RawCGPoint,
        pub size: RawCGSize,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        pub static kCFBooleanTrue: CFBooleanRef;
        pub static kCFBooleanFalse: CFBooleanRef;
        pub static kCFTypeDictionaryKeyCallBacks: c_void;
        pub static kCFTypeDictionaryValueCallBacks: c_void;
        pub static kCFRunLoopDefaultMode: CFStringRef;

        pub fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        pub fn CFRunLoopAddSource(
            rl: CFRunLoopRef,
            source: CFRunLoopSourceRef,
            mode: CFStringRef,
        );
        pub fn CFRunLoopRemoveSource(
            rl: CFRunLoopRef,
            source: CFRunLoopSourceRef,
            mode: CFStringRef,
        );
        pub fn CFRunLoopRunInMode(
            mode: CFStringRef,
            seconds: f64,
            return_after_source_handled: bool,
        ) -> i32;
        pub fn CFRelease(cf: CFTypeRef);
        pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
        pub fn CFGetTypeID(cf: CFTypeRef) -> usize;
        pub fn CFStringGetTypeID() -> usize;
        pub fn CFBooleanGetTypeID() -> usize;
        pub fn CFBooleanGetValue(boolean: CFBooleanRef) -> bool;
        pub fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            num_bytes: CFIndex,
            encoding: u32,
            is_external_representation: bool,
        ) -> CFStringRef;
        pub fn CFStringGetLength(s: CFStringRef) -> CFIndex;
        pub fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
        pub fn CFStringGetCString(
            s: CFStringRef,
            buffer: *mut u8,
            buffer_size: CFIndex,
            encoding: u32,
        ) -> bool;
        pub fn CFArrayGetCount(array: CFArrayRef) -> CFIndex;
        pub fn CFArrayGetValueAtIndex(array: CFArrayRef, idx: CFIndex) -> *const c_void;
        pub fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: CFIndex,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        pub fn CFDictionaryGetValue(dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
        pub fn CFNumberGetValue(
            number: CFNumberRef,
            the_type: i32,
            value_ptr: *mut c_void,
        ) -> bool;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        pub static kAXTrustedCheckOptionPrompt: CFStringRef;
        pub fn AXIsProcessTrusted() -> bool;
        pub fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
        pub fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
        pub fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, timeout_in_seconds: f32)
            -> AXError;
        pub fn AXUIElementCopyAttributeValue(
            element: AXUIElementRef,
            attribute: CFStringRef,
            value: *mut CFTypeRef,
        ) -> AXError;
        pub fn AXUIElementSetAttributeValue(
            element: AXUIElementRef,
            attribute: CFStringRef,
            value: CFTypeRef,
        ) -> AXError;
        pub fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> AXError;
        pub fn AXValueCreate(the_type: u32, value_ptr: *const c_void) -> AXValueRef;
        pub fn AXValueGetValue(
            value: AXValueRef,
            the_type: u32,
            value_ptr: *mut c_void,
        ) -> bool;
        pub fn AXObserverCreate(
            application: i32,
            callback: AXObserverCallback,
            out_observer: *mut AXObserverRef,
        ) -> AXError;
        pub fn AXObserverAddNotification(
            observer: AXObserverRef,
            element: AXUIElementRef,
            notification: CFStringRef,
            refcon: *mut c_void,
        ) -> AXError;
        pub fn AXObserverGetRunLoopSource(observer: AXObserverRef) -> CFRunLoopSourceRef;
        // Private but universal SPI used by AltTab, yabai, AeroSpace, Lawand Taskbar
        pub fn _AXUIElementGetWindow(element: AXUIElementRef, window_id: *mut u32) -> AXError;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        pub fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFArrayRef;
        pub fn CGRectMakeWithDictionaryRepresentation(
            dict: CFDictionaryRef,
            rect: *mut RawCGRect,
        ) -> bool;
        pub fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
    }

    pub fn is_left_mouse_button_down() -> bool {
        // kCGEventSourceStateCombinedSessionState = 0, kCGMouseButtonLeft = 0
        unsafe { CGEventSourceButtonState(0, 0) }
    }

    pub const K_CG_WINDOW_LIST_OPTION_ALL: u32 = 0;
    pub const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;

    pub fn cf_str(s: &str) -> CFStringRef {
        unsafe {
            CFStringCreateWithBytes(
                std::ptr::null(),
                s.as_ptr(),
                s.len() as CFIndex,
                K_CF_STRING_ENCODING_UTF8,
                false,
            )
        }
    }

    /// Immortal cached CoreFoundation string keys for hot AX & CoreGraphics queries
    /// (eliminates hundreds of `CFStringCreateWithBytes` + `CFRelease` allocations per second).
    pub struct StaticCfKeys {
        pub cg_num: CFStringRef,
        pub cg_pid: CFStringRef,
        pub cg_layer: CFStringRef,
        pub cg_alpha: CFStringRef,
        pub cg_bounds: CFStringRef,
        pub cg_name: CFStringRef,
        pub cg_onscreen: CFStringRef,
        pub ax_windows: CFStringRef,
        pub ax_focused_window: CFStringRef,
        pub ax_main_window: CFStringRef,
        pub ax_role: CFStringRef,
        pub ax_subrole: CFStringRef,
        pub ax_minimized: CFStringRef,
        pub ax_fullscreen: CFStringRef,
        pub ax_title: CFStringRef,
        pub ax_position: CFStringRef,
        pub ax_size: CFStringRef,
        pub ax_enhanced_ui: CFStringRef,
        pub ax_main: CFStringRef,
        pub ax_raise: CFStringRef,
        pub ax_press: CFStringRef,
        pub ax_close_button: CFStringRef,
        pub ax_minimize_button: CFStringRef,
    }
    unsafe impl Send for StaticCfKeys {}
    unsafe impl Sync for StaticCfKeys {}

    pub static CF_KEYS: std::sync::LazyLock<StaticCfKeys> = std::sync::LazyLock::new(|| StaticCfKeys {
        cg_num: cf_str("kCGWindowNumber"),
        cg_pid: cf_str("kCGWindowOwnerPID"),
        cg_layer: cf_str("kCGWindowLayer"),
        cg_alpha: cf_str("kCGWindowAlpha"),
        cg_bounds: cf_str("kCGWindowBounds"),
        cg_name: cf_str("kCGWindowName"),
        cg_onscreen: cf_str("kCGWindowIsOnscreen"),
        ax_windows: cf_str("AXWindows"),
        ax_focused_window: cf_str("AXFocusedWindow"),
        ax_main_window: cf_str("AXMainWindow"),
        ax_role: cf_str("AXRole"),
        ax_subrole: cf_str("AXSubrole"),
        ax_minimized: cf_str("AXMinimized"),
        ax_fullscreen: cf_str("AXFullScreen"),
        ax_title: cf_str("AXTitle"),
        ax_position: cf_str("AXPosition"),
        ax_size: cf_str("AXSize"),
        ax_enhanced_ui: cf_str("AXEnhancedUserInterface"),
        ax_main: cf_str("AXMain"),
        ax_raise: cf_str("AXRaise"),
        ax_press: cf_str("AXPress"),
        ax_close_button: cf_str("AXCloseButton"),
        ax_minimize_button: cf_str("AXMinimizeButton"),
    });

    /// Resolve a known AX key to its immortal cached `CFStringRef` (returns `(ptr, needs_release)`).
    #[inline]
    fn resolve_ax_key(attr: &str) -> (CFStringRef, bool) {
        let k = &*CF_KEYS;
        let cached = match attr {
            "AXWindows" => k.ax_windows,
            "AXFocusedWindow" => k.ax_focused_window,
            "AXMainWindow" => k.ax_main_window,
            "AXRole" => k.ax_role,
            "AXSubrole" => k.ax_subrole,
            "AXMinimized" => k.ax_minimized,
            "AXFullScreen" => k.ax_fullscreen,
            "AXTitle" => k.ax_title,
            "AXPosition" => k.ax_position,
            "AXSize" => k.ax_size,
            "AXEnhancedUserInterface" => k.ax_enhanced_ui,
            "AXMain" => k.ax_main,
            "AXRaise" => k.ax_raise,
            "AXPress" => k.ax_press,
            "AXCloseButton" => k.ax_close_button,
            "AXMinimizeButton" => k.ax_minimize_button,
            _ => return (cf_str(attr), true),
        };
        (cached, false)
    }

    pub unsafe fn cf_string_to_rust(s: CFStringRef) -> Option<String> {
        if s.is_null() {
            return None;
        }
        unsafe {
            if CFGetTypeID(s) != CFStringGetTypeID() {
                return None;
            }
            let len = CFStringGetLength(s);
            let max_size = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
            if max_size <= 0 {
                return Some(String::new());
            }
            let mut buf = vec![0u8; max_size as usize];
            if CFStringGetCString(s, buf.as_mut_ptr(), max_size, K_CF_STRING_ENCODING_UTF8) {
                let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                buf.truncate(nul);
                String::from_utf8(buf).ok()
            } else {
                None
            }
        }
    }

    pub unsafe fn ax_copy_string(elem: AXUIElementRef, attr: &str) -> Option<String> {
        let (key, release) = resolve_ax_key(attr);
        let mut val: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(elem, key, &mut val) };
        if release {
            unsafe { CFRelease(key) };
        }
        if err != K_AX_ERROR_SUCCESS || val.is_null() {
            return None;
        }
        let out = unsafe { cf_string_to_rust(val) };
        unsafe { CFRelease(val) };
        out
    }

    pub unsafe fn ax_copy_bool(elem: AXUIElementRef, attr: &str) -> Option<bool> {
        let (key, release) = resolve_ax_key(attr);
        let mut val: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(elem, key, &mut val) };
        if release {
            unsafe { CFRelease(key) };
        }
        if err != K_AX_ERROR_SUCCESS || val.is_null() {
            return None;
        }
        let res = unsafe {
            if CFGetTypeID(val) == CFBooleanGetTypeID() {
                Some(CFBooleanGetValue(val))
            } else {
                None
            }
        };
        unsafe { CFRelease(val) };
        res
    }

    pub unsafe fn ax_copy_point(elem: AXUIElementRef, attr: &str) -> Option<RawCGPoint> {
        let (key, release) = resolve_ax_key(attr);
        let mut val: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(elem, key, &mut val) };
        if release {
            unsafe { CFRelease(key) };
        }
        if err != K_AX_ERROR_SUCCESS || val.is_null() {
            return None;
        }
        let mut pt = RawCGPoint::default();
        let ok = unsafe {
            AXValueGetValue(
                val,
                K_AX_VALUE_CGPOINT_TYPE,
                &mut pt as *mut RawCGPoint as *mut c_void,
            )
        };
        unsafe { CFRelease(val) };
        if ok {
            Some(pt)
        } else {
            None
        }
    }

    pub unsafe fn ax_copy_size(elem: AXUIElementRef, attr: &str) -> Option<RawCGSize> {
        let (key, release) = resolve_ax_key(attr);
        let mut val: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(elem, key, &mut val) };
        if release {
            unsafe { CFRelease(key) };
        }
        if err != K_AX_ERROR_SUCCESS || val.is_null() {
            return None;
        }
        let mut sz = RawCGSize::default();
        let ok = unsafe {
            AXValueGetValue(
                val,
                K_AX_VALUE_CGSIZE_TYPE,
                &mut sz as *mut RawCGSize as *mut c_void,
            )
        };
        unsafe { CFRelease(val) };
        if ok {
            Some(sz)
        } else {
            None
        }
    }

    pub unsafe fn ax_get_window_id(elem: AXUIElementRef) -> u32 {
        let mut wid: u32 = 0;
        let err = unsafe { _AXUIElementGetWindow(elem, &mut wid) };
        if err == K_AX_ERROR_SUCCESS {
            wid
        } else {
            0
        }
    }

    pub unsafe fn ax_set_bool(elem: AXUIElementRef, attr: &str, value: bool) -> bool {
        let (key, release) = resolve_ax_key(attr);
        let cf_val = unsafe {
            if value {
                kCFBooleanTrue
            } else {
                kCFBooleanFalse
            }
        };
        let err = unsafe { AXUIElementSetAttributeValue(elem, key, cf_val) };
        if release {
            unsafe { CFRelease(key) };
        }
        err == K_AX_ERROR_SUCCESS
    }

    pub unsafe fn ax_set_size(elem: AXUIElementRef, width: f64, height: f64) -> bool {
        let sz = RawCGSize { width, height };
        let val = unsafe { AXValueCreate(K_AX_VALUE_CGSIZE_TYPE, &sz as *const RawCGSize as *const c_void) };
        if val.is_null() {
            return false;
        }
        let err = unsafe { AXUIElementSetAttributeValue(elem, CF_KEYS.ax_size, val) };
        unsafe { CFRelease(val) };
        err == K_AX_ERROR_SUCCESS
    }

    pub unsafe fn ax_perform_action(elem: AXUIElementRef, action: &str) -> bool {
        let (key, release) = resolve_ax_key(action);
        let err = unsafe { AXUIElementPerformAction(elem, key) };
        if release {
            unsafe { CFRelease(key) };
        }
        err == K_AX_ERROR_SUCCESS
    }
}

#[cfg(target_os = "macos")]
pub fn is_accessibility_trusted() -> bool {
    unsafe { ax_ffi::AXIsProcessTrusted() }
}

#[cfg(not(target_os = "macos"))]
pub fn is_accessibility_trusted() -> bool {
    false
}

/// Prompt macOS Accessibility permission dialog and open System Settings -> Accessibility.
#[cfg(target_os = "macos")]
pub fn request_accessibility_permission() {
    use ax_ffi::*;
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt as *const c_void];
        let vals = [kCFBooleanTrue as *const c_void];
        let dict = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            vals.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const c_void,
        );
        if !dict.is_null() {
            let _ = AXIsProcessTrustedWithOptions(dict);
            CFRelease(dict);
        }
    }
    let _ = std::process::Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .spawn();
}

#[cfg(not(target_os = "macos"))]
pub fn request_accessibility_permission() {}

#[cfg(target_os = "macos")]
fn collect_running_apps() -> HashMap<i32, RunningAppMeta> {
    let my_pid = std::process::id() as i32;
    let workspace = NSWorkspace::sharedWorkspace();
    let apps = workspace.runningApplications();

    // Only collect Regular GUI apps — skipping ~90% of background daemons/XPC services BEFORE
    // touching `localizedName`/`bundleURL`/`bundleIdentifier` saves huge CPU & heap churn per poll!
    let mut map = HashMap::with_capacity(32);
    for app in apps.iter() {
        if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
            continue;
        }
        let pid = app.processIdentifier();
        if pid <= 0 || pid == my_pid {
            continue;
        }

        let app_name = app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("App {}", pid));

        let app_path = app
            .bundleURL()
            .and_then(|u| u.path())
            .map(|s| s.to_string())
            .unwrap_or_default();

        let bundle_id = app.bundleIdentifier().map(|s| s.to_string());

        map.insert(
            pid,
            RunningAppMeta {
                pid,
                app_name,
                app_path,
                bundle_id,
                is_active: app.isActive(),
                is_hidden: app.isHidden(),
                is_regular: true,
            },
        );
    }
    map
}

#[cfg(target_os = "macos")]
fn collect_cg_all_windows() -> Vec<CgWindowEntry> {
    use ax_ffi::*;

    let options = K_CG_WINDOW_LIST_OPTION_ALL | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS;
    let list = unsafe { CGWindowListCopyWindowInfo(options, 0) };
    if list.is_null() {
        return Vec::new();
    }

    let keys = &*CF_KEYS;
    let count = unsafe { CFArrayGetCount(list) };
    let mut result = Vec::with_capacity((count.max(0) as usize).min(256));

    for i in 0..count {
        let dict = unsafe { CFArrayGetValueAtIndex(list, i) } as CFDictionaryRef;
        if dict.is_null() {
            continue;
        }

        let mut layer: i32 = -1;
        let layer_ref = unsafe { CFDictionaryGetValue(dict, keys.cg_layer) };
        if !layer_ref.is_null() {
            unsafe {
                CFNumberGetValue(
                    layer_ref,
                    K_CF_NUMBER_SINT32_TYPE,
                    &mut layer as *mut i32 as *mut c_void,
                );
            }
        }
        if layer != 0 {
            continue;
        }

        let mut alpha: f64 = 1.0;
        let alpha_ref = unsafe { CFDictionaryGetValue(dict, keys.cg_alpha) };
        if !alpha_ref.is_null() {
            unsafe {
                CFNumberGetValue(
                    alpha_ref,
                    K_CF_NUMBER_FLOAT64_TYPE,
                    &mut alpha as *mut f64 as *mut c_void,
                );
            }
        }
        if alpha <= 0.01 {
            continue;
        }

        let is_onscreen = unsafe {
            let onscreen_ref = CFDictionaryGetValue(dict, keys.cg_onscreen);
            !onscreen_ref.is_null()
                && CFGetTypeID(onscreen_ref) == CFBooleanGetTypeID()
                && CFBooleanGetValue(onscreen_ref)
        };

        let mut win_id: i32 = 0;
        let id_ref = unsafe { CFDictionaryGetValue(dict, keys.cg_num) };
        if !id_ref.is_null() {
            unsafe {
                CFNumberGetValue(
                    id_ref,
                    K_CF_NUMBER_SINT32_TYPE,
                    &mut win_id as *mut i32 as *mut c_void,
                );
            }
        }

        let mut pid: i32 = 0;
        let pid_ref = unsafe { CFDictionaryGetValue(dict, keys.cg_pid) };
        if !pid_ref.is_null() {
            unsafe {
                CFNumberGetValue(
                    pid_ref,
                    K_CF_NUMBER_SINT32_TYPE,
                    &mut pid as *mut i32 as *mut c_void,
                );
            }
        }

        let mut raw_rect = RawCGRect::default();
        let bounds_ref = unsafe { CFDictionaryGetValue(dict, keys.cg_bounds) };
        if bounds_ref.is_null()
            || !unsafe { CGRectMakeWithDictionaryRepresentation(bounds_ref, &mut raw_rect) }
        {
            continue;
        }

        let title = unsafe {
            let name_ref = CFDictionaryGetValue(dict, keys.cg_name);
            cf_string_to_rust(name_ref).filter(|s| !s.trim().is_empty())
        };

        result.push(CgWindowEntry {
            id: win_id as u32,
            pid,
            bounds: ScreenRect {
                x: raw_rect.origin.x,
                y: raw_rect.origin.y,
                width: raw_rect.size.width,
                height: raw_rect.size.height,
            },
            title,
            layer,
            alpha,
            is_onscreen,
            z_order: i as usize,
        });
    }

    unsafe { CFRelease(list) };
    result
}

/// Per-window settle-debounce + unconditional post-clamp cooldown state for Safe Area clamping.
/// Waits for macOS maximize/Fill animations to finish (~160ms unchanged bounds with CG==AX) before
/// issuing ONE instant `ax_set_size`, then holds an UNCONDITIONAL 550ms cooldown that is NOT reset
/// by intermediate frames of our own resize (eliminating 4-5x jitter on Electron/Chrome/VS Code).
#[derive(Debug, Clone, Copy)]
struct SafeAreaWindowState {
    bounds: (i32, i32, i32, i32),
    settled_since: std::time::Instant,
    cooldown_until: Option<std::time::Instant>,
    last_clamped_bounds: Option<(i32, i32, i32, i32)>,
    same_bounds_attempts: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SafeAreaDecision {
    /// Window bounds are still animating; keep fast polling and wait for settle.
    WaitSettle,
    /// Geometry settled — issue ONE clean `ax_set_size` now.
    ClampNow,
    /// In unconditional post-clamp cooldown or backed off on a fixed-size window.
    Cooldown,
}

fn decide_safe_area_clamp(
    state: &mut Option<SafeAreaWindowState>,
    rect: ScreenRect,
    now: std::time::Instant,
) -> SafeAreaDecision {
    const SETTLE_DELAY: Duration = Duration::from_millis(160);
    const POST_CLAMP_COOLDOWN: Duration = Duration::from_millis(550);
    const FIXED_WINDOW_BACKOFF: Duration = Duration::from_millis(3000);

    let key = (
        rect.x.round() as i32,
        rect.y.round() as i32,
        rect.width.round() as i32,
        rect.height.round() as i32,
    );

    if let Some(st) = state.as_mut() {
        // CRITICAL: Never clear an active post-clamp cooldown when bounds step through
        // intermediate frames caused by our own `ax_set_size` call!
        if let Some(until) = st.cooldown_until {
            if now < until {
                st.bounds = key;
                st.settled_since = now;
                return SafeAreaDecision::Cooldown;
            }
            st.cooldown_until = None;
        }

        if st.bounds == key {
            if now.saturating_duration_since(st.settled_since) >= SETTLE_DELAY {
                let attempts = if st.last_clamped_bounds == Some(key) {
                    st.same_bounds_attempts.saturating_add(1)
                } else {
                    1
                };
                st.last_clamped_bounds = Some(key);
                st.same_bounds_attempts = attempts;
                let cd = if attempts >= 2 {
                    FIXED_WINDOW_BACKOFF
                } else {
                    POST_CLAMP_COOLDOWN
                };
                st.cooldown_until = Some(now + cd);
                SafeAreaDecision::ClampNow
            } else {
                SafeAreaDecision::WaitSettle
            }
        } else {
            st.bounds = key;
            st.settled_since = now;
            SafeAreaDecision::WaitSettle
        }
    } else {
        *state = Some(SafeAreaWindowState {
            bounds: key,
            settled_since: now,
            cooldown_until: None,
            last_clamped_bounds: None,
            same_bounds_attempts: 0,
        });
        SafeAreaDecision::WaitSettle
    }
}

/// Decide which display owns a window. Returns the display and whether it should be remembered.
///
/// CoreGraphics bounds follow the minimize/restore animation, so a window on display 2 is briefly
/// reported on whichever display holds the Dock. They are only trusted while they agree with the
/// remembered display; any change must be confirmed by `real_frame` (the window's own frame, which
/// stays put during the animation).
fn resolve_window_display(
    cg_bounds: Option<ScreenRect>,
    cached: Option<u32>,
    real_frame: impl FnOnce() -> Option<ScreenRect>,
    monitors: &[MonitorInfo],
    primary_display_id: u32,
) -> (u32, bool) {
    let cg_display = cg_bounds.map(|b| display_id_for_quartz_rect(b, monitors));

    if let Some(cached) = cached {
        if monitors.iter().any(|m| m.display_id == cached) {
            if cg_display.is_none_or(|d| d == cached) {
                return (cached, true);
            }
            let confirmed = real_frame().map(|b| display_id_for_quartz_rect(b, monitors));
            return (confirmed.unwrap_or(cached), true);
        }
        if cg_display.is_none() {
            // Its display is disconnected: show it on the primary one, but remember where it was.
            return (primary_display_id, false);
        }
    }

    match real_frame()
        .map(|b| display_id_for_quartz_rect(b, monitors))
        .or(cg_display)
    {
        Some(d) => (d, true),
        None => (primary_display_id, false),
    }
}

/// Stateful window tracker running on a dedicated background thread.
/// Maintains stable taskbar ordering and remembers each window's monitor even when minimized/hidden.
pub struct WindowTracker {
    stable_order: Vec<u32>,
    last_display_by_win: HashMap<u32, u32>,
    known_windows: HashMap<u32, WindowItem>,
    /// Settle-debounce + single-shot cooldown state per window so maximize never flickers.
    safe_area_state: HashMap<u32, SafeAreaWindowState>,
    was_mouse_down: bool,
    fast_poll_until: Option<std::time::Instant>,
    last_focused_window_id: Option<u32>,
    last_frontmost_app_path: Option<String>,
}

impl WindowTracker {
    pub fn new() -> Self {
        Self {
            stable_order: Vec::new(),
            last_display_by_win: HashMap::new(),
            known_windows: HashMap::new(),
            safe_area_state: HashMap::new(),
            was_mouse_down: false,
            fast_poll_until: None,
            last_focused_window_id: None,
            last_frontmost_app_path: None,
        }
    }

    pub fn desired_poll_interval(&self) -> Duration {
        if let Some(until) = self.fast_poll_until {
            if std::time::Instant::now() < until {
                return Duration::from_millis(45);
            }
        }
        // NSWorkspace + AXObserver deliver real-time <5ms wakeups for app switches, title changes,
        // resizes, moves, and minimize events; 1000ms fallback keeps idle CPU near 0%.
        Duration::from_millis(1000)
    }

    #[cfg(target_os = "macos")]
    pub fn poll_snapshot(&mut self) -> WindowSnapshot {
        let monitors = list_monitors_quartz();
        let primary_display_id = monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| monitors.first())
            .map(|m| m.display_id)
            .unwrap_or(0);

        let running_apps = collect_running_apps();
        let mut running_app_paths = HashSet::new();
        let mut active_pid: Option<i32> = None;

        for meta in running_apps.values() {
            if meta.is_regular && !meta.app_path.is_empty() {
                running_app_paths.insert(meta.app_path.clone());
            }
            if meta.is_active && meta.is_regular {
                active_pid = Some(meta.pid);
                if !meta.app_path.is_empty() {
                    self.last_frontmost_app_path = Some(meta.app_path.clone());
                }
            }
        }

        let cg_all_entries = collect_cg_all_windows();
        let cg_all_by_id: HashMap<u32, &CgWindowEntry> =
            cg_all_entries.iter().map(|e| (e.id, e)).collect();
        let cg_onscreen_entries: Vec<&CgWindowEntry> = cg_all_entries
            .iter()
            .filter(|e| e.is_onscreen)
            .collect();
        let cg_onscreen_by_id: HashMap<u32, &CgWindowEntry> = cg_onscreen_entries
            .iter()
            .map(|&e| (e.id, e))
            .collect();

        let ax_trusted = is_accessibility_trusted();
        let mut discovered: Vec<WindowItem> = Vec::new();
        let mut fullscreen_displays: HashSet<u32> = HashSet::new();
        let my_pid = std::process::id() as i32;

        // Detect borderless / video / native fullscreen windows per monitor via CoreGraphics.
        // Restrict to regular app layers [0, 25) so desktop wallpaper (layer < 0) and system
        // menu bar / status overlays (layer >= 25) never false-trigger fullscreen hiding.
        for entry in &cg_onscreen_entries {
            if entry.pid == my_pid || entry.layer < 0 || entry.layer >= 25 || entry.alpha <= 0.5 {
                continue;
            }
            let Some(meta) = running_apps.get(&entry.pid) else {
                continue;
            };
            if !meta.is_regular || meta.is_hidden {
                continue;
            }
            if meta.bundle_id.as_deref() == Some("com.apple.finder") && entry.title.is_none() {
                continue;
            }
            for mon in &monitors {
                if is_fullscreen_window_on_monitor(entry.bounds, mon.quartz_frame) {
                    fullscreen_displays.insert(mon.display_id);
                }
            }
        }

        if ax_trusted {
            self.collect_via_ax(
                &running_apps,
                &cg_onscreen_by_id,
                active_pid,
                &monitors,
                primary_display_id,
                &mut discovered,
                &mut fullscreen_displays,
            );
        } else {
            self.collect_via_cg_fallback(
                &running_apps,
                &cg_onscreen_entries,
                active_pid,
                &monitors,
                primary_display_id,
                &mut discovered,
            );
        }

        // If the user switched macOS Spaces, clear remembered un-minimized windows so other-Space
        // windows don't linger in fallback mode while keeping explicitly minimized & hidden apps.
        if SPACE_CHANGED_FLAG.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.known_windows.retain(|wid, item| {
                let is_hidden = running_apps
                    .get(&item.pid)
                    .map(|m| m.is_hidden)
                    .unwrap_or(false);
                is_hidden || is_window_marked_minimized(*wid)
            });
        }

        if AX_EVENT_FLAG.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.fast_poll_until =
                Some(std::time::Instant::now() + Duration::from_millis(800));
        }

        // Update remembered windows from newly discovered active/visible windows
        let mut discovered_ids: HashSet<u32> = HashSet::with_capacity(discovered.len());
        for w in &discovered {
            discovered_ids.insert(w.id);
            if !w.is_minimized
                && cg_onscreen_by_id.contains_key(&w.id)
                && can_auto_unmark_minimized(w.id)
            {
                unmark_window_minimized(w.id);
            }
            self.known_windows.insert(w.id, w.clone());
        }

        // Keep minimized, hidden, and transiently-missed on-screen windows on the taskbar
        // instead of letting them vanish or jump to the end of the tab order!
        let mut preserved_windows = Vec::new();
        self.known_windows.retain(|&wid, prev| {
            let Some(meta) = running_apps.get(&prev.pid) else {
                unmark_window_minimized(wid);
                return false;
            };
            if !meta.is_regular {
                unmark_window_minimized(wid);
                return false;
            }
            if discovered_ids.contains(&wid) {
                return true;
            }
            // Only preserve if the underlying CG window still exists (not closed!)
            let Some(cg_entry) = cg_all_by_id.get(&wid) else {
                // Synthetic AX window IDs (high bit set) won't be in cg_all_by_id: keep only if app is hidden
                if (wid & 0x8000_0000) != 0 && (meta.is_hidden || is_window_marked_minimized(wid)) {
                    let mut item = prev.clone();
                    item.is_minimized = true;
                    item.is_focused = false;
                    preserved_windows.push(item);
                    return true;
                }
                unmark_window_minimized(wid);
                return false;
            };

            // If the window is STILL visibly on-screen in CoreGraphics (e.g. AX timed out briefly
            // while switching/closing a sibling window), preserve it as visible in its exact slot!
            if cg_entry.is_onscreen
                && cg_entry.layer == 0
                && cg_entry.alpha > 0.01
                && !meta.is_hidden
                && !is_window_marked_minimized(wid)
            {
                let mut item = prev.clone();
                item.is_minimized = false;
                item.is_focused = Some(item.pid) == active_pid
                    && self.last_focused_window_id == Some(wid);
                if let Some(t) = &cg_entry.title {
                    item.title = t.clone();
                }
                // Keep its display: these bounds may be mid-animation. The next AX poll corrects it.
                if !monitors.is_empty()
                    && !monitors.iter().any(|m| m.display_id == item.display_id)
                {
                    item.display_id = display_id_for_quartz_rect(cg_entry.bounds, &monitors);
                }
                preserved_windows.push(item);
                return true;
            }

            let should_keep = meta.is_hidden
                || is_window_marked_minimized(wid)
                || (!ax_trusted && !cg_entry.is_onscreen);

            if should_keep {
                let mut item = prev.clone();
                item.is_minimized = true;
                item.is_focused = false;
                if let Some(t) = &cg_entry.title {
                    item.title = t.clone();
                }
                if !cg_entry.is_onscreen && !monitors.is_empty() {
                    // Once off screen, CoreGraphics reports the window's real frame again
                    item.display_id = display_id_for_quartz_rect(cg_entry.bounds, &monitors);
                } else if !monitors.iter().any(|m| m.display_id == item.display_id) {
                    item.display_id = primary_display_id;
                }
                preserved_windows.push(item);
                true
            } else {
                false
            }
        });

        discovered.extend(preserved_windows);

        // Preserve stable taskbar button order so tabs never jump around when clicked!
        let live_ids: HashSet<u32> = discovered.iter().map(|w| w.id).collect();
        self.stable_order.retain(|id| live_ids.contains(id));
        self.last_display_by_win
            .retain(|id, _| live_ids.contains(id));
        self.safe_area_state
            .retain(|id, _| live_ids.contains(id));

        for w in &discovered {
            if !self.stable_order.contains(&w.id) {
                self.stable_order.push(w.id);
            }
        }

        let order_index: HashMap<u32, usize> = self
            .stable_order
            .iter()
            .enumerate()
            .map(|(idx, &id)| (id, idx))
            .collect();

        discovered.sort_by_key(|w| order_index.get(&w.id).copied().unwrap_or(usize::MAX));

        // Update remembered focused window when an external app is active
        if let Some(focused) = discovered.iter().find(|w| w.is_focused) {
            self.last_focused_window_id = Some(focused.id);
        } else if active_pid.is_none() {
            // Our own taskbar/start-menu might briefly be active; keep showing the last external focused window!
            if let Some(last_id) = self.last_focused_window_id {
                if let Some(w) = discovered
                    .iter_mut()
                    .find(|w| w.id == last_id && !w.is_minimized)
                {
                    w.is_focused = true;
                }
            }
        }

        WindowSnapshot {
            windows: discovered,
            running_app_paths,
            frontmost_app_path: self.last_frontmost_app_path.clone(),
            accessibility_trusted: ax_trusted,
            monitors,
            fullscreen_displays,
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn poll_snapshot(&mut self) -> WindowSnapshot {
        WindowSnapshot::default()
    }

    #[cfg(target_os = "macos")]
    fn collect_via_ax(
        &mut self,
        running_apps: &HashMap<i32, RunningAppMeta>,
        cg_by_id: &HashMap<u32, &CgWindowEntry>,
        active_pid: Option<i32>,
        monitors: &[MonitorInfo],
        primary_display_id: u32,
        out: &mut Vec<WindowItem>,
        fullscreen_displays: &mut HashSet<u32>,
    ) {
        use ax_ffi::*;

        let mut regular_pids: Vec<i32> = running_apps
            .values()
            .filter(|a| a.is_regular)
            .map(|a| a.pid)
            .collect();
        regular_pids.sort_unstable();

        let (safe_area_on, safe_bar_height) = safe_area_config();
        let mouse_dragging = safe_area_on && is_left_mouse_button_down();
        let now = std::time::Instant::now();
        if self.was_mouse_down && !mouse_dragging {
            // Mouse just released (end of drag/resize/maximize click): poll fast briefly for instant snap!
            self.fast_poll_until = Some(now + Duration::from_millis(700));
        }
        self.was_mouse_down = mouse_dragging;

        let mut seen_ids: HashSet<u32> = HashSet::new();

        for pid in regular_pids {
            let Some(meta) = running_apps.get(&pid) else {
                continue;
            };

            let app_elem = unsafe { AXUIElementCreateApplication(pid) };
            if app_elem.is_null() {
                continue;
            }
            unsafe { AXUIElementSetMessagingTimeout(app_elem, 0.15) };

            // Determine focused window ID if this is the active app (using cached CFString keys)
            let mut focused_win_id: u32 = 0;
            if Some(pid) == active_pid {
                let mut focused_ref: CFTypeRef = std::ptr::null();
                if unsafe {
                    AXUIElementCopyAttributeValue(app_elem, CF_KEYS.ax_focused_window, &mut focused_ref)
                } == K_AX_ERROR_SUCCESS
                    && !focused_ref.is_null()
                {
                    focused_win_id = unsafe { ax_get_window_id(focused_ref) };
                    unsafe { CFRelease(focused_ref) };
                }

                if focused_win_id == 0 {
                    let mut main_ref: CFTypeRef = std::ptr::null();
                    if unsafe {
                        AXUIElementCopyAttributeValue(app_elem, CF_KEYS.ax_main_window, &mut main_ref)
                    } == K_AX_ERROR_SUCCESS
                        && !main_ref.is_null()
                    {
                        focused_win_id = unsafe { ax_get_window_id(main_ref) };
                        unsafe { CFRelease(main_ref) };
                    }
                }
            }

            let mut windows_ref: CFTypeRef = std::ptr::null();
            let err = unsafe {
                AXUIElementCopyAttributeValue(app_elem, CF_KEYS.ax_windows, &mut windows_ref)
            };

            if err == K_AX_ERROR_SUCCESS && !windows_ref.is_null() {
                let count = unsafe { CFArrayGetCount(windows_ref as CFArrayRef) };
                for idx in 0..count {
                    let win_elem = unsafe {
                        CFArrayGetValueAtIndex(windows_ref as CFArrayRef, idx)
                    } as AXUIElementRef;
                    if win_elem.is_null() {
                        continue;
                    }

                    let role = unsafe { ax_copy_string(win_elem, "AXRole") }.unwrap_or_default();
                    if role != "AXWindow" {
                        continue;
                    }

                    let subrole =
                        unsafe { ax_copy_string(win_elem, "AXSubrole") }.unwrap_or_default();
                    let is_standard = subrole == "AXStandardWindow" || subrole == "AXDialog";
                    if !is_standard && !subrole.is_empty() {
                        continue;
                    }

                    let is_minimized =
                        unsafe { ax_copy_bool(win_elem, "AXMinimized") }.unwrap_or(false);
                    let cg_wid = unsafe { ax_get_window_id(win_elem) };
                    let cg_entry = if cg_wid != 0 {
                        cg_by_id.get(&cg_wid).copied()
                    } else {
                        None
                    };
                    let marked_min = cg_wid != 0 && is_window_marked_minimized(cg_wid);

                    // Filter out windows belonging to other macOS Spaces unless minimized or app hidden
                    if !is_minimized
                        && !marked_min
                        && !meta.is_hidden
                        && cg_wid != 0
                        && cg_entry.is_none()
                    {
                        continue;
                    }

                    // Determine window bounds in Quartz coords
                    let bounds = if let Some(cg) = cg_entry {
                        Some(cg.bounds)
                    } else {
                        ax_window_frame(win_elem)
                    };

                    // Skip tiny popups/tooltips unless minimized
                    if !is_minimized {
                        if let Some(b) = bounds {
                            if b.width < 100.0 || b.height < 60.0 {
                                continue;
                            }
                        }
                    }

                    let raw_title = unsafe { ax_copy_string(win_elem, "AXTitle") }
                        .or_else(|| cg_entry.and_then(|c| c.title.clone()))
                        .unwrap_or_default();
                    let trimmed = raw_title.trim();

                    // Skip untitled auxiliary dialogs
                    if subrole == "AXDialog" && trimmed.is_empty() {
                        continue;
                    }

                    let title = if trimmed.is_empty() {
                        meta.app_name.clone()
                    } else {
                        trimmed.to_string()
                    };

                    let stable_id = if cg_wid != 0 {
                        cg_wid
                    } else {
                        // Synthetic stable ID if _AXUIElementGetWindow returned 0
                        0x8000_0000u32 | (((pid as u32) & 0x00FF_FFFF) << 7) | ((idx as u32) & 0x7F)
                    };

                    if !seen_ids.insert(stable_id) {
                        continue;
                    }

                    // Determine which monitor owns this window!
                    let (display_id, remember) = resolve_window_display(
                        cg_entry.map(|cg| cg.bounds),
                        self.last_display_by_win.get(&stable_id).copied(),
                        || {
                            if cg_entry.is_some() {
                                ax_window_frame(win_elem)
                            } else {
                                bounds
                            }
                        },
                        monitors,
                        primary_display_id,
                    );
                    if remember {
                        self.last_display_by_win.insert(stable_id, display_id);
                    }

                    let mon_opt = monitors.iter().find(|m| m.display_id == display_id);

                    // Skip `AXFullScreen` Mach IPC for windows clearly smaller than full monitor height
                    let might_be_fullscreen = cg_entry.is_some_and(|cg| {
                        mon_opt.is_none_or(|mon| cg.bounds.height >= mon.quartz_frame.height - 80.0)
                    });
                    let is_ax_fullscreen = !is_minimized
                        && !meta.is_hidden
                        && might_be_fullscreen
                        && unsafe { ax_copy_bool(win_elem, "AXFullScreen") }.unwrap_or(false);
                    if is_ax_fullscreen {
                        fullscreen_displays.insert(display_id);
                    }

                    // Reserve bottom MacBar Safe Area using settle-debounce + single-shot clamp.
                    // Fast-path skip extra `AXPosition`/`AXSize` IPC when CGWindowBounds shows
                    // the window sits >20px safely above MacBar and isn't currently being tracked!
                    if safe_area_on
                        && !mouse_dragging
                        && !is_minimized
                        && !is_ax_fullscreen
                        && !meta.is_hidden
                        && subrole == "AXStandardWindow"
                    {
                        if let Some(mon) = mon_opt {
                            let safe_bottom =
                                mon.quartz_frame.y + mon.quartz_frame.height - safe_bar_height;
                            let clearly_safe = !self.safe_area_state.contains_key(&stable_id)
                                && cg_entry.is_some_and(|cg| {
                                    cg.bounds.y + cg.bounds.height <= safe_bottom - 20.0
                                });

                            if !clearly_safe {
                                let fresh_ax_bounds = ax_window_frame(win_elem).or(bounds);
                                if let Some(b) = fresh_ax_bounds {
                                    // If CoreGraphics bounds still lag behind AX bounds (> 3px), macOS is
                                    // mid-animation (e.g. Window -> Fill spring): wait without clamping!
                                    let cg_animating = cg_entry.is_some_and(|cg| {
                                        (cg.bounds.y - b.y).abs() > 3.0
                                            || (cg.bounds.height - b.height).abs() > 3.0
                                            || (cg.bounds.width - b.width).abs() > 3.0
                                    });
                                    if let Some(target_h) = compute_safe_area_clamped_height(
                                        b,
                                        mon.quartz_frame,
                                        safe_bar_height,
                                    ) {
                                        if cg_animating {
                                            if let Some(st) = self.safe_area_state.get_mut(&stable_id) {
                                                st.settled_since = now;
                                            }
                                            self.fast_poll_until =
                                                Some(now + Duration::from_millis(260));
                                        } else {
                                            let mut slot = self.safe_area_state.get(&stable_id).copied();
                                            match decide_safe_area_clamp(&mut slot, b, now) {
                                                SafeAreaDecision::WaitSettle => {
                                                    self.fast_poll_until =
                                                        Some(now + Duration::from_millis(260));
                                                }
                                                SafeAreaDecision::ClampNow => {
                                                    // Briefly disable `AXEnhancedUserInterface` (if active on
                                                    // Chromium/Electron) during the single `AXSize` write so
                                                    // it snaps cleanly in 1 frame without stepped jitter.
                                                    let had_eui = unsafe {
                                                        ax_copy_bool(app_elem, "AXEnhancedUserInterface")
                                                    }
                                                    .unwrap_or(false);
                                                    if had_eui {
                                                        unsafe {
                                                            let _ = ax_set_bool(
                                                                app_elem,
                                                                "AXEnhancedUserInterface",
                                                                false,
                                                            );
                                                        }
                                                    }
                                                    unsafe {
                                                        let _ = ax_set_size(win_elem, b.width, target_h);
                                                    }
                                                    if had_eui {
                                                        unsafe {
                                                            let _ = ax_set_bool(
                                                                app_elem,
                                                                "AXEnhancedUserInterface",
                                                                true,
                                                            );
                                                        }
                                                    }
                                                    self.fast_poll_until =
                                                        Some(now + Duration::from_millis(300));
                                                }
                                                SafeAreaDecision::Cooldown => {}
                                            }
                                            if let Some(updated) = slot {
                                                self.safe_area_state.insert(stable_id, updated);
                                            }
                                        }
                                    } else {
                                        self.safe_area_state.remove(&stable_id);
                                    }
                                }
                            }
                        }
                    }

                    let is_focused = Some(pid) == active_pid
                        && !is_minimized
                        && !meta.is_hidden
                        && ((focused_win_id != 0 && cg_wid == focused_win_id)
                            || (focused_win_id == 0 && idx == 0));

                    out.push(WindowItem {
                        id: stable_id,
                        pid,
                        app_name: meta.app_name.clone(),
                        app_path: meta.app_path.clone(),
                        bundle_id: meta.bundle_id.clone(),
                        title,
                        display_id,
                        is_focused,
                        is_minimized: is_minimized || meta.is_hidden,
                        ax_index: idx as usize,
                    });
                }

                unsafe { CFRelease(windows_ref) };
            }

            unsafe { CFRelease(app_elem) };
        }
    }

    #[cfg(target_os = "macos")]
    fn collect_via_cg_fallback(
        &mut self,
        running_apps: &HashMap<i32, RunningAppMeta>,
        cg_entries: &[&CgWindowEntry],
        active_pid: Option<i32>,
        monitors: &[MonitorInfo],
        primary_display_id: u32,
        out: &mut Vec<WindowItem>,
    ) {
        let mut active_marked = false;
        let mut seen_ids = HashSet::new();

        for entry in cg_entries {
            if entry.layer != 0 || entry.alpha <= 0.01 {
                continue;
            }
            if entry.bounds.width < 120.0 || entry.bounds.height < 80.0 {
                continue;
            }
            let Some(meta) = running_apps.get(&entry.pid) else {
                continue;
            };
            if !meta.is_regular {
                continue;
            }
            if !seen_ids.insert(entry.id) {
                continue;
            }

            let display_id = if monitors.is_empty() {
                primary_display_id
            } else {
                let d = display_id_for_quartz_rect(entry.bounds, monitors);
                self.last_display_by_win.insert(entry.id, d);
                d
            };

            let is_focused = if Some(entry.pid) == active_pid && !active_marked {
                active_marked = true;
                true
            } else {
                false
            };

            let title = entry
                .title
                .clone()
                .unwrap_or_else(|| meta.app_name.clone());

            out.push(WindowItem {
                id: entry.id,
                pid: entry.pid,
                app_name: meta.app_name.clone(),
                app_path: meta.app_path.clone(),
                bundle_id: meta.bundle_id.clone(),
                title,
                display_id,
                is_focused,
                is_minimized: false,
                ax_index: entry.z_order,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Window Actions: Focus, Minimize, Unminimize, Close, Quit
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn find_ax_window(pid: i32, target_id: u32, ax_index: usize) -> Option<ax_ffi::AXUIElementRef> {
    use ax_ffi::*;

    let app_elem = unsafe { AXUIElementCreateApplication(pid) };
    if app_elem.is_null() {
        return None;
    }
    unsafe { AXUIElementSetMessagingTimeout(app_elem, 0.2) };

    let k_windows = cf_str("AXWindows");
    let mut windows_ref: CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(app_elem, k_windows, &mut windows_ref) };
    unsafe {
        CFRelease(k_windows);
        CFRelease(app_elem);
    }

    if err != K_AX_ERROR_SUCCESS || windows_ref.is_null() {
        return None;
    }

    let count = unsafe { CFArrayGetCount(windows_ref as CFArrayRef) };
    let mut matched: AXUIElementRef = std::ptr::null();

    // Primary match: exact CGWindowID
    if target_id & 0x8000_0000 == 0 {
        for i in 0..count {
            let win =
                unsafe { CFArrayGetValueAtIndex(windows_ref as CFArrayRef, i) } as AXUIElementRef;
            if !win.is_null() && unsafe { ax_get_window_id(win) } == target_id {
                matched = unsafe { CFRetain(win) };
                break;
            }
        }
    }

    // Fallback match: index
    if matched.is_null() && (ax_index as isize) < count {
        let win = unsafe { CFArrayGetValueAtIndex(windows_ref as CFArrayRef, ax_index as isize) }
            as AXUIElementRef;
        if !win.is_null() {
            matched = unsafe { CFRetain(win) };
        }
    }

    unsafe { CFRelease(windows_ref) };

    if matched.is_null() {
        None
    } else {
        Some(matched)
    }
}

/// The window's own frame in Quartz coordinates, unaffected by minimize/restore animations.
#[cfg(target_os = "macos")]
fn ax_window_frame(win: ax_ffi::AXUIElementRef) -> Option<ScreenRect> {
    use ax_ffi::*;
    let pt = unsafe { ax_copy_point(win, "AXPosition") }?;
    let sz = unsafe { ax_copy_size(win, "AXSize") }?;
    Some(ScreenRect {
        x: pt.x,
        y: pt.y,
        width: sz.width,
        height: sz.height,
    })
}

#[cfg(target_os = "macos")]
fn try_ax_minimize(win: ax_ffi::AXUIElementRef) -> bool {
    use ax_ffi::*;
    if unsafe { ax_set_bool(win, "AXMinimized", true) } {
        return true;
    }
    // Fallback for apps (e.g. some Electron/custom windows) that require pressing AXMinimizeButton
    let k_min_btn = cf_str("AXMinimizeButton");
    let mut btn_ref: CFTypeRef = std::ptr::null();
    let mut pressed = false;
    if unsafe { AXUIElementCopyAttributeValue(win, k_min_btn, &mut btn_ref) } == K_AX_ERROR_SUCCESS
        && !btn_ref.is_null()
    {
        pressed = unsafe { ax_perform_action(btn_ref, "AXPress") };
        unsafe { CFRelease(btn_ref) };
    }
    unsafe { CFRelease(k_min_btn) };
    pressed
}

#[cfg(target_os = "macos")]
fn notify_watcher_after_action(wake_tx: Option<Sender<()>>) {
    if let Some(tx) = wake_tx {
        let _ = tx.try_send(());
        std::thread::sleep(Duration::from_millis(70));
        let _ = tx.try_send(());
    }
}

/// Focus a specific window (unminimizing if minimized) or minimize it if already active.
/// Pass `wake_tx` so `window-watcher` is woken *after* the OS switch completes (no premature poll race).
#[cfg(target_os = "macos")]
pub fn activate_or_minimize_window(
    item: WindowItem,
    minimize_if_focused: bool,
    wake_tx: Option<Sender<()>>,
) {
    std::thread::spawn(move || {
        objc2::rc::autoreleasepool(|_| {
            use ax_ffi::*;

            let app: Option<Retained<NSRunningApplication>> =
                NSRunningApplication::runningApplicationWithProcessIdentifier(item.pid);

            if minimize_if_focused && item.is_focused && !item.is_minimized {
                mark_window_minimized(item.id);
                let mut minimized = false;
                if is_accessibility_trusted() {
                    if let Some(win) = find_ax_window(item.pid, item.id, item.ax_index) {
                        minimized = try_ax_minimize(win);
                        unsafe { CFRelease(win) };
                    }
                }
                if !minimized {
                    if let Some(app) = app {
                        let _ = app.hide();
                    }
                }
                notify_watcher_after_action(wake_tx);
                return;
            }

            // Bring this specific window to the front!
            // Keep it protected during the unminimize animation so it never flickers or jumps tabs;
            // `poll_snapshot` clears the minimized marker as soon as the window is visible on screen.
            if item.is_minimized {
                mark_window_unminimizing(item.id);
            } else {
                unmark_window_minimized(item.id);
            }
            if let Some(app) = &app {
                let _ = app.unhide();
            }

            // Fast path: when not minimized, activate the app immediately (<1ms) before AX raise
            // so macOS switches focus without waiting for Mach IPC first.
            if !item.is_minimized {
                if let Some(app) = &app {
                    #[allow(deprecated)]
                    let _ = app.activateWithOptions(
                        NSApplicationActivationOptions::ActivateIgnoringOtherApps,
                    );
                }
            }

            let mut handled_via_ax = false;
            if is_accessibility_trusted() {
                if let Some(win) = find_ax_window(item.pid, item.id, item.ax_index) {
                    if item.is_minimized
                        && unsafe { ax_copy_bool(win, "AXMinimized") }.unwrap_or(false)
                    {
                        unsafe { ax_set_bool(win, "AXMinimized", false) };
                    }
                    if item.is_minimized {
                        if let Some(app) = &app {
                            #[allow(deprecated)]
                            let _ = app.activateWithOptions(
                                NSApplicationActivationOptions::ActivateIgnoringOtherApps,
                            );
                        }
                    }
                    unsafe {
                        ax_set_bool(win, "AXMain", true);
                        ax_perform_action(win, "AXRaise");
                        CFRelease(win);
                    }
                    handled_via_ax = true;
                }
            }

            if !handled_via_ax && item.is_minimized {
                if let Some(app) = &app {
                    #[allow(deprecated)]
                    let _ = app.activateWithOptions(
                        NSApplicationActivationOptions::ActivateIgnoringOtherApps,
                    );
                }
                // In fallback mode (no Accessibility), reopening the app bundle via `open` asks macOS
                // to deminiaturize a window that was minimized to the Dock.
                if !is_accessibility_trusted() && !item.app_path.is_empty() {
                    let _ = std::process::Command::new("/usr/bin/open")
                        .arg(&item.app_path)
                        .spawn();
                }
            }

            notify_watcher_after_action(wake_tx);
        });
    });
}

#[cfg(not(target_os = "macos"))]
pub fn activate_or_minimize_window(
    _item: WindowItem,
    _minimize_if_focused: bool,
    _wake_tx: Option<Sender<()>>,
) {
}

/// Explicitly minimize a window.
#[cfg(target_os = "macos")]
pub fn minimize_window(item: WindowItem, wake_tx: Option<Sender<()>>) {
    std::thread::spawn(move || {
        objc2::rc::autoreleasepool(|_| {
            use ax_ffi::*;
            mark_window_minimized(item.id);
            let mut minimized = false;
            if is_accessibility_trusted() {
                if let Some(win) = find_ax_window(item.pid, item.id, item.ax_index) {
                    minimized = try_ax_minimize(win);
                    unsafe { CFRelease(win) };
                }
            }
            if !minimized {
                if let Some(app) =
                    NSRunningApplication::runningApplicationWithProcessIdentifier(item.pid)
                {
                    let _ = app.hide();
                }
            }
            notify_watcher_after_action(wake_tx);
        });
    });
}

#[cfg(not(target_os = "macos"))]
pub fn minimize_window(_item: WindowItem, _wake_tx: Option<Sender<()>>) {}

/// Explicitly close a window via its AX close button.
#[cfg(target_os = "macos")]
pub fn close_window(item: WindowItem, wake_tx: Option<Sender<()>>) {
    std::thread::spawn(move || {
        objc2::rc::autoreleasepool(|_| {
            use ax_ffi::*;
            if !is_accessibility_trusted() {
                return;
            }
            if let Some(win) = find_ax_window(item.pid, item.id, item.ax_index) {
                let k_close = cf_str("AXCloseButton");
                let mut btn_ref: CFTypeRef = std::ptr::null();
                if unsafe { AXUIElementCopyAttributeValue(win, k_close, &mut btn_ref) }
                    == K_AX_ERROR_SUCCESS
                    && !btn_ref.is_null()
                {
                    unsafe {
                        ax_perform_action(btn_ref, "AXPress");
                        CFRelease(btn_ref);
                    }
                }
                unsafe {
                    CFRelease(k_close);
                    CFRelease(win);
                }
            }
            notify_watcher_after_action(wake_tx);
        });
    });
}

#[cfg(not(target_os = "macos"))]
pub fn close_window(_item: WindowItem, _wake_tx: Option<Sender<()>>) {}

/// Gracefully quit an application by PID.
#[cfg(target_os = "macos")]
pub fn quit_app(pid: i32) {
    std::thread::spawn(move || {
        if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
            let _ = app.terminate();
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub fn quit_app(_pid: i32) {}

/// Gracefully quit all running instances matching an app bundle path.
#[cfg(target_os = "macos")]
pub fn quit_app_by_path(app_path: &str) {
    let target = app_path.to_string();
    std::thread::spawn(move || {
        let workspace = NSWorkspace::sharedWorkspace();
        let apps = workspace.runningApplications();
        for app in apps.iter() {
            let path = app
                .bundleURL()
                .and_then(|u| u.path())
                .map(|s| s.to_string())
                .unwrap_or_default();
            if path == target {
                let _ = app.terminate();
            }
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub fn quit_app_by_path(_app_path: &str) {}

/// Register instant NSWorkspace observers so app switching, launches, and Space changes
/// wake the background window tracker immediately (~1 frame latency).
#[cfg(target_os = "macos")]
pub fn install_workspace_observers(wake_tx: Sender<()>) {
    let workspace = NSWorkspace::sharedWorkspace();
    let center = workspace.notificationCenter();

    let names = unsafe {
        [
            NSWorkspaceDidActivateApplicationNotification,
            NSWorkspaceDidLaunchApplicationNotification,
            NSWorkspaceDidTerminateApplicationNotification,
            NSWorkspaceDidHideApplicationNotification,
            NSWorkspaceDidUnhideApplicationNotification,
            NSWorkspaceActiveSpaceDidChangeNotification,
        ]
    };

    for (idx, name) in names.into_iter().enumerate() {
        let tx = wake_tx.clone();
        let is_space_change = idx == 5;
        let block = RcBlock::new(move |_notif: std::ptr::NonNull<NSNotification>| {
            if is_space_change {
                SPACE_CHANGED_FLAG.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            let _ = tx.try_send(());
        });
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
        };
        std::mem::forget(observer);
    }
}

#[cfg(not(target_os = "macos"))]
pub fn install_workspace_observers(_wake_tx: Sender<()>) {}

/// Spawn the background window polling/event loop.
/// Only emits a new `WindowSnapshot` when something actually changed (zero wasted redraws!).
pub fn spawn_window_watcher(
    wake_rx: Receiver<()>,
    snapshot_tx: Sender<WindowSnapshot>,
    icon_cache: std::sync::Arc<crate::macos::icons::IconCache>,
) {
    std::thread::Builder::new()
        .name("window-watcher".into())
        .spawn(move || {
            let mut tracker = WindowTracker::new();
            let mut last_snapshot: Option<WindowSnapshot> = None;

            loop {
                #[cfg(target_os = "macos")]
                let snap = objc2::rc::autoreleasepool(|_| tracker.poll_snapshot());
                #[cfg(not(target_os = "macos"))]
                let snap = tracker.poll_snapshot();

                // Eagerly preload icons for any newly seen running/open apps on this background thread
                let mut paths_to_load: Vec<String> = Vec::new();
                for w in &snap.windows {
                    if !w.app_path.is_empty() && !icon_cache.contains(&w.app_path) {
                        paths_to_load.push(w.app_path.clone());
                    }
                }
                for p in &snap.running_app_paths {
                    if !icon_cache.contains(p) {
                        paths_to_load.push(p.clone());
                    }
                }
                let loaded_icons = icon_cache.preload_batch(&paths_to_load);

                let changed = last_snapshot.as_ref() != Some(&snap) || loaded_icons > 0;
                if changed {
                    last_snapshot = Some(snap.clone());
                    if snapshot_tx.send(snap).is_err() {
                        break;
                    }
                }

                // Wait for instant NSWorkspace / AXObserver notification or adaptive sync tick
                let _ = wake_rx.recv_timeout(tracker.desired_poll_interval());
                // Drain burst notifications cleanly
                while wake_rx.try_recv().is_ok() {}
            }
        })
        .expect("failed to spawn window-watcher thread");
}

/// Dedicated background AXObserver thread watching the frontmost application's window
/// resize / move / create events so Safe Area settle-debounce & fullscreen hiding react fast!
#[cfg(target_os = "macos")]
pub fn spawn_ax_resize_observer(wake_tx: Sender<()>) {
    use ax_ffi::*;

    unsafe extern "C" fn ax_cb(
        _observer: AXObserverRef,
        _element: AXUIElementRef,
        _notification: CFStringRef,
        refcon: *mut c_void,
    ) {
        // Wake `window-watcher` into fast-poll mode so Safe Area waits ~90ms for animations to
        // settle and issues ONE clean resize (instead of fighting intermediate animation frames).
        AX_EVENT_FLAG.store(true, std::sync::atomic::Ordering::SeqCst);
        if !refcon.is_null() {
            let tx = unsafe { &*(refcon as *const Sender<()>) };
            let _ = tx.try_send(());
        }
    }

    std::thread::Builder::new()
        .name("ax-resize-observer".into())
        .spawn(move || {
            let tx_ptr = Box::into_raw(Box::new(wake_tx)) as *mut c_void;
            let mut attached_pid: i32 = -1;
            let mut observer: AXObserverRef = std::ptr::null_mut();
            let mut app_elem: AXUIElementRef = std::ptr::null();
            let mut source: CFRunLoopSourceRef = std::ptr::null_mut();

            let k_resized = cf_str("AXWindowResized");
            let k_moved = cf_str("AXWindowMoved");
            let k_created = cf_str("AXWindowCreated");
            let k_focused = cf_str("AXFocusedWindowChanged");
            let k_mini = cf_str("AXWindowMiniaturized");
            let k_demini = cf_str("AXWindowDeminiaturized");
            let k_title = cf_str("AXTitleChanged");
            let my_pid = std::process::id() as i32;

            loop {
                if !is_accessibility_trusted() {
                    if !observer.is_null() {
                        unsafe {
                            let rl = CFRunLoopGetCurrent();
                            if !source.is_null() {
                                CFRunLoopRemoveSource(rl, source, kCFRunLoopDefaultMode);
                                source = std::ptr::null_mut();
                            }
                            CFRelease(observer as CFTypeRef);
                            observer = std::ptr::null_mut();
                            if !app_elem.is_null() {
                                CFRelease(app_elem);
                                app_elem = std::ptr::null();
                            }
                        }
                        attached_pid = -1;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }

                // Check frontmost external app PID inside an autoreleasepool so ObjC objects never leak
                let front_pid = objc2::rc::autoreleasepool(|_| {
                    NSWorkspace::sharedWorkspace()
                        .frontmostApplication()
                        .map(|a| a.processIdentifier())
                        .filter(|&p| p > 0 && p != my_pid)
                        .unwrap_or(-1)
                });

                if front_pid != attached_pid {
                    // Detach previous observer
                    if !observer.is_null() {
                        unsafe {
                            let rl = CFRunLoopGetCurrent();
                            if !source.is_null() {
                                CFRunLoopRemoveSource(rl, source, kCFRunLoopDefaultMode);
                                source = std::ptr::null_mut();
                            }
                            CFRelease(observer as CFTypeRef);
                            observer = std::ptr::null_mut();
                            if !app_elem.is_null() {
                                CFRelease(app_elem);
                                app_elem = std::ptr::null();
                            }
                        }
                        attached_pid = -1;
                    }

                    if front_pid > 0 {
                        let mut new_obs: AXObserverRef = std::ptr::null_mut();
                        if unsafe { AXObserverCreate(front_pid, ax_cb, &mut new_obs) }
                            == K_AX_ERROR_SUCCESS
                            && !new_obs.is_null()
                        {
                            let new_app = unsafe { AXUIElementCreateApplication(front_pid) };
                            if !new_app.is_null() {
                                unsafe {
                                    AXObserverAddNotification(new_obs, new_app, k_resized, tx_ptr);
                                    AXObserverAddNotification(new_obs, new_app, k_moved, tx_ptr);
                                    AXObserverAddNotification(new_obs, new_app, k_created, tx_ptr);
                                    AXObserverAddNotification(new_obs, new_app, k_focused, tx_ptr);
                                    AXObserverAddNotification(new_obs, new_app, k_mini, tx_ptr);
                                    AXObserverAddNotification(new_obs, new_app, k_demini, tx_ptr);
                                    AXObserverAddNotification(new_obs, new_app, k_title, tx_ptr);
                                    let src = AXObserverGetRunLoopSource(new_obs);
                                    if !src.is_null() {
                                        let rl = CFRunLoopGetCurrent();
                                        CFRunLoopAddSource(rl, src, kCFRunLoopDefaultMode);
                                        source = src;
                                    }
                                }
                                observer = new_obs;
                                app_elem = new_app;
                                attached_pid = front_pid;
                            } else {
                                unsafe { CFRelease(new_obs as CFTypeRef) };
                            }
                        }
                    }
                }

                // Pump CFRunLoop in `kCFRunLoopDefaultMode` (NEVER `kCFRunLoopCommonModes`, which is
                // a pseudo-mode that makes `CFRunLoopRunInMode` return immediately and spin 100% CPU!).
                // Also sleep cleanly whenever no observer source is attached or the runloop exits early.
                if source.is_null() {
                    std::thread::sleep(Duration::from_millis(250));
                } else {
                    let started = std::time::Instant::now();
                    let status = unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.25, false) };
                    if status == K_CF_RUN_LOOP_RUN_FINISHED
                        || started.elapsed() < Duration::from_millis(20)
                    {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            }
        })
        .expect("failed to spawn ax-resize-observer thread");
}

#[cfg(not(target_os = "macos"))]
pub fn spawn_ax_resize_observer(_wake_tx: Sender<()>) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    /// Display 1 (primary, holds the Dock) with display 2 to its right.
    fn two_displays() -> Vec<MonitorInfo> {
        [
            (1, true, rect(0.0, 0.0, 1440.0, 900.0)),
            (2, false, rect(1440.0, 0.0, 1920.0, 1080.0)),
        ]
        .into_iter()
        .map(|(display_id, is_primary, frame)| MonitorInfo {
            display_id,
            is_primary,
            quartz_frame: frame,
            cocoa_frame: frame,
        })
        .collect()
    }

    #[test]
    fn minimizing_on_second_display_keeps_its_tab_there() {
        let mons = two_displays();
        let real = rect(2200.0, 403.0, 400.0, 272.0);
        // Bounds CoreGraphics reports while the window flies into (and back out of) the Dock
        for flying in [
            rect(1722.0, 413.0, 401.0, 275.0),
            rect(1064.0, 517.0, 401.0, 229.0),
            rect(228.0, 751.0, 401.0, 79.0),
            rect(-41.0, 812.0, 29.0, 24.0),
        ] {
            assert_eq!(
                resolve_window_display(Some(flying), Some(2), || Some(real), &mons, 1),
                (2, true)
            );
            // First seen mid-animation, and Accessibility briefly not answering
            assert_eq!(
                resolve_window_display(Some(flying), None, || Some(real), &mons, 1),
                (2, true)
            );
            assert_eq!(
                resolve_window_display(Some(flying), Some(2), || None, &mons, 1),
                (2, true)
            );
        }
        // Fully minimized: no on-screen bounds left
        assert_eq!(
            resolve_window_display(None, Some(2), || Some(real), &mons, 1),
            (2, true)
        );
    }

    #[test]
    fn moving_a_window_to_another_display_moves_its_tab() {
        let mons = two_displays();
        let moved = rect(300.0, 200.0, 400.0, 272.0);
        assert_eq!(
            resolve_window_display(Some(moved), Some(2), || Some(moved), &mons, 1),
            (1, true)
        );
    }

    #[test]
    fn minimized_window_returns_when_its_display_reconnects() {
        let mons = two_displays();
        let real = rect(2200.0, 403.0, 400.0, 272.0);
        // Display 2 unplugged: shown on the primary display without forgetting display 2
        assert_eq!(
            resolve_window_display(None, Some(2), || Some(real), &mons[..1], 1),
            (1, false)
        );
        assert_eq!(
            resolve_window_display(None, Some(2), || Some(real), &mons, 1),
            (2, true)
        );
    }

    #[test]
    fn clamps_maximized_window_above_taskbar() {
        let mon = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        };
        // Window maximized under macOS menu bar (y=25, h=875 -> bottom=900, overlapping 46px taskbar)
        let win = ScreenRect {
            x: 0.0,
            y: 25.0,
            width: 1440.0,
            height: 875.0,
        };
        assert_eq!(compute_safe_area_clamped_height(win, mon, 46.0), Some(829.0));
    }

    #[test]
    fn leaves_native_fullscreen_and_safe_windows_untouched() {
        let mon = ScreenRect {
            x: 1440.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        // Native macOS fullscreen Space window (covers entire display from y=0)
        let fs = ScreenRect {
            x: 1440.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        assert_eq!(compute_safe_area_clamped_height(fs, mon, 46.0), None);

        // Already resting cleanly above the taskbar (y=25 + h=1009 = 1034 == 1080 - 46)
        let ok = ScreenRect {
            x: 1440.0,
            y: 25.0,
            width: 1920.0,
            height: 1009.0,
        };
        assert_eq!(compute_safe_area_clamped_height(ok, mon, 46.0), None);
    }

    #[test]
    fn detects_fullscreen_video_vs_maximized_window() {
        let mon = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        };
        let fullscreen_video = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        };
        let regular_maximized = ScreenRect {
            x: 0.0,
            y: 25.0,
            width: 1440.0,
            height: 875.0,
        };
        assert!(is_fullscreen_window_on_monitor(fullscreen_video, mon));
        assert!(!is_fullscreen_window_on_monitor(regular_maximized, mon));
    }

    #[test]
    fn safe_area_debounces_animation_and_clamps_once() {
        let mut st = None;
        let t0 = std::time::Instant::now();
        let mid_anim = ScreenRect {
            x: 0.0,
            y: 50.0,
            width: 1440.0,
            height: 850.0,
        };
        let final_max = ScreenRect {
            x: 0.0,
            y: 25.0,
            width: 1440.0,
            height: 875.0,
        };

        // Mid-animation frame -> wait for settle
        assert_eq!(
            decide_safe_area_clamp(&mut st, mid_anim, t0),
            SafeAreaDecision::WaitSettle
        );
        // Bounds still changing 40ms later -> reset settle timer, don't fight animation
        assert_eq!(
            decide_safe_area_clamp(&mut st, final_max, t0 + Duration::from_millis(40)),
            SafeAreaDecision::WaitSettle
        );
        // 100ms into final bounds (< 160ms settle) -> still wait
        assert_eq!(
            decide_safe_area_clamp(&mut st, final_max, t0 + Duration::from_millis(140)),
            SafeAreaDecision::WaitSettle
        );
        // 170ms settled (>= 160ms) -> issue ONE clean clamp
        assert_eq!(
            decide_safe_area_clamp(&mut st, final_max, t0 + Duration::from_millis(210)),
            SafeAreaDecision::ClampNow
        );
        // Even if Electron steps through intermediate heights (860, 845) right after our clamp,
        // unconditional 550ms cooldown MUST hold (zero 4-5x flicker!).
        let mid_step_1 = ScreenRect {
            x: 0.0,
            y: 25.0,
            width: 1440.0,
            height: 860.0,
        };
        let mid_step_2 = ScreenRect {
            x: 0.0,
            y: 25.0,
            width: 1440.0,
            height: 845.0,
        };
        assert_eq!(
            decide_safe_area_clamp(&mut st, mid_step_1, t0 + Duration::from_millis(290)),
            SafeAreaDecision::Cooldown
        );
        assert_eq!(
            decide_safe_area_clamp(&mut st, mid_step_2, t0 + Duration::from_millis(450)),
            SafeAreaDecision::Cooldown
        );
    }
}
