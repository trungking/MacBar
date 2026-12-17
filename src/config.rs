use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Universal Start Menu global hotkey: supports solo modifier taps (e.g. external Windows key,
/// Command, Option, Control, Shift, Fn) OR any regular key / key combination (e.g. F13, Opt+Space).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StartHotkey {
    ModifierTap {
        /// One of: "command", "option", "control", "shift", "fn"
        modifier: String,
        /// Optional exact macOS virtual keycode (None matches either left or right side).
        #[serde(default)]
        keycode: Option<i64>,
        label: String,
    },
    KeyCombo {
        keycode: i64,
        cmd: bool,
        opt: bool,
        ctrl: bool,
        shift: bool,
        label: String,
    },
    Off,
}

impl StartHotkey {
    pub fn preset_command() -> Self {
        Self::ModifierTap {
            modifier: "command".to_string(),
            keycode: None,
            label: "Win / ⌘".to_string(),
        }
    }

    pub fn preset_option() -> Self {
        Self::ModifierTap {
            modifier: "option".to_string(),
            keycode: None,
            label: "Alt / ⌥".to_string(),
        }
    }

    pub fn preset_control() -> Self {
        Self::ModifierTap {
            modifier: "control".to_string(),
            keycode: None,
            label: "Ctrl / ⌃".to_string(),
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::ModifierTap { label, .. } | Self::KeyCombo { label, .. } => label.clone(),
            Self::Off => "Ctrl + Esc only".to_string(),
        }
    }
}

/// Which solo modifier key tap triggers the Start Menu (`Ctrl+Esc` always works alongside).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartKeyMode {
    Command,
    Option,
    Control,
    Off,
}

impl Default for StartKeyMode {
    fn default() -> Self {
        Self::Command
    }
}

impl StartKeyMode {
    pub fn to_u8(self) -> u8 {
        match self {
            Self::Command => 1,
            Self::Option => 2,
            Self::Control => 3,
            Self::Off => 0,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Command,
            2 => Self::Option,
            3 => Self::Control,
            _ => Self::Off,
        }
    }
}

/// Original macOS Dock settings captured before Taskbar hides the Dock,
/// so we can cleanly restore the user's Dock when disabled or quitting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedDockState {
    pub was_autohide: bool,
    pub prev_autohide_delay: Option<f64>,
    #[serde(default)]
    pub prev_no_bouncing: Option<bool>,
    #[serde(default)]
    pub prev_launchanim: Option<bool>,
}

/// Persistent configuration stored at `~/.config/taskbar/config.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskbarConfig {
    /// Height of the bottom taskbar in logical pixels.
    #[serde(default = "default_bar_height")]
    pub bar_height: f32,

    /// Uniform width of each open application window tab in logical pixels.
    #[serde(default = "default_tab_width")]
    pub tab_width: f32,

    /// Icon size for Start & pinned apps on the taskbar in logical pixels.
    #[serde(default = "default_pinned_icon_size")]
    pub pinned_icon_size: f32,

    /// Automatically clamp maximized/bottom-touching windows above the taskbar (Safe Area).
    #[serde(default = "default_reserve_taskbar_space")]
    pub reserve_taskbar_space: bool,

    /// Automatically hide the built-in macOS Dock while Taskbar is running.
    #[serde(default = "default_hide_macos_dock")]
    pub hide_macos_dock: bool,

    /// Automatically start MacBar when logging in to macOS (`~/Library/LaunchAgents/com.trungking.macbar.plist`).
    #[serde(default)]
    pub launch_at_login: bool,

    /// Recorded or preset global hotkey for opening Start Menu (`Ctrl+Esc` always works alongside).
    #[serde(default)]
    pub start_hotkey: Option<StartHotkey>,

    /// Which solo modifier key tap opens Start Menu (`Command`/`Win`, `Option`/`Alt`, `Control`, or `Off`).
    #[serde(default)]
    pub start_key_mode: StartKeyMode,

    /// Legacy boolean kept for backward compatibility with older config files.
    #[serde(default = "default_win_key_opens_start")]
    pub win_key_opens_start: bool,

    /// Saved original macOS Dock preferences for clean restore.
    #[serde(default)]
    pub saved_dock_state: Option<SavedDockState>,

    /// App paths pinned directly onto the taskbar (icon-only when closed; expand first when open).
    #[serde(default = "default_pinned_taskbar_apps")]
    pub pinned_taskbar_apps: Vec<String>,

    /// App paths pinned in the Start Menu's "Pinned Apps" 4-column grid.
    #[serde(default = "default_pinned_start_apps")]
    pub pinned_start_apps: Vec<String>,

    /// Recently launched/activated app paths (most recent first).
    #[serde(default)]
    pub recent_apps: Vec<String>,

    /// Maximum number of recent apps stored.
    #[serde(default = "default_max_recent")]
    pub max_recent_apps: usize,
}

pub fn default_bar_height() -> f32 {
    46.0
}

pub fn default_tab_width() -> f32 {
    180.0
}

pub fn default_pinned_icon_size() -> f32 {
    34.0
}

fn default_reserve_taskbar_space() -> bool {
    true
}

fn default_hide_macos_dock() -> bool {
    true
}

fn default_win_key_opens_start() -> bool {
    true
}

fn default_max_recent() -> usize {
    16
}

fn default_pinned_taskbar_apps() -> Vec<String> {
    let candidates = [
        "/System/Library/CoreServices/Finder.app",
        "/Applications/ChatGPT.app",
        "/Applications/Google Chrome.app",
        "/Applications/Safari.app",
    ];
    let mut result: Vec<String> = candidates
        .iter()
        .filter(|p| Path::new(p).exists())
        .take(2)
        .map(|s| s.to_string())
        .collect();
    if result.is_empty() && Path::new("/System/Library/CoreServices/Finder.app").exists() {
        result.push("/System/Library/CoreServices/Finder.app".to_string());
    }
    result
}

fn default_pinned_start_apps() -> Vec<String> {
    let candidates = [
        "/System/Library/CoreServices/Finder.app",
        "/Applications/Safari.app",
        "/System/Applications/Safari.app",
        "/System/Applications/Maps.app",
        "/System/Applications/Reminders.app",
        "/System/Applications/FaceTime.app",
        "/System/Applications/Notes.app",
        "/System/Applications/Calendar.app",
        "/System/Applications/Messages.app",
        "/System/Applications/System Settings.app",
        "/System/Applications/Freeform.app",
        "/System/Applications/Photos.app",
        "/System/Applications/Contacts.app",
        "/System/Applications/App Store.app",
        "/System/Applications/Music.app",
        "/System/Applications/Mail.app",
        "/Applications/Warp.app",
        "/Applications/Visual Studio Code.app",
        "/System/Applications/Utilities/Terminal.app",
        "/System/Applications/Calculator.app",
    ];

    let mut seen_names = std::collections::HashSet::new();
    let mut pinned = Vec::new();
    for path in candidates {
        let p = Path::new(path);
        if p.exists() {
            let name = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            if seen_names.insert(name) {
                pinned.push(path.to_string());
            }
            if pinned.len() >= 16 {
                break;
            }
        }
    }
    pinned
}

impl Default for TaskbarConfig {
    fn default() -> Self {
        Self {
            bar_height: default_bar_height(),
            tab_width: default_tab_width(),
            pinned_icon_size: default_pinned_icon_size(),
            reserve_taskbar_space: default_reserve_taskbar_space(),
            hide_macos_dock: default_hide_macos_dock(),
            launch_at_login: false,
            start_hotkey: Some(StartHotkey::preset_command()),
            start_key_mode: StartKeyMode::Command,
            win_key_opens_start: default_win_key_opens_start(),
            saved_dock_state: None,
            pinned_taskbar_apps: default_pinned_taskbar_apps(),
            pinned_start_apps: default_pinned_start_apps(),
            recent_apps: Vec::new(),
            max_recent_apps: default_max_recent(),
        }
    }
}

impl TaskbarConfig {
    pub fn effective_start_hotkey(&self) -> StartHotkey {
        if let Some(hk) = &self.start_hotkey {
            return hk.clone();
        }
        if !self.win_key_opens_start {
            return StartHotkey::Off;
        }
        match self.start_key_mode {
            StartKeyMode::Command => StartHotkey::preset_command(),
            StartKeyMode::Option => StartHotkey::preset_option(),
            StartKeyMode::Control => StartHotkey::preset_control(),
            StartKeyMode::Off => StartHotkey::Off,
        }
    }

    pub fn config_path() -> PathBuf {
        let base = dirs::config_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("macbar").join("config.json")
    }

    fn legacy_config_path() -> PathBuf {
        let base = dirs::config_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("taskbar").join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let raw = fs::read_to_string(&path)
            .ok()
            .or_else(|| fs::read_to_string(Self::legacy_config_path()).ok());
        if let Some(raw) = raw {
            if let Ok(mut cfg) = serde_json::from_str::<TaskbarConfig>(&raw) {
                // Prune uninstalled pinned apps silently
                cfg.pinned_taskbar_apps.retain(|p| Path::new(p).exists());
                cfg.pinned_start_apps.retain(|p| Path::new(p).exists());
                cfg.recent_apps.retain(|p| Path::new(p).exists());
                cfg.bar_height = cfg.bar_height.clamp(38.0, 56.0);
                cfg.tab_width = cfg.tab_width.clamp(100.0, 320.0);
                cfg.pinned_icon_size = cfg.pinned_icon_size.clamp(26.0, 40.0);
                if !path.exists() {
                    cfg.save();
                }
                return cfg;
            }
        }
        let cfg = Self::default();
        cfg.save();
        cfg
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(&path, json);
        }
    }

    pub fn is_pinned_to_taskbar(&self, app_path: &str) -> bool {
        self.pinned_taskbar_apps.iter().any(|p| p == app_path)
    }

    pub fn pinned_taskbar_rank(&self, app_path: &str) -> Option<usize> {
        self.pinned_taskbar_apps.iter().position(|p| p == app_path)
    }

    pub fn toggle_pin_taskbar(&mut self, app_path: &str) -> bool {
        if let Some(idx) = self.pinned_taskbar_apps.iter().position(|p| p == app_path) {
            self.pinned_taskbar_apps.remove(idx);
            self.save();
            false
        } else {
            self.pinned_taskbar_apps.push(app_path.to_string());
            self.save();
            true
        }
    }

    pub fn reorder_pinned_taskbar(&mut self, source_path: &str, target_path: &str) -> bool {
        if source_path == target_path {
            return false;
        }
        let Some(from_idx) = self.pinned_taskbar_apps.iter().position(|p| p == source_path) else {
            return false;
        };
        let Some(to_idx) = self.pinned_taskbar_apps.iter().position(|p| p == target_path) else {
            return false;
        };
        if from_idx == to_idx {
            return false;
        }
        let item = self.pinned_taskbar_apps.remove(from_idx);
        self.pinned_taskbar_apps.insert(to_idx, item);
        self.save();
        true
    }

    pub fn is_pinned_to_start(&self, app_path: &str) -> bool {
        self.pinned_start_apps.iter().any(|p| p == app_path)
    }

    pub fn toggle_pin_start(&mut self, app_path: &str) -> bool {
        if let Some(idx) = self.pinned_start_apps.iter().position(|p| p == app_path) {
            self.pinned_start_apps.remove(idx);
            self.save();
            false
        } else {
            self.pinned_start_apps.push(app_path.to_string());
            self.save();
            true
        }
    }

    pub fn record_recent_app(&mut self, app_path: &str) -> bool {
        if app_path.is_empty() || !Path::new(app_path).exists() {
            return false;
        }
        if self.recent_apps.first().map(|s| s.as_str()) == Some(app_path) {
            return false;
        }
        self.recent_apps.retain(|p| p != app_path);
        self.recent_apps.insert(0, app_path.to_string());
        if self.recent_apps.len() > self.max_recent_apps {
            self.recent_apps.truncate(self.max_recent_apps);
        }
        self.save();
        true
    }
}
