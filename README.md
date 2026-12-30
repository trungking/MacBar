# MacBar

[![CI](https://github.com/trungking/MacBar/actions/workflows/ci.yml/badge.svg)](https://github.com/trungking/MacBar/actions/workflows/ci.yml)
[![Release](https://github.com/trungking/MacBar/actions/workflows/release.yml/badge.svg)](https://github.com/trungking/MacBar/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

A fast, native, GPU-accelerated **Windows-style taskbar and Start Menu for macOS**, written in **Rust** and rendered on Apple Metal with **GPUI**.

![MacBar with the Start Menu open](docs/screenshots/start-menu.png)

<details>
<summary>More screenshots</summary>

**Taskbar**

![MacBar taskbar with pinned apps and window tabs](docs/screenshots/taskbar.png)

**Settings**

<img src="docs/screenshots/settings.png" alt="MacBar Settings window" width="499">

</details>

---

## Features

- **Multi-Monitor Native**
  - Docks an independent bar at the bottom of every connected display and reacts automatically to display attach/detach/resize events.
  - Each display shows only the windows currently on that display, while the Start button and pinned apps stay synced across all screens.
- **Fast Taskbar & Window Management**
  - Equal fixed-width window tabs (customizable in Settings) with drag-and-drop tab & pinned-app reordering.
  - Pinned apps automatically promote to the front when opened without duplicating icons.
  - Click an active tab to minimize (kept dimmed on the bar; click again to restore in place), middle-click to close, right-click for window/app/bar actions (**Activity Monitor**, **Settings...**, **Pin/Unpin**, **Hide macOS Dock**, **Launch at Login**, **Quit**).
  - Full-height Fitts's Law hit targets all the way to the bottom edge and bottom-left corner of the screen.
- **Instant Two-Column Start Menu**
  - Pre-warmed GPU window for near-instant open/close.
  - **Type immediately on open** to search installed apps (prefix / word / fuzzy ranking, `↑`/`↓`, `Enter` to launch, `Esc` to clear or close), plus an A–Z grouped app list.
  - Right column with a 4-column **Pinned Apps** grid and live **Recent Apps** history.
- **Universal Hotkey Recorder**
  - Built-in **Record Hotkey** in Settings supports solo modifier taps (`Win / ⌘`, `Alt / ⌥`, `Ctrl / ⌃`, including external Windows keyboards & Karabiner-Elements) or any key combination, alongside an always-available `Ctrl + Esc` global shortcut.
- **Instant Safe Area & macOS Dock Hiding**
  - Optional **Reserve MacBar Space (Safe Area)** clamps maximized (`Window → Fill` / zoom) windows cleanly above MacBar using `AXObserver` callbacks, leaving native macOS fullscreen Spaces untouched.
  - Optional **Hide macOS Dock** auto-hides the built-in Dock and disables bouncing Dock icons while MacBar runs, restoring your original Dock preferences cleanly on exit.
  - Optional **Launch at Login** starts MacBar automatically when you log in to macOS (with a single-instance lock so duplicate bars never spawn).

---

## Installation

### Download Installer (Recommended)

1. Download the latest **`MacBar-<version>-arm64.dmg`** from [GitHub Releases](https://github.com/trungking/MacBar/releases).
2. Open the `.dmg` and drag **MacBar.app** into **Applications**.
3. **Remove macOS Gatekeeper quarantine (required once after downloading from GitHub):**
   Because MacBar is open-source and not notarized with a paid Apple Developer ID, macOS may show *"MacBar is damaged and can't be opened"* or *"cannot verify developer"* on first launch. Run this command in Terminal once:
   ```bash
   xattr -dr com.apple.quarantine /Applications/MacBar.app
   ```
   *(Alternatively: open **System Settings → Privacy & Security**, scroll down, and click **Open Anyway** next to MacBar.)*
4. Launch **MacBar** from Applications.
5. Grant **Accessibility** permission when prompted (click **Enable Accessibility** on the right edge of MacBar, or open **System Settings → Privacy & Security → Accessibility** and enable **MacBar**).

> **Why Accessibility?** macOS requires Accessibility permission to read individual window titles, switch between multiple windows of the same app, minimize/close windows, and enforce Safe Area bounds. MacBar runs 100% offline with zero telemetry.
>
> **Upgrading to newer releases:** Releases are signed with a consistent release certificate so macOS preserves your Accessibility permission across updates. If you ever build locally from source with ad-hoc signing, run `./scripts/setup-signing.sh` once so rebuilds keep Accessibility permission too.

---

## Build From Source

### Prerequisites

- macOS 14.0+ (Apple Silicon)
- Rust stable toolchain (Edition 2024)
- Xcode or Apple Command Line Tools (`xcode-select --install`)

### Build & Package

```bash
git clone https://github.com/trungking/MacBar.git
cd MacBar

# (Optional, once) Create a local self-signed cert so macOS Accessibility persists across rebuilds
./scripts/setup-signing.sh

# Build optimized release MacBar.app
./scripts/bundle.sh --release --online

# Launch
open target/release/MacBar.app
```

To build a distributable `.dmg` installer and `.zip` archive locally:

```bash
./scripts/make-dmg.sh target/release/MacBar.app
# Outputs dist/MacBar-<version>-arm64.dmg, dist/MacBar-<version>-arm64.zip, dist/SHA256SUMS.txt
```

### Fast Incremental Development

```bash
./scripts/bundle.sh --debug
cargo test
# Preview side-by-side raised 48px above an existing Dock/bar:
./target/debug/MacBar --bar-offset 48 --open-start-menu
```

---

## Creating a Release

Push a semantic version tag starting with `v` (or run the **Release MacBar** workflow manually from the Actions tab):

```bash
git tag v0.1.0
git push origin v0.1.0
```

GitHub Actions automatically runs tests, builds `MacBar.app`, packages `MacBar-<version>-arm64.dmg` + `.zip` + `SHA256SUMS.txt`, and publishes a GitHub Release.

---

## Configuration

Settings are saved automatically in JSON at:

```text
~/.config/macbar/config.json
```

Right-click any empty area of MacBar and choose **Settings...** to adjust:
- **App Tab Width** (`100–320 px`)
- **Bar Height** (`38–56 px`)
- **Icon Size** (`26–40 px`)
- **Reserve MacBar Space (Safe Area)**
- **Hide macOS Dock**
- **Launch at Login**
- **Start Menu Hotkey** (presets or **Record Hotkey**)

---

## Project Structure

```text
src/
  main.rs                 # App entrypoint, monitor lifecycle, watcher & hotkey event bridge
  config.rs               # Persistent JSON config (~/.config/macbar/config.json)
  state.rs                # Shared reactive state, tab ordering, window registry
  macos/
    apps.rs               # Application bundle scanner & A–Z grouping
    autostart.rs          # macOS LaunchAgent (Launch at Login) & single-instance lock
    dock.rs               # macOS Dock hide/anti-bounce & clean exit restore
    hotkey.rs             # Global modifier tap, hotkey recorder & Carbon Ctrl+Esc
    icons.rs              # Native macOS NSWorkspace icon loader & BGRA cache
    window_level.rs       # Multi-monitor Cocoa frames, window levels, panel focus
    windows.rs            # AX/CG window tracker, minimize retention, AXObserver Safe Area
  ui/
    taskbar.rs            # Per-monitor bottom bar, Fitts's Law hit targets, drag-to-sort
    start_menu.rs         # Two-column Start Menu with instant IME-safe search
    context_menu.rs       # Floating glass context menus
    settings.rs           # Scrollable Settings window
    theme.rs              # Translucent dark-frosted glass theme
patches/                  # Minimal GPUI 0.3.0 patches (Rust 1.94 compat + macOS panel fixes)
scripts/
  bundle.sh               # Build & sign MacBar.app
  make-dmg.sh             # Package MacBar-<version>-<arch>.dmg + .zip + SHA256SUMS.txt
  setup-signing.sh        # One-time local self-signed codesign cert helper
.github/workflows/
  ci.yml                  # Automated test & bundle check on push/PR
  release.yml             # Automated macOS .dmg installer release on v* tags
```

## Third-Party Notices

MacBar builds on [GPUI](https://www.gpui.rs/) (`0.3.0`, Apache-2.0, Copyright Zed Industries, Inc.), with minimal vendored patches in [`patches/`](patches/) for Rust stable compatibility, floating panel hover/first-responder typing, and bottom-edge coordinate precision on macOS.

## License

Released under the [MIT License](LICENSE).
