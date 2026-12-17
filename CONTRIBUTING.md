# Contributing to MacBar

Thanks for your interest in contributing to **MacBar**!

## Development Requirements

- macOS 14+ (Apple Silicon recommended)
- Rust stable toolchain (`rustup` / `cargo`, Rust 1.85+ / Edition 2024)
- Xcode or Apple Command Line Tools (`xcode-select --install`)

## Building & Testing Locally

```bash
# Run unit tests
cargo test

# Build and package MacBar.app (debug, fast incremental)
./scripts/bundle.sh --debug --online

# Build optimized release MacBar.app
./scripts/bundle.sh --release --online

# Build macOS .dmg + .zip installer locally into dist/
./scripts/make-dmg.sh target/release/MacBar.app
```

> **Tip (Persistent Accessibility Permission):** Ad-hoc signatures change on every rebuild, which makes macOS reset Accessibility permission. Run `./scripts/setup-signing.sh` once to create a local self-signed `"MacBar Local Signing"` certificate in your login keychain; `scripts/bundle.sh` will automatically use it.

## Side-by-Side UI Testing

You can launch a preview bar raised above your current Dock/taskbar without hiding the macOS Dock:

```bash
./target/debug/MacBar --bar-offset 48 --open-start-menu
```

## Pull Request Guidelines

1. Keep PRs focused and well-scoped.
2. Run `cargo test` before submitting.
3. Update documentation if you change configuration keys, shortcuts, or behavior.
4. All contributions are licensed under the [MIT License](LICENSE).
