#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${HOME}/.local/bin"
APPS_DIR="${HOME}/.local/share/applications"
ICON_DIR="${HOME}/.local/share/icons/hicolor/256x256/apps"

if [ "${1:-}" != "--no-build" ]; then
    echo "[1/4] Сборка релизных бинарников..."
    cargo build --release --manifest-path "${ROOT_DIR}/Cargo.toml" --workspace
else
    echo "[1/4] Пропуск сборки (--no-build), используем готовые релизные бинарники..."
fi

echo "[2/4] Удаление старого ярлыка и лаунчера DiscImageStudio..."
rm -f "${BIN_DIR}/discimagestudio"
rm -f "${APPS_DIR}/discimagestudio.desktop"
rm -f "${ICON_DIR}/discimagestudio.png"

echo "[3/4] Установка бинарников и иконки..."
mkdir -p "${BIN_DIR}" "${APPS_DIR}" "${ICON_DIR}"
install -m 755 "${ROOT_DIR}/target/release/disc-image-studio" "${BIN_DIR}/disc-image-studio"
install -m 755 "${ROOT_DIR}/target/release/disc-studio" "${BIN_DIR}/disc-studio"
install -m 644 "${ROOT_DIR}/assets/disc-image-studio.png" "${ICON_DIR}/disc-image-studio.png"

echo "[4/4] Создание записи в меню приложений..."
cat > "${APPS_DIR}/disc-image-studio.desktop" << EOF
[Desktop Entry]
Name=DiscImageStudio
GenericName=Disc Image Studio (Rust)
Comment=Запись изображений на поверхность CD/DVD/BD (LabelFlash / DiscT@2) и калибровка привода
Exec=${BIN_DIR}/disc-image-studio
Icon=${ICON_DIR}/disc-image-studio.png
Terminal=false
Type=Application
Categories=AudioVideo;DiscBurning;Utility;
Keywords=disc;burn;image;dvd;cd;bluray;labelflash;disct2;calibration;
StartupNotify=true
StartupWMClass=disc-image-studio
EOF

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "${APPS_DIR}" || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "${HOME}/.local/share/icons/hicolor" >/dev/null 2>&1 || true
fi
if command -v kbuildsycoca6 >/dev/null 2>&1; then
    kbuildsycoca6 >/dev/null 2>&1 || true
fi

echo "Готово!"
echo "  GUI: ${BIN_DIR}/disc-image-studio"
echo "  CLI: ${BIN_DIR}/disc-studio"
echo "  Меню: ${APPS_DIR}/disc-image-studio.desktop"
