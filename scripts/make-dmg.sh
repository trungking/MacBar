#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_PATH="${1:-${ROOT_DIR}/target/release/MacBar.app}"
VERSION="${2:-}"
ARCH="${3:-$(uname -m)}"

if [[ ! -d "${APP_PATH}" ]]; then
    echo "Error: MacBar.app not found at ${APP_PATH}" >&2
    echo "Run ./scripts/bundle.sh first." >&2
    exit 1
fi

if [[ -z "${VERSION}" ]]; then
    VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "${ROOT_DIR}/Cargo.toml" | head -n 1)"
fi
VERSION="${VERSION#v}"

case "${ARCH}" in
    arm64|aarch64|aarch64-apple-darwin) ARCH_LABEL="arm64" ;;
    x86_64|x86_64-apple-darwin) ARCH_LABEL="x86_64" ;;
    universal) ARCH_LABEL="universal" ;;
    *) ARCH_LABEL="${ARCH}" ;;
esac

OUT_DIR="${ROOT_DIR}/dist"
mkdir -p "${OUT_DIR}"

DMG_NAME="MacBar-${VERSION}-${ARCH_LABEL}.dmg"
ZIP_NAME="MacBar-${VERSION}-${ARCH_LABEL}.zip"
DMG_PATH="${OUT_DIR}/${DMG_NAME}"
ZIP_PATH="${OUT_DIR}/${ZIP_NAME}"

STAGING_DIR="$(mktemp -d "${TMPDIR:-/tmp}/macbar-dmg.XXXXXX")"
trap 'rm -rf "${STAGING_DIR}"' EXIT

echo "Staging ${APP_PATH} for installer..."
ditto "${APP_PATH}" "${STAGING_DIR}/MacBar.app"
ln -s /Applications "${STAGING_DIR}/Applications"

echo "Creating ${DMG_PATH}..."
rm -f "${DMG_PATH}" "${ZIP_PATH}"
hdiutil create \
    -volname "MacBar ${VERSION}" \
    -srcfolder "${STAGING_DIR}" \
    -ov \
    -format UDZO \
    -imagekey zlib-level=9 \
    "${DMG_PATH}" >/dev/null

echo "Creating ${ZIP_PATH}..."
ditto -c -k --sequesterRsrc --keepParent "${STAGING_DIR}/MacBar.app" "${ZIP_PATH}"

echo "Generating SHA256SUMS.txt..."
(
    cd "${OUT_DIR}"
    shasum -a 256 "${DMG_NAME}" "${ZIP_NAME}" > SHA256SUMS.txt
)

echo "Release artifacts ready:"
ls -lh "${DMG_PATH}" "${ZIP_PATH}" "${OUT_DIR}/SHA256SUMS.txt"
