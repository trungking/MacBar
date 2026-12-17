#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROFILE="release"
CARGO_FLAGS=("--release")
TARGET=""
OFFLINE_FLAG="--offline"

# In CI environments, fetch crates normally instead of forcing --offline
if [[ -n "${CI:-}" ]]; then
    OFFLINE_FLAG=""
fi

while [[ $# -gt 0 ]]; do
    case "$1" in
        --debug)
            PROFILE="debug"
            CARGO_FLAGS=()
            shift
            ;;
        --release)
            PROFILE="release"
            CARGO_FLAGS=("--release")
            shift
            ;;
        --online)
            OFFLINE_FLAG=""
            shift
            ;;
        --target)
            TARGET="${2:?missing target triple}"
            shift 2
            ;;
        *)
            echo "Unknown option: $1" >&2
            echo "Usage: $0 [--debug|--release] [--online] [--target <triple>]" >&2
            exit 1
            ;;
    esac
done

# Auto-fallback to CommandLineTools only when xcode-select points to a missing path
if [[ -z "${DEVELOPER_DIR:-}" ]]; then
    ACTIVE_DEV="$(xcode-select -p 2>/dev/null || true)"
    if [[ -z "${ACTIVE_DEV}" || ! -d "${ACTIVE_DEV}" ]] && [[ -d "/Library/Developer/CommandLineTools" ]]; then
        export DEVELOPER_DIR="/Library/Developer/CommandLineTools"
    fi
fi

if [[ -n "${TARGET}" ]]; then
    CARGO_FLAGS+=("--target" "${TARGET}")
    TARGET_SUBDIR="${TARGET}/${PROFILE}"
else
    TARGET_SUBDIR="${PROFILE}"
fi

if [[ -n "${OFFLINE_FLAG}" ]]; then
    CARGO_FLAGS+=("${OFFLINE_FLAG}")
fi

VERSION="${MACBAR_VERSION:-}"
if [[ -z "${VERSION}" ]]; then
    VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "${ROOT_DIR}/Cargo.toml" | head -n 1)"
fi
VERSION="${VERSION#v}"

APP_DIR="${ROOT_DIR}/target/${TARGET_SUBDIR}/MacBar.app"
BIN_PATH="${ROOT_DIR}/target/${TARGET_SUBDIR}/MacBar"

echo "Building MacBar (${PROFILE}${TARGET:+, target=${TARGET}})..."
MACBAR_VERSION="${VERSION}" cargo build ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"} --manifest-path "${ROOT_DIR}/Cargo.toml"

echo "Packaging ${APP_DIR} (v${VERSION})..."
rm -rf "${APP_DIR}"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"

cp "${BIN_PATH}" "${APP_DIR}/Contents/MacOS/MacBar"
cp "${ROOT_DIR}/assets/Info.plist" "${APP_DIR}/Contents/Info.plist"
if [[ -f "${ROOT_DIR}/assets/AppIcon.icns" ]]; then
    cp "${ROOT_DIR}/assets/AppIcon.icns" "${APP_DIR}/Contents/Resources/AppIcon.icns"
fi
chmod +x "${APP_DIR}/Contents/MacOS/MacBar"

# Sync Info.plist version with Cargo.toml / release tag
if [[ -x "/usr/libexec/PlistBuddy" && -n "${VERSION}" ]]; then
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "${APP_DIR}/Contents/Info.plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${VERSION}" "${APP_DIR}/Contents/Info.plist"
fi

# Prefer a stable signing identity so macOS Accessibility & Input Monitoring
# permissions persist across rebuilds instead of being invalidated by ad-hoc CDHash changes.
SIGN_IDENTITY="$(printf '%s' "${MACBAR_SIGN_IDENTITY:-}" | tr -d '\r\n')"
if [[ -z "${SIGN_IDENTITY}" ]]; then
    if security find-identity -v -p codesigning 2>/dev/null | grep -q '"MacBar Release Signing"'; then
        SIGN_IDENTITY="MacBar Release Signing"
    elif security find-identity -v -p codesigning 2>/dev/null | grep -q '"MacBar Local Signing"'; then
        SIGN_IDENTITY="MacBar Local Signing"
    else
        DEV_ID="$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Apple Development:[^"]*\)".*/\1/p' | head -n 1 || true)"
        if [[ -n "${DEV_ID}" ]]; then
            SIGN_IDENTITY="${DEV_ID}"
        fi
    fi
fi

KEYCHAIN_ARGS=()
if [[ -n "${MACBAR_SIGN_KEYCHAIN:-}" ]]; then
    KEYCHAIN_ARGS=("--keychain" "${MACBAR_SIGN_KEYCHAIN}")
fi

if [[ -n "${SIGN_IDENTITY}" ]]; then
    echo "Signing MacBar.app with identity: ${SIGN_IDENTITY}"
    if [[ "${SIGN_IDENTITY}" == "Developer ID Application:"* ]]; then
        codesign --force --deep ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --options runtime --timestamp --sign "${SIGN_IDENTITY}" --identifier "com.trungking.macbar" "${APP_DIR}"
    else
        codesign --force --deep ${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"} --sign "${SIGN_IDENTITY}" --identifier "com.trungking.macbar" "${APP_DIR}"
    fi
else
    echo "Ad-hoc signing MacBar.app (tip: run ./scripts/setup-signing.sh once so Accessibility persists across rebuilds)..."
    codesign --force --deep --sign - --identifier "com.trungking.macbar" "${APP_DIR}"
fi

echo "Done! Launch with:"
echo "  open \"${APP_DIR}\""
