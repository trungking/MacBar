use std::fs::{self, File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

pub const LAUNCH_AGENT_LABEL: &str = "com.trungking.macbar";
const BUNDLE_IDENTIFIER: &str = "com.trungking.macbar";

const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;

unsafe extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}

/// Process-lifetime exclusive file lock preventing duplicate MacBar instances
/// (e.g. if Launch at Login already started MacBar and the user opens it again).
pub struct SingleInstanceGuard {
    _file: File,
}

impl SingleInstanceGuard {
    /// Attempts to acquire the singleton lock without blocking.
    /// Returns `None` if another MacBar instance already holds the lock.
    pub fn try_acquire() -> Option<Self> {
        let path = instance_lock_path()?;
        Self::try_acquire_at(&path)
    }

    fn try_acquire_at(path: &Path) -> Option<Self> {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(path)
            .ok()?;
        let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
        if rc == 0 {
            Some(Self { _file: file })
        } else {
            None
        }
    }
}

fn instance_lock_path() -> Option<PathBuf> {
    let base = dirs::config_dir().or_else(dirs::home_dir)?;
    Some(base.join("macbar").join("instance.lock"))
}

/// Path to the per-user macOS LaunchAgent plist (`~/Library/LaunchAgents/com.trungking.macbar.plist`).
pub fn launch_agent_plist_path() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    Some(
        home.join("Library")
            .join("LaunchAgents")
            .join(format!("{LAUNCH_AGENT_LABEL}.plist")),
    )
}

/// Returns true if the macOS LaunchAgent plist is currently installed.
pub fn is_launch_at_login_enabled() -> bool {
    launch_agent_plist_path()
        .map(|p| p.is_file())
        .unwrap_or(false)
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn build_launch_agent_plist(executable_path: &str) -> String {
    let escaped_exec = xml_escape(executable_path);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LAUNCH_AGENT_LABEL}</string>
    <key>AssociatedBundleIdentifiers</key>
    <array>
        <string>{BUNDLE_IDENTIFIER}</string>
    </array>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped_exec}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
</dict>
</plist>
"#
    )
}

fn resolve_executable_path() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("failed to locate current exe: {e}"))?;
    let canonical = fs::canonicalize(&exe).unwrap_or(exe);
    Ok(canonical)
}

/// Enables or disables Launch at Login by installing or removing MacBar's user LaunchAgent plist.
pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    let plist_path =
        launch_agent_plist_path().ok_or_else(|| "could not determine home directory".to_string())?;
    set_launch_at_login_at(&plist_path, enabled, None)
}

fn set_launch_at_login_at(
    plist_path: &Path,
    enabled: bool,
    override_exe: Option<&Path>,
) -> Result<(), String> {
    if !enabled {
        if plist_path.exists() {
            fs::remove_file(plist_path)
                .map_err(|e| format!("failed to remove launch agent plist: {e}"))?;
        }
        return Ok(());
    }

    let exe_path = match override_exe {
        Some(p) => p.to_path_buf(),
        None => resolve_executable_path()?,
    };
    let exe_str = exe_path
        .to_str()
        .ok_or_else(|| "executable path is not valid UTF-8".to_string())?;

    if let Some(parent) = plist_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create LaunchAgents directory: {e}"))?;
    }

    let plist_contents = build_launch_agent_plist(exe_str);
    let tmp_path = plist_path.with_extension("plist.tmp");
    fs::write(&tmp_path, plist_contents)
        .map_err(|e| format!("failed to write temporary launch agent plist: {e}"))?;
    fs::rename(&tmp_path, plist_path)
        .map_err(|e| format!("failed to install launch agent plist: {e}"))?;
    Ok(())
}

/// Keeps the LaunchAgent plist path up to date on startup when Launch at Login is enabled
/// (for instance, after the user drags `MacBar.app` into `/Applications`).
pub fn sync_launch_at_login(enabled: bool) {
    if enabled {
        if let Err(err) = set_launch_at_login(true) {
            log::warn!("Could not refresh Launch at Login plist: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_escapes_xml_special_chars() {
        let plist = build_launch_agent_plist("/Users/a&b/MacBar <1>.app/Contents/MacOS/MacBar");
        assert!(plist.contains("/Users/a&amp;b/MacBar &lt;1&gt;.app/Contents/MacOS/MacBar"));
        assert!(plist.contains("<string>com.trungking.macbar</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains("<string>Aqua</string>"));
    }

    #[test]
    fn enable_and_disable_launch_agent_roundtrip() {
        let dir = std::env::temp_dir().join(format!("macbar-autostart-test-{}", std::process::id()));
        let plist_path = dir.join("com.trungking.macbar.plist");
        let fake_exe = Path::new("/Applications/MacBar.app/Contents/MacOS/MacBar");

        set_launch_at_login_at(&plist_path, true, Some(fake_exe)).unwrap();
        assert!(plist_path.is_file());
        let content = fs::read_to_string(&plist_path).unwrap();
        assert!(content.contains("/Applications/MacBar.app/Contents/MacOS/MacBar"));

        set_launch_at_login_at(&plist_path, false, None).unwrap();
        assert!(!plist_path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_instance_guard_blocks_second_holder() {
        let dir = std::env::temp_dir().join(format!("macbar-lock-test-{}", std::process::id()));
        let lock_path = dir.join("instance.lock");
        let first = SingleInstanceGuard::try_acquire_at(&lock_path);
        assert!(first.is_some());

        let second = SingleInstanceGuard::try_acquire_at(&lock_path);
        assert!(second.is_none());

        drop(first);
        let third = SingleInstanceGuard::try_acquire_at(&lock_path);
        assert!(third.is_some());
        drop(third);
        let _ = fs::remove_dir_all(&dir);
    }
}
