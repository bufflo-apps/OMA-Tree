#!/usr/bin/env bash
# Build Linux packages for OMA-Tree: deb, rpm, AppImage (+ Flatpak manifest).
# Usage: ./packaging/build-packages.sh [deb|rpm|appimage|flatpak|all]
set -euo pipefail
cd "$(dirname "$0")/.."
WHAT="${1:-all}"
command -v cargo >/dev/null || { echo "cargo가 없습니다. https://rustup.rs"; exit 1; }
if ! cargo tauri --version >/dev/null 2>&1; then
  echo "tauri-cli 설치 중 (처음 한 번만)..."
  cargo install tauri-cli --version "^2" --locked
fi
build_bundle() {
  echo "== $1 빌드 =="
  APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=1 cargo tauri build --bundles "$1"
}
case "$WHAT" in
  deb) build_bundle deb ;;
  rpm) build_bundle rpm ;;
  appimage) ./build-appimage.sh ;;
  flatpak)
    command -v flatpak-builder >/dev/null || { echo "flatpak-builder가 없습니다: sudo apt install flatpak-builder (또는 배포판 패키지)"; exit 1; }
    flatpak-builder --user --install --force-clean build-dir packaging/com.bufflo.bufflodisk.yml ;;
  all) build_bundle deb; build_bundle rpm; ./build-appimage.sh
       echo "Flatpak은 따로: ./packaging/build-packages.sh flatpak" ;;
  *) echo "사용법: $0 [deb|rpm|appimage|flatpak|all]"; exit 1 ;;
esac
echo "완성. 결과물은 src-tauri/target/release/bundle/ 아래에 있습니다."
