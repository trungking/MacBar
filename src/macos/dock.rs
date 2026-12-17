use crate::config::SavedDockState;
#[cfg(target_os = "macos")]
use std::process::Command;

#[cfg(target_os = "macos")]
const HIDDEN_DELAY_SECS: f64 = 1000.0;

#[cfg(target_os = "macos")]
fn read_dock_bool(key: &str) -> Option<bool> {
    Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.dock", key])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| {
            let trimmed = s.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        })
}

#[cfg(target_os = "macos")]
fn read_dock_autohide_delay() -> Option<f64> {
    Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.dock", "autohide-delay"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
}

#[cfg(target_os = "macos")]
fn restart_dock() {
    let _ = Command::new("/usr/bin/killall").arg("Dock").status();
}

/// Capture the user's original macOS Dock preferences (ignoring our own >= 100s delay).
#[cfg(target_os = "macos")]
pub fn capture_original_dock_state() -> SavedDockState {
    let was_autohide = read_dock_bool("autohide").unwrap_or(false);
    let delay = read_dock_autohide_delay();
    let prev_autohide_delay = delay.filter(|&d| d < 100.0);
    let prev_no_bouncing = read_dock_bool("no-bouncing");
    let prev_launchanim = read_dock_bool("launchanim");
    SavedDockState {
        was_autohide,
        prev_autohide_delay,
        prev_no_bouncing,
        prev_launchanim,
    }
}

#[cfg(not(target_os = "macos"))]
pub fn capture_original_dock_state() -> SavedDockState {
    SavedDockState {
        was_autohide: false,
        prev_autohide_delay: None,
        prev_no_bouncing: None,
        prev_launchanim: None,
    }
}

/// Hide the built-in macOS Dock, suppress edge-hover reveal, AND disable bouncing notification /
/// launch icons so icons never peek out above our taskbar when apps request attention.
#[cfg(target_os = "macos")]
pub fn apply_hide_macos_dock() {
    let already_hidden = read_dock_bool("autohide").unwrap_or(false);
    let current_delay = read_dock_autohide_delay().unwrap_or(0.0);
    let no_bouncing = read_dock_bool("no-bouncing").unwrap_or(false);
    let launchanim = read_dock_bool("launchanim").unwrap_or(true);

    if already_hidden && current_delay >= 100.0 && no_bouncing && !launchanim {
        return;
    }

    let _ = Command::new("/usr/bin/defaults")
        .args(["write", "com.apple.dock", "autohide", "-bool", "true"])
        .status();
    let _ = Command::new("/usr/bin/defaults")
        .args([
            "write",
            "com.apple.dock",
            "autohide-delay",
            "-float",
            &format!("{:.1}", HIDDEN_DELAY_SECS),
        ])
        .status();
    let _ = Command::new("/usr/bin/defaults")
        .args(["write", "com.apple.dock", "no-bouncing", "-bool", "true"])
        .status();
    let _ = Command::new("/usr/bin/defaults")
        .args(["write", "com.apple.dock", "launchanim", "-bool", "false"])
        .status();
    restart_dock();
}

#[cfg(not(target_os = "macos"))]
pub fn apply_hide_macos_dock() {}

/// Restore the built-in macOS Dock to its previously captured preferences.
#[cfg(target_os = "macos")]
pub fn restore_macos_dock(saved: Option<&SavedDockState>) {
    let was_autohide = saved.map(|s| s.was_autohide).unwrap_or(false);
    let prev_delay = saved.and_then(|s| s.prev_autohide_delay);
    let prev_no_bouncing = saved.and_then(|s| s.prev_no_bouncing);
    let prev_launchanim = saved.and_then(|s| s.prev_launchanim);

    let _ = Command::new("/usr/bin/defaults")
        .args([
            "write",
            "com.apple.dock",
            "autohide",
            "-bool",
            if was_autohide { "true" } else { "false" },
        ])
        .status();

    if let Some(delay) = prev_delay {
        let _ = Command::new("/usr/bin/defaults")
            .args([
                "write",
                "com.apple.dock",
                "autohide-delay",
                "-float",
                &format!("{}", delay),
            ])
            .status();
    } else {
        let _ = Command::new("/usr/bin/defaults")
            .args(["delete", "com.apple.dock", "autohide-delay"])
            .status();
    }

    if let Some(nb) = prev_no_bouncing {
        let _ = Command::new("/usr/bin/defaults")
            .args([
                "write",
                "com.apple.dock",
                "no-bouncing",
                "-bool",
                if nb { "true" } else { "false" },
            ])
            .status();
    } else {
        let _ = Command::new("/usr/bin/defaults")
            .args(["delete", "com.apple.dock", "no-bouncing"])
            .status();
    }

    if let Some(la) = prev_launchanim {
        let _ = Command::new("/usr/bin/defaults")
            .args([
                "write",
                "com.apple.dock",
                "launchanim",
                "-bool",
                if la { "true" } else { "false" },
            ])
            .status();
    } else {
        let _ = Command::new("/usr/bin/defaults")
            .args(["delete", "com.apple.dock", "launchanim"])
            .status();
    }

    restart_dock();
}

#[cfg(not(target_os = "macos"))]
pub fn restore_macos_dock(_saved: Option<&SavedDockState>) {}
