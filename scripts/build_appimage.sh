#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="${ROOT_DIR}/dist"
APPDIR="${DIST_DIR}/DiscImageStudio.AppDir"
ARCH="$(uname -m)"

echo "[1/4] Сборка релизных бинарников..."
cargo build --release --manifest-path "${ROOT_DIR}/Cargo.toml" --workspace

echo "[2/4] Подготовка структуры AppDir (${APPDIR})..."
rm -rf "${APPDIR}"
mkdir -p "${APPDIR}/usr/bin" \
         "${APPDIR}/usr/share/applications" \
         "${APPDIR}/usr/share/icons/hicolor/256x256/apps"

install -m 755 "${ROOT_DIR}/target/release/disc-image-studio" "${APPDIR}/usr/bin/disc-image-studio"
install -m 755 "${ROOT_DIR}/target/release/disc-studio" "${APPDIR}/usr/bin/disc-studio"
install -m 644 "${ROOT_DIR}/assets/disc-image-studio.png" "${APPDIR}/disc-image-studio.png"
install -m 644 "${ROOT_DIR}/assets/disc-image-studio.png" "${APPDIR}/usr/share/icons/hicolor/256x256/apps/disc-image-studio.png"

cat > "${APPDIR}/disc-image-studio.desktop" << 'EOF'
[Desktop Entry]
Name=DiscImageStudio
GenericName=Disc Image Studio (Rust)
Comment=Рисование на CD/DVD/BD (LabelFlash / DiscT@2), калибровка и прожиг
Exec=disc-image-studio
Icon=disc-image-studio
Terminal=false
Type=Application
Categories=AudioVideo;DiscBurning;Utility;
Keywords=disc;burn;dvd;cd;bluray;labelflash;calibration;
StartupWMClass=disc-image-studio
EOF
cp "${APPDIR}/disc-image-studio.desktop" "${APPDIR}/usr/share/applications/disc-image-studio.desktop"

cat > "${APPDIR}/AppRun" << 'EOF'
#!/usr/bin/env bash
HERE="$(dirname "$(readlink -f "${0}")")"
export PATH="${HERE}/usr/bin:${PATH}"
if [ "${1:-}" = "cli" ]; then
    shift
    exec "${HERE}/usr/bin/disc-studio" "$@"
fi
exec "${HERE}/usr/bin/disc-image-studio" "$@"
EOF
chmod +x "${APPDIR}/AppRun"

echo "[3/4] Упаковка AppImage..."
TOOL=""
if command -v appimagetool >/dev/null 2>&1; then
    TOOL="appimagetool"
elif [ -x "${ROOT_DIR}/tools/appimagetool-${ARCH}.AppImage" ]; then
    TOOL="${ROOT_DIR}/tools/appimagetool-${ARCH}.AppImage"
fi

OUT_APPIMAGE="${DIST_DIR}/DiscImageStudio-${ARCH}.AppImage"
if [ -n "${TOOL}" ]; then
    ARCH="${ARCH}" "${TOOL}" "${APPDIR}" "${OUT_APPIMAGE}"
    echo "[4/4] Готово! AppImage собран: ${OUT_APPIMAGE}"
else
    echo "[4/4] AppDir собран: ${APPDIR}"
    echo "Внимание: appimagetool не найден в PATH или ./tools/."
    echo "Для финальной упаковки скачайте appimagetool-x86_64.AppImage и запустите:"
    echo "  ARCH=${ARCH} appimagetool \"${APPDIR}\" \"${OUT_APPIMAGE}\""
fi
