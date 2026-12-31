use crate::config::StartHotkey;
use crate::macos::window_level::MonitorInfo;
use crossbeam_channel::Sender;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Events emitted by the global hotkey / recorder subsystem back to the UI thread.
#[derive(Debug, Clone)]
pub enum HotkeyEvent {
    ToggleStart,
    Recorded(StartHotkey),
    RecordingCancelled,
    StatusChanged,
}

/// Shared live hotkey configuration, recorder flag, & diagnostic state observable by Settings UI.
pub struct HotkeySharedState {
    hotkey: Mutex<StartHotkey>,
    recording: AtomicBool,
    diagnostics_active: AtomicBool,
    tap_active: AtomicBool,
    carbon_active: AtomicBool,
    last_key_seen: Mutex<Option<String>>,
    last_trigger: Mutex<Option<Instant>>,
}

impl HotkeySharedState {
    pub fn new(hotkey: StartHotkey) -> Arc<Self> {
        Arc::new(Self {
            hotkey: Mutex::new(hotkey),
            recording: AtomicBool::new(false),
            diagnostics_active: AtomicBool::new(false),
            tap_active: AtomicBool::new(false),
            carbon_active: AtomicBool::new(false),
            last_key_seen: Mutex::new(None),
            last_trigger: Mutex::new(None),
        })
    }

    pub fn hotkey(&self) -> StartHotkey {
        self.hotkey.lock().clone()
    }

    pub fn set_hotkey(&self, hk: StartHotkey) {
        *self.hotkey.lock() = hk;
    }

    pub fn is_recording(&self) -> bool {
        self.recording.load(Ordering::SeqCst)
    }

    pub fn set_recording(&self, active: bool) {
        self.recording.store(active, Ordering::SeqCst);
    }

    pub fn set_diagnostics_active(&self, active: bool) {
        self.diagnostics_active.store(active, Ordering::Relaxed);
    }

    #[cfg(target_os = "macos")]
    fn is_diagnostics_active(&self) -> bool {
        self.diagnostics_active.load(Ordering::Relaxed)
    }

    /// Zero-allocation check for configured `KeyCombo` hotkey on the hot CGEventTap path.
    #[cfg(target_os = "macos")]
    fn matches_key_combo(&self, kc: i64, cmd: bool, opt: bool, ctrl: bool, shift: bool) -> bool {
        let guard = self.hotkey.lock();
        matches!(
            &*guard,
            StartHotkey::KeyCombo {
                keycode,
                cmd: c,
                opt: o,
                ctrl: ct,
                shift: s,
                ..
            } if *keycode == kc && *c == cmd && *o == opt && *ct == ctrl && *s == shift
        )
    }

    /// Zero-allocation read of configured `ModifierTap` target on the hot CGEventTap path.
    #[cfg(target_os = "macos")]
    fn modifier_tap_target(&self) -> Option<(&'static str, Option<i64>)> {
        let guard = self.hotkey.lock();
        if let StartHotkey::ModifierTap {
            modifier, keycode, ..
        } = &*guard
        {
            let m: &'static str = match modifier.as_str() {
                "command" => "command",
                "option" => "option",
                "control" => "control",
                "shift" => "shift",
                "fn" => "fn",
                _ => return None,
            };
            Some((m, *keycode))
        } else {
            None
        }
    }

    pub fn is_tap_active(&self) -> bool {
        self.tap_active.load(Ordering::Relaxed)
    }

    pub fn is_carbon_active(&self) -> bool {
        self.carbon_active.load(Ordering::Relaxed)
    }

    pub fn last_key_seen(&self) -> Option<String> {
        self.last_key_seen.lock().clone()
    }

    fn record_last_key(&self, label: String) {
        *self.last_key_seen.lock() = Some(label);
    }

    /// Deduplicates rapid double-triggers (e.g. when both Carbon Ctrl+Esc and CGEventTap see Ctrl+Esc).
    fn should_fire_trigger(&self) -> bool {
        let now = Instant::now();
        let mut guard = self.last_trigger.lock();
        if let Some(prev) = *guard {
            if now.saturating_duration_since(prev) < Duration::from_millis(200) {
                return false;
            }
        }
        *guard = Some(now);
        true
    }
}

/// Open macOS System Settings -> Privacy & Security -> Input Monitoring.
#[cfg(target_os = "macos")]
pub fn open_input_monitoring_settings() {
    let _ = std::process::Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent")
        .spawn();
}

#[cfg(not(target_os = "macos"))]
pub fn open_input_monitoring_settings() {}

/// Human-readable label for a macOS virtual keycode (covers letters, numbers, F1-F20,
/// special keys, and external keyboard keys).
pub fn keycode_name(kc: i64) -> String {
    let s = match kc {
        0 => "A",
        1 => "S",
        2 => "D",
        3 => "F",
        4 => "H",
        5 => "G",
        6 => "Z",
        7 => "X",
        8 => "C",
        9 => "V",
        11 => "B",
        12 => "Q",
        13 => "W",
        14 => "E",
        15 => "R",
        16 => "Y",
        17 => "T",
        18 => "1",
        19 => "2",
        20 => "3",
        21 => "4",
        22 => "6",
        23 => "5",
        24 => "=",
        25 => "9",
        26 => "7",
        27 => "-",
        28 => "8",
        29 => "0",
        30 => "]",
        31 => "O",
        32 => "U",
        33 => "[",
        34 => "I",
        35 => "P",
        36 => "Return",
        37 => "L",
        38 => "J",
        39 => "'",
        40 => "K",
        41 => ";",
        42 => "\\",
        43 => ",",
        44 => "/",
        45 => "N",
        46 => "M",
        47 => ".",
        48 => "Tab",
        49 => "Space",
        50 => "`",
        51 => "Delete",
        53 => "Esc",
        54 => "Right ⌘",
        55 => "Left ⌘",
        56 => "Left ⇧",
        57 => "Caps Lock",
        58 => "Left ⌥",
        59 => "Left ⌃",
        60 => "Right ⇧",
        61 => "Right ⌥",
        62 => "Right ⌃",
        63 => "Fn / Globe",
        64 => "F17",
        79 => "F18",
        80 => "F19",
        90 => "F20",
        96 => "F5",
        97 => "F6",
        98 => "F7",
        99 => "F3",
        100 => "F8",
        101 => "F9",
        103 => "F11",
        105 => "F13",
        106 => "F16",
        107 => "F14",
        109 => "F10",
        111 => "F12",
        113 => "F15",
        114 => "Help / Insert",
        115 => "Home",
        116 => "Page Up",
        117 => "Fwd Delete",
        118 => "F4",
        119 => "End",
        120 => "F2",
        121 => "Page Down",
        122 => "F1",
        123 => "Left",
        124 => "Right",
        125 => "Down",
        126 => "Up",
        130 => "Mission Control",
        131 => "Launchpad",
        160 => "Mission Control",
        _ => return format!("Key #{}", kc),
    };
    s.to_string()
}

pub fn format_modifier_tap_label(modifier: &str, keycode: Option<i64>) -> String {
    let base = match (modifier, keycode) {
        ("command", Some(55)) => "Left Win / ⌘".to_string(),
        ("command", Some(54)) => "Right Win / ⌘".to_string(),
        ("command", _) => "Win / ⌘".to_string(),
        ("option", Some(58)) => "Left Alt / ⌥".to_string(),
        ("option", Some(61)) => "Right Alt / ⌥".to_string(),
        ("option", _) => "Alt / ⌥".to_string(),
        ("control", Some(59)) => "Left Ctrl / ⌃".to_string(),
        ("control", Some(62)) => "Right Ctrl / ⌃".to_string(),
        ("control", _) => "Ctrl / ⌃".to_string(),
        ("shift", Some(56)) => "Left Shift / ⇧".to_string(),
        ("shift", Some(60)) => "Right Shift / ⇧".to_string(),
        ("shift", _) => "Shift / ⇧".to_string(),
        ("fn", _) => "Fn / Globe".to_string(),
        (other, _) => other.to_string(),
    };
    if let Some(kc) = keycode {
        format!("{} (code {})", base, kc)
    } else {
        base
    }
}

pub fn format_key_combo_label(keycode: i64, cmd: bool, opt: bool, ctrl: bool, shift: bool) -> String {
    let mut parts = Vec::new();
    if ctrl {
        parts.push("⌃".to_string());
    }
    if opt {
        parts.push("⌥".to_string());
    }
    if shift {
        parts.push("⇧".to_string());
    }
    if cmd {
        parts.push("⌘".to_string());
    }
    parts.push(keycode_name(keycode));
    parts.join(" + ")
}

#[cfg(target_os = "macos")]
mod tap_ffi {
    use core::ffi::c_void;

    pub type CFMachPortRef = *mut c_void;
    pub type CFRunLoopSourceRef = *mut c_void;
    pub type CFRunLoopRef = *mut c_void;
    pub type CFStringRef = *const c_void;
    pub type CGEventTapProxy = *mut c_void;
    pub type CGEventRef = *mut c_void;
    pub type CGEventMask = u64;

    pub const K_CG_SESSION_EVENT_TAP: u32 = 1;
    pub const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
    pub const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0x0000_0000;
    pub const K_CG_EVENT_TAP_OPTION_LISTEN_ONLY: u32 = 0x0000_0001;

    pub const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
    pub const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
    pub const K_CG_EVENT_KEY_DOWN: u32 = 10;
    pub const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
    pub const K_CG_EVENT_SCROLL_WHEEL: u32 = 22;
    pub const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
    pub const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
    pub const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

    pub const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;

    pub const K_CG_EVENT_SOURCE_STATE_HID_SYSTEM: i32 = 1;

    pub const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
    pub const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
    pub const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
    pub const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;
    pub const K_CG_EVENT_FLAG_MASK_SECONDARY_FN: u64 = 0x0080_0000;

    pub const K_VK_ESCAPE: i64 = 53;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct RawCGPoint {
        pub x: f64,
        pub y: f64,
    }

    pub type CGEventTapCallBack = unsafe extern "C" fn(
        proxy: CGEventTapProxy,
        event_type: u32,
        event: CGEventRef,
        user_info: *mut c_void,
    ) -> CGEventRef;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        pub fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: CGEventMask,
            callback: CGEventTapCallBack,
            user_info: *mut c_void,
        ) -> CFMachPortRef;
        pub fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
        pub fn CGEventGetFlags(event: CGEventRef) -> u64;
        pub fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
        pub fn CGEventCreate(source: *const c_void) -> CGEventRef;
        pub fn CGEventGetLocation(event: CGEventRef) -> RawCGPoint;
        pub fn CGEventSourceCounterForEventType(state_id: i32, event_type: u32) -> u32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        pub static kCFRunLoopCommonModes: CFStringRef;
        pub fn CFMachPortCreateRunLoopSource(
            allocator: *const c_void,
            port: CFMachPortRef,
            order: isize,
        ) -> CFRunLoopSourceRef;
        pub fn CFMachPortInvalidate(port: CFMachPortRef);
        pub fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        pub fn CFRunLoopAddSource(
            rl: CFRunLoopRef,
            source: CFRunLoopSourceRef,
            mode: CFStringRef,
        );
        pub fn CFRunLoopRun();
        pub fn CFRelease(cf: *const c_void);
    }

    // Carbon HIToolbox global hotkey API (works with ZERO Accessibility / Input Monitoring perms!)
    pub type EventTargetRef = *mut c_void;
    pub type EventHandlerCallRef = *mut c_void;
    pub type EventRef = *mut c_void;
    pub type EventHandlerRef = *mut c_void;
    pub type EventHotKeyRef = *mut c_void;
    pub type OSStatus = i32;

    pub const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
    pub const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
    pub const CARBON_CONTROL_KEY: u32 = 1 << 12; // controlKeyBit = 12
    pub const CARBON_VK_ESCAPE: u32 = 0x35;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct EventTypeSpec {
        pub event_class: u32,
        pub event_kind: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct EventHotKeyID {
        pub signature: u32,
        pub id: u32,
    }

    pub type EventHandlerProcPtr = unsafe extern "C" fn(
        in_handler_call_ref: EventHandlerCallRef,
        in_event: EventRef,
        in_user_data: *mut c_void,
    ) -> OSStatus;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        pub fn GetApplicationEventTarget() -> EventTargetRef;
        pub fn InstallEventHandler(
            in_target: EventTargetRef,
            in_handler: EventHandlerProcPtr,
            in_num_types: u32,
            in_list: *const EventTypeSpec,
            in_user_data: *mut c_void,
            out_ref: *mut EventHandlerRef,
        ) -> OSStatus;
        pub fn RegisterEventHotKey(
            in_hot_key_code: u32,
            in_hot_key_modifiers: u32,
            in_hot_key_id: EventHotKeyID,
            in_target: EventTargetRef,
            in_options: u32,
            out_ref: *mut EventHotKeyRef,
        ) -> OSStatus;
    }
}

/// Register the classic Windows / macOS Taskbar `Control + Escape` global shortcut via Carbon
/// HIToolbox. Works globally across all apps with ZERO Accessibility or Input Monitoring required.
#[cfg(target_os = "macos")]
pub fn install_carbon_ctrl_esc_hotkey(
    shared: Arc<HotkeySharedState>,
    event_tx: Sender<HotkeyEvent>,
) {
    use tap_ffi::*;

    struct CarbonCtx {
        shared: Arc<HotkeySharedState>,
        event_tx: Sender<HotkeyEvent>,
    }

    unsafe extern "C" fn carbon_handler(
        _call_ref: EventHandlerCallRef,
        _event: EventRef,
        user_data: *mut core::ffi::c_void,
    ) -> OSStatus {
        if !user_data.is_null() {
            let ctx = unsafe { &*(user_data as *const CarbonCtx) };
            ctx.shared.record_last_key("⌃ + Esc".to_string());
            if ctx.shared.is_recording() {
                ctx.shared.set_recording(false);
                let hk = StartHotkey::KeyCombo {
                    keycode: K_VK_ESCAPE,
                    cmd: false,
                    opt: false,
                    ctrl: true,
                    shift: false,
                    label: "⌃ + Esc".to_string(),
                };
                ctx.shared.set_hotkey(hk.clone());
                let _ = ctx.event_tx.try_send(HotkeyEvent::Recorded(hk));
                return 0;
            }
            if ctx.shared.should_fire_trigger() {
                let _ = ctx.event_tx.try_send(HotkeyEvent::ToggleStart);
            }
        }
        0
    }

    let ctx_ptr = Box::into_raw(Box::new(CarbonCtx {
        shared: shared.clone(),
        event_tx,
    })) as *mut core::ffi::c_void;

    unsafe {
        let target = GetApplicationEventTarget();
        let spec = EventTypeSpec {
            event_class: K_EVENT_CLASS_KEYBOARD,
            event_kind: K_EVENT_HOT_KEY_PRESSED,
        };
        let mut handler_ref: EventHandlerRef = std::ptr::null_mut();
        let status1 = InstallEventHandler(
            target,
            carbon_handler,
            1,
            &spec,
            ctx_ptr,
            &mut handler_ref,
        );

        let hk_id = EventHotKeyID {
            signature: u32::from_be_bytes(*b"TSKB"),
            id: 1,
        };
        let mut hk_ref: EventHotKeyRef = std::ptr::null_mut();
        let status2 = RegisterEventHotKey(
            CARBON_VK_ESCAPE,
            CARBON_CONTROL_KEY,
            hk_id,
            target,
            0,
            &mut hk_ref,
        );

        if status1 == 0 && status2 == 0 {
            shared.carbon_active.store(true, Ordering::Relaxed);
            log::info!("Registered global Ctrl+Esc Start Menu hotkey (Carbon)");
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn install_carbon_ctrl_esc_hotkey(
    _shared: Arc<HotkeySharedState>,
    _event_tx: Sender<HotkeyEvent>,
) {
}

/// Returns the `CGDirectDisplayID` currently containing the mouse cursor (Quartz global coordinates).
#[cfg(target_os = "macos")]
pub fn display_id_at_mouse_cursor(monitors: &[MonitorInfo]) -> u32 {
    if monitors.is_empty() {
        return 0;
    }

    let loc = unsafe {
        let ev = tap_ffi::CGEventCreate(std::ptr::null());
        if ev.is_null() {
            return monitors
                .iter()
                .find(|m| m.is_primary)
                .unwrap_or(&monitors[0])
                .display_id;
        }
        let pt = tap_ffi::CGEventGetLocation(ev);
        tap_ffi::CFRelease(ev as *const core::ffi::c_void);
        pt
    };

    for m in monitors {
        if m.quartz_frame.contains_point(loc.x, loc.y) {
            return m.display_id;
        }
    }

    monitors
        .iter()
        .find(|m| m.is_primary)
        .unwrap_or(&monitors[0])
        .display_id
}

#[cfg(not(target_os = "macos"))]
pub fn display_id_at_mouse_cursor(monitors: &[MonitorInfo]) -> u32 {
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
        .map(|m| m.display_id)
        .unwrap_or(0)
}

/// Pure state machine for detecting a clean solo modifier key tap (Command/Win, Option/Alt, Control, Shift, or Fn).
#[derive(Debug, Default)]
pub struct WinKeyTapDetector {
    down_at: Option<Instant>,
    down_keycode: Option<i64>,
    /// Hardware key/click counter at the moment the modifier went down.
    presses_at_down: u32,
    interrupted: bool,
}

impl WinKeyTapDetector {
    const MAX_TAP_DURATION: Duration = Duration::from_millis(500);

    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.down_at = None;
        self.down_keycode = None;
        self.interrupted = false;
    }

    pub fn on_other_activity(&mut self) {
        if self.down_at.is_some() {
            self.interrupted = true;
        }
    }

    /// Returns `true` if a clean solo press→release of the configured modifier just completed.
    ///
    /// `hw_presses` is the running hardware key/click counter (see `hardware_press_count`). It
    /// catches shortcuts whose key never reaches our tap because another app claimed it first,
    /// e.g. a clipboard manager's Win+V.
    pub fn on_modifier_flags(
        &mut self,
        target_pressed: bool,
        other_modifiers_pressed: bool,
        event_keycode: i64,
        expected_keycode: Option<i64>,
        hw_presses: u32,
        now: Instant,
    ) -> bool {
        let keycode_ok = match expected_keycode {
            Some(exp) if exp > 0 && event_keycode > 0 => event_keycode == exp,
            _ => true,
        };

        if target_pressed {
            if other_modifiers_pressed || !keycode_ok {
                self.interrupted = true;
            } else if self.down_at.is_none() {
                self.down_at = Some(now);
                self.down_keycode = Some(event_keycode);
                self.presses_at_down = hw_presses;
                self.interrupted = false;
            } else if self.down_keycode != Some(event_keycode) && event_keycode > 0 {
                // Both left and right sides pressed simultaneously
                self.interrupted = true;
            }
            false
        } else {
            let Some(down_at) = self.down_at.take() else {
                return false;
            };
            self.down_keycode = None;
            let was_interrupted = self.interrupted;
            self.interrupted = false;

            !was_interrupted
                && hw_presses == self.presses_at_down
                && keycode_ok
                && !other_modifiers_pressed
                && now.saturating_duration_since(down_at) <= Self::MAX_TAP_DURATION
        }
    }
}

/// Total key and mouse-button presses reported by the hardware since login. Unlike an event tap,
/// this still counts presses consumed by other apps' global hotkeys or event taps, or hidden by
/// secure input. Needs no permissions.
#[cfg(target_os = "macos")]
fn hardware_press_count() -> u32 {
    use tap_ffi::*;
    [
        K_CG_EVENT_KEY_DOWN,
        K_CG_EVENT_LEFT_MOUSE_DOWN,
        K_CG_EVENT_RIGHT_MOUSE_DOWN,
        K_CG_EVENT_OTHER_MOUSE_DOWN,
    ]
    .into_iter()
    .map(|ty| unsafe { CGEventSourceCounterForEventType(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM, ty) })
    .fold(0, u32::wrapping_add)
}

#[cfg(target_os = "macos")]
struct TapContext {
    tap: tap_ffi::CFMachPortRef,
    shared: Arc<HotkeySharedState>,
    event_tx: Sender<HotkeyEvent>,
    detector: WinKeyTapDetector,
    recording_mod_down: Option<(String, i64)>,
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn dummy_probe_callback(
    _proxy: tap_ffi::CGEventTapProxy,
    _event_type: u32,
    event: tap_ffi::CGEventRef,
    _user_info: *mut core::ffi::c_void,
) -> tap_ffi::CGEventRef {
    event
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn event_tap_callback(
    _proxy: tap_ffi::CGEventTapProxy,
    event_type: u32,
    event: tap_ffi::CGEventRef,
    user_info: *mut core::ffi::c_void,
) -> tap_ffi::CGEventRef {
    use tap_ffi::*;

    if user_info.is_null() {
        return event;
    }
    let ctx = unsafe { &mut *(user_info as *mut TapContext) };

    if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
        || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
    {
        if !ctx.tap.is_null() {
            unsafe { CGEventTapEnable(ctx.tap, true) };
        }
        ctx.detector.reset();
        ctx.recording_mod_down = None;
        return event;
    }

    let is_recording = ctx.shared.is_recording();
    let diag_on = is_recording || ctx.shared.is_diagnostics_active();

    match event_type {
        K_CG_EVENT_FLAGS_CHANGED => {
            let flags = unsafe { CGEventGetFlags(event) };
            let keycode = unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) };

            let cmd = (flags & K_CG_EVENT_FLAG_MASK_COMMAND) != 0;
            let opt = (flags & K_CG_EVENT_FLAG_MASK_ALTERNATE) != 0;
            let ctrl = (flags & K_CG_EVENT_FLAG_MASK_CONTROL) != 0;
            let shift = (flags & K_CG_EVENT_FLAG_MASK_SHIFT) != 0;
            let fn_key = (flags & K_CG_EVENT_FLAG_MASK_SECONDARY_FN) != 0;

            if diag_on {
                let mut active_mods: [&'static str; 5] = [""; 5];
                let mut mod_count = 0usize;
                if cmd {
                    active_mods[mod_count] = "command";
                    mod_count += 1;
                }
                if opt {
                    active_mods[mod_count] = "option";
                    mod_count += 1;
                }
                if ctrl {
                    active_mods[mod_count] = "control";
                    mod_count += 1;
                }
                if shift {
                    active_mods[mod_count] = "shift";
                    mod_count += 1;
                }
                if mod_count == 0 && fn_key {
                    active_mods[mod_count] = "fn";
                    mod_count += 1;
                }

                if mod_count > 0 {
                    let desc = format!("{} (code {})", active_mods[..mod_count].join("+"), keycode);
                    ctx.shared.record_last_key(desc);
                }

                // ---- Recording mode: capture solo modifier tap on release ----
                if is_recording {
                    ctx.detector.reset();
                    if mod_count == 1 {
                        ctx.recording_mod_down = Some((active_mods[0].to_string(), keycode));
                    } else if mod_count > 1 {
                        // User holding multiple modifiers for a combo (e.g. Cmd+Shift+S)
                        ctx.recording_mod_down = None;
                    } else if let Some((mod_name, down_kc)) = ctx.recording_mod_down.take() {
                        let kc_opt = if down_kc > 0 { Some(down_kc) } else { None };
                        let label = format_modifier_tap_label(&mod_name, kc_opt);
                        let hk = StartHotkey::ModifierTap {
                            modifier: mod_name,
                            keycode: kc_opt,
                            label,
                        };
                        ctx.shared.set_recording(false);
                        ctx.shared.set_hotkey(hk.clone());
                        let _ = ctx.event_tx.try_send(HotkeyEvent::Recorded(hk));
                    }
                    return event;
                }
            }

            ctx.recording_mod_down = None;

            // ---- Normal trigger mode (zero heap allocations!) ----
            if let Some((modifier, expected_kc)) = ctx.shared.modifier_tap_target() {
                let (target_pressed, other_mods) = match modifier {
                    "command" => (cmd, opt || ctrl || shift),
                    "option" => (opt, cmd || ctrl || shift),
                    "control" => (ctrl, cmd || opt || shift),
                    "shift" => (shift, cmd || opt || ctrl),
                    "fn" => (fn_key, cmd || opt || ctrl || shift),
                    _ => (false, false),
                };

                if ctx.detector.on_modifier_flags(
                    target_pressed,
                    other_mods,
                    keycode,
                    expected_kc,
                    hardware_press_count(),
                    Instant::now(),
                ) && ctx.shared.should_fire_trigger()
                {
                    let _ = ctx.event_tx.try_send(HotkeyEvent::ToggleStart);
                }
            } else {
                ctx.detector.reset();
            }
        }
        K_CG_EVENT_KEY_DOWN => {
            let flags = unsafe { CGEventGetFlags(event) };
            let keycode = unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) };

            let cmd = (flags & K_CG_EVENT_FLAG_MASK_COMMAND) != 0;
            let opt = (flags & K_CG_EVENT_FLAG_MASK_ALTERNATE) != 0;
            let ctrl = (flags & K_CG_EVENT_FLAG_MASK_CONTROL) != 0;
            let shift = (flags & K_CG_EVENT_FLAG_MASK_SHIFT) != 0;

            if diag_on {
                let label = format_key_combo_label(keycode, cmd, opt, ctrl, shift);
                ctx.shared
                    .record_last_key(format!("{} (code {})", label, keycode));

                // ---- Recording mode: capture any key or key combo immediately ----
                if is_recording {
                    ctx.recording_mod_down = None;
                    ctx.shared.set_recording(false);

                    // Plain Escape cancels recording
                    if keycode == K_VK_ESCAPE && !cmd && !opt && !ctrl && !shift {
                        let _ = ctx.event_tx.try_send(HotkeyEvent::RecordingCancelled);
                        return std::ptr::null_mut();
                    }

                    let hk = StartHotkey::KeyCombo {
                        keycode,
                        cmd,
                        opt,
                        ctrl,
                        shift,
                        label,
                    };
                    ctx.shared.set_hotkey(hk.clone());
                    let _ = ctx.event_tx.try_send(HotkeyEvent::Recorded(hk));
                    // Consume recorded key so it doesn't type/beep in the active app
                    return std::ptr::null_mut();
                }
            }

            ctx.detector.on_other_activity();

            // Check configured KeyCombo hotkey (zero heap allocations!)
            if ctx.shared.matches_key_combo(keycode, cmd, opt, ctrl, shift) {
                if ctx.shared.should_fire_trigger() {
                    let _ = ctx.event_tx.try_send(HotkeyEvent::ToggleStart);
                }
                return std::ptr::null_mut();
            }

            // Always support Ctrl+Esc as backup to Carbon hotkey
            if keycode == K_VK_ESCAPE && ctrl && !cmd && !opt && !shift {
                if ctx.shared.should_fire_trigger() {
                    let _ = ctx.event_tx.try_send(HotkeyEvent::ToggleStart);
                }
                return std::ptr::null_mut();
            }
        }
        K_CG_EVENT_LEFT_MOUSE_DOWN
        | K_CG_EVENT_RIGHT_MOUSE_DOWN
        | K_CG_EVENT_OTHER_MOUSE_DOWN
        | K_CG_EVENT_SCROLL_WHEEL => {
            ctx.detector.on_other_activity();
            if is_recording {
                ctx.recording_mod_down = None;
            }
        }
        _ => {}
    }

    event
}

/// Remove an event tap for good. Releasing it is not enough: the tap can stay enabled with nobody
/// answering it, and then the first keys typed anywhere are lost until macOS times it out (~1s).
#[cfg(target_os = "macos")]
unsafe fn destroy_event_tap(tap: tap_ffi::CFMachPortRef) {
    unsafe {
        tap_ffi::CGEventTapEnable(tap, false);
        tap_ffi::CFMachPortInvalidate(tap);
        tap_ffi::CFRelease(tap as *const core::ffi::c_void);
    }
}

/// Probe whether macOS actually allows keyboard event taps (Apple clears keyboard bits from
/// mixed masks instead of returning NULL, so we MUST probe keyboard-only first!).
#[cfg(target_os = "macos")]
fn probe_keyboard_tap_option() -> Option<u32> {
    use tap_ffi::*;

    let kb_only_mask: CGEventMask = (1u64 << K_CG_EVENT_FLAGS_CHANGED) | (1u64 << K_CG_EVENT_KEY_DOWN);

    for opt in [K_CG_EVENT_TAP_OPTION_DEFAULT, K_CG_EVENT_TAP_OPTION_LISTEN_ONLY] {
        let probe = unsafe {
            CGEventTapCreate(
                K_CG_SESSION_EVENT_TAP,
                K_CG_HEAD_INSERT_EVENT_TAP,
                opt,
                kb_only_mask,
                dummy_probe_callback,
                std::ptr::null_mut(),
            )
        };
        if !probe.is_null() {
            unsafe { destroy_event_tap(probe) };
            return Some(opt);
        }
    }
    None
}

/// Spawn a dedicated background thread listening for recorded hotkeys & solo modifier taps.
#[cfg(target_os = "macos")]
pub fn spawn_win_key_listener(shared: Arc<HotkeySharedState>, event_tx: Sender<HotkeyEvent>) {
    std::thread::Builder::new()
        .name("win-key-listener".into())
        .spawn(move || {
            use tap_ffi::*;

            let full_mask: CGEventMask = (1u64 << K_CG_EVENT_FLAGS_CHANGED)
                | (1u64 << K_CG_EVENT_KEY_DOWN)
                | (1u64 << K_CG_EVENT_LEFT_MOUSE_DOWN)
                | (1u64 << K_CG_EVENT_RIGHT_MOUSE_DOWN)
                | (1u64 << K_CG_EVENT_OTHER_MOUSE_DOWN)
                | (1u64 << K_CG_EVENT_SCROLL_WHEEL);

            let ctx = Box::into_raw(Box::new(TapContext {
                tap: std::ptr::null_mut(),
                shared: shared.clone(),
                event_tx: event_tx.clone(),
                detector: WinKeyTapDetector::new(),
                recording_mod_down: None,
            }));

            loop {
                let Some(tap_option) = probe_keyboard_tap_option() else {
                    if shared.tap_active.swap(false, Ordering::Relaxed) {
                        let _ = event_tx.try_send(HotkeyEvent::StatusChanged);
                    }
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                };

                let tap = unsafe {
                    CGEventTapCreate(
                        K_CG_SESSION_EVENT_TAP,
                        K_CG_HEAD_INSERT_EVENT_TAP,
                        tap_option,
                        full_mask,
                        event_tap_callback,
                        ctx as *mut core::ffi::c_void,
                    )
                };

                if tap.is_null() {
                    shared.tap_active.store(false, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }

                unsafe {
                    (*ctx).tap = tap;
                    let source = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
                    if !source.is_null() {
                        let rl = CFRunLoopGetCurrent();
                        CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
                        CGEventTapEnable(tap, true);
                        shared.tap_active.store(true, Ordering::Relaxed);
                        let _ = event_tx.try_send(HotkeyEvent::StatusChanged);
                        log::info!(
                            "Global hotkey listener & recorder active (option={})",
                            tap_option
                        );
                        CFRunLoopRun();
                        CFRelease(source as *const core::ffi::c_void);
                    }
                    shared.tap_active.store(false, Ordering::Relaxed);
                    destroy_event_tap(tap);
                    (*ctx).tap = std::ptr::null_mut();
                }

                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .expect("failed to spawn win-key-listener thread");
}

#[cfg(not(target_os = "macos"))]
pub fn spawn_win_key_listener(_shared: Arc<HotkeySharedState>, _event_tx: Sender<HotkeyEvent>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solo_modifier_tap_triggers_start() {
        let mut det = WinKeyTapDetector::new();
        let t0 = Instant::now();
        assert!(!det.on_modifier_flags(true, false, 55, Some(55), 0, t0));
        assert!(det.on_modifier_flags(
            false,
            false,
            55,
            Some(55),
            0,
            t0 + Duration::from_millis(90)
        ));
    }

    #[test]
    fn specific_side_keycode_is_respected() {
        let mut det = WinKeyTapDetector::new();
        let t0 = Instant::now();
        // Bound to Right Command (54), pressing Left Command (55) must NOT trigger
        assert!(!det.on_modifier_flags(true, false, 55, Some(54), 0, t0));
        assert!(!det.on_modifier_flags(
            false,
            false,
            55,
            Some(54),
            0,
            t0 + Duration::from_millis(80)
        ));
    }

    #[test]
    fn modifier_shortcut_does_not_trigger_start() {
        let mut det = WinKeyTapDetector::new();
        let t0 = Instant::now();
        assert!(!det.on_modifier_flags(true, false, 55, None, 0, t0));
        det.on_other_activity(); // e.g., Cmd+C or Cmd+Tab or Cmd+Click
        assert!(!det.on_modifier_flags(
            false,
            false,
            55,
            None,
            0,
            t0 + Duration::from_millis(120)
        ));
    }

    #[test]
    fn shortcut_key_consumed_by_another_app_does_not_trigger_start() {
        let mut det = WinKeyTapDetector::new();
        let t0 = Instant::now();
        // Win+V claimed by a clipboard manager: our tap never sees V, only the hardware counter moves
        assert!(!det.on_modifier_flags(true, false, 59, Some(59), 41, t0));
        assert!(!det.on_modifier_flags(
            false,
            false,
            59,
            Some(59),
            42,
            t0 + Duration::from_millis(120)
        ));
        // The next clean tap still opens Start
        let t1 = t0 + Duration::from_millis(400);
        assert!(!det.on_modifier_flags(true, false, 59, Some(59), 42, t1));
        assert!(det.on_modifier_flags(
            false,
            false,
            59,
            Some(59),
            42,
            t1 + Duration::from_millis(90)
        ));
    }

    #[test]
    fn long_modifier_hold_does_not_trigger_start() {
        let mut det = WinKeyTapDetector::new();
        let t0 = Instant::now();
        assert!(!det.on_modifier_flags(true, false, 55, None, 0, t0));
        assert!(!det.on_modifier_flags(
            false,
            false,
            55,
            None,
            0,
            t0 + Duration::from_millis(650)
        ));
    }

    #[test]
    fn modifier_chord_does_not_trigger_start() {
        let mut det = WinKeyTapDetector::new();
        let t0 = Instant::now();
        assert!(!det.on_modifier_flags(true, false, 55, None, 0, t0));
        assert!(!det.on_modifier_flags(
            true,
            true,
            56,
            None,
            0,
            t0 + Duration::from_millis(30)
        ));
        assert!(!det.on_modifier_flags(
            true,
            false,
            56,
            None,
            0,
            t0 + Duration::from_millis(60)
        ));
        assert!(!det.on_modifier_flags(
            false,
            false,
            55,
            None,
            0,
            t0 + Duration::from_millis(90)
        ));
    }
}
