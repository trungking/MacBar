use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(target_os = "macos")]
use objc2_foundation::{NSBundle, NSFileManager, NSString};

/// Metadata for an installed macOS application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub name: String,
    pub path: String,
    pub bundle_id: Option<String>,
    pub section: char,
}

impl AppInfo {
    pub fn from_path(path: &Path) -> Option<Self> {
        if !path.exists() {
            return None;
        }
        let path_str = path.to_string_lossy().to_string();
        let fallback_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("App")
            .to_string();

        let (name, bundle_id) = read_bundle_metadata(&path_str, fallback_name);
        let section = section_letter(&name);

        Some(Self {
            name,
            path: path_str,
            bundle_id,
            section,
        })
    }
}

fn section_letter(name: &str) -> char {
    let ch = name
        .chars()
        .find(|c| !c.is_whitespace())
        .unwrap_or('#')
        .to_ascii_uppercase();
    if ch.is_ascii_alphabetic() {
        ch
    } else {
        '#'
    }
}

#[cfg(target_os = "macos")]
fn read_bundle_metadata(path_str: &str, fallback_name: String) -> (String, Option<String>) {
    objc2::rc::autoreleasepool(|_| {
        let ns_path = NSString::from_str(path_str);

        // Get localized display name via NSFileManager (strips .app and handles System Settings, etc.)
        let fm = NSFileManager::defaultManager();
        let display = fm.displayNameAtPath(&ns_path).to_string();
        let clean_name = display
            .strip_suffix(".app")
            .unwrap_or(&display)
            .trim()
            .to_string();

        let name = if clean_name.is_empty() {
            fallback_name
        } else {
            clean_name
        };

        let bundle_id = NSBundle::bundleWithPath(&ns_path)
            .and_then(|b| b.bundleIdentifier())
            .map(|s| s.to_string());

        (name, bundle_id)
    })
}

#[cfg(not(target_os = "macos"))]
fn read_bundle_metadata(_path_str: &str, fallback_name: String) -> (String, Option<String>) {
    (fallback_name, None)
}

/// Scans standard macOS application directories and returns a sorted list of installed apps.
pub fn scan_installed_apps() -> Vec<AppInfo> {
    let mut roots: Vec<(PathBuf, usize)> = vec![
        (PathBuf::from("/Applications"), 2),
        (PathBuf::from("/System/Applications"), 2),
        (PathBuf::from("/System/Applications/Utilities"), 1),
    ];

    if let Some(home) = dirs::home_dir() {
        roots.push((home.join("Applications"), 2));
    }

    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut apps: Vec<AppInfo> = Vec::with_capacity(128);

    // Always include Finder
    let finder = Path::new("/System/Library/CoreServices/Finder.app");
    if finder.exists() {
        if let Some(info) = AppInfo::from_path(finder) {
            seen_paths.insert(info.path.clone());
            apps.push(info);
        }
    }

    for (root, max_depth) in roots {
        if root.exists() {
            collect_apps_recursive(&root, 0, max_depth, &mut seen_paths, &mut apps);
        }
    }

    // Sort case-insensitively by name, tie-breaking by path
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });

    apps
}

fn collect_apps_recursive(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    seen_paths: &mut HashSet<String>,
    out: &mut Vec<AppInfo>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if file_name.starts_with('.') {
            continue;
        }

        if path.extension().and_then(|e| e.to_str()) == Some("app") {
            let path_str = path.to_string_lossy().to_string();
            if seen_paths.insert(path_str) {
                if let Some(info) = AppInfo::from_path(&path) {
                    out.push(info);
                }
            }
            // Do not recurse inside .app bundles
            continue;
        }

        if depth < max_depth && path.is_dir() {
            collect_apps_recursive(&path, depth + 1, max_depth, seen_paths, out);
        }
    }
}

/// Group apps alphabetically by section letter (`A`..=`Z`, `#`).
pub fn group_apps_by_letter(apps: &[AppInfo]) -> Vec<(char, Vec<AppInfo>)> {
    let mut map: BTreeMap<char, Vec<AppInfo>> = BTreeMap::new();
    for app in apps {
        map.entry(app.section).or_default().push(app.clone());
    }
    let mut groups: Vec<(char, Vec<AppInfo>)> = Vec::with_capacity(map.len());
    let mut hash_group = None;
    for (k, v) in map {
        if k == '#' {
            hash_group = Some((k, v));
        } else {
            groups.push((k, v));
        }
    }
    if let Some(g) = hash_group {
        groups.push(g);
    }
    groups
}

/// Launch or activate an application at the given `.app` bundle path asynchronously.
pub fn launch_app(app_path: &str) {
    let path = app_path.to_string();
    std::thread::spawn(move || {
        let _ = Command::new("/usr/bin/open").arg("-a").arg(&path).status();
    });
}

/// Locate the Start Menu button icon path (macOS Apps.app or Launchpad.app).
pub fn find_start_icon_app_path() -> Option<String> {
    let candidates = [
        "/System/Applications/Apps.app",
        "/System/Applications/Launchpad.app",
    ];
    for c in candidates {
        if Path::new(c).exists() {
            return Some(c.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_apps_alphabetically_with_symbols_last() {
        let mk = |name: &str| AppInfo {
            name: name.to_string(),
            path: format!("/Applications/{}.app", name),
            bundle_id: None,
            section: section_letter(name),
        };
        let apps = vec![mk("1Password"), mk("Activity Monitor"), mk("Books"), mk("AltTab")];
        let groups = group_apps_by_letter(&apps);
        let letters: Vec<char> = groups.iter().map(|(c, _)| *c).collect();
        assert_eq!(letters, vec!['A', 'B', '#']);
        assert_eq!(groups[0].1.len(), 2);
    }
}
