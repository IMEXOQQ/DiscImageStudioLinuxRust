#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="${ROOT_DIR}/dist"
APPDIR="${DIST_DIR}/DiscImageStudio.AppDir"
ARCH="$(uname -m)"
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "${ROOT_DIR}/Cargo.toml")"
if [ -z "${VERSION}" ]; then
    echo "Ошибка: не удалось прочитать версию workspace из Cargo.toml." >&2
    exit 1
fi

copy_burn_tool() {
    local name="$1"
    local src
    if ! src="$(command -v "$name")"; then
        return 1
    fi
    install -m 755 "$src" "${APPDIR}/usr/bin/${name}"

    # Bundle third-party shared libraries, but keep the platform's glibc and ELF loader.
    # Build on the oldest supported distribution so their ABI remains widely compatible.
    local lib base
    while IFS= read -r lib; do
        base="$(basename "$lib")"
        case "$base" in
            linux-vdso*|ld-linux*.so*|libc.so*|libm.so*|libmvec.so*|libpthread.so*|libdl.so*|librt.so*|libresolv.so*|libnsl.so*|libnss_*.so*|libanl.so*|libutil.so*)
                continue
                ;;
        esac
        if [ ! -e "${APPDIR}/usr/lib/${base}" ]; then
            install -m 755 "$(readlink -f "$lib")" "${APPDIR}/usr/lib/${base}"
        fi
    done < <(ldd "$src" | awk '$2 == "=>" && $3 ~ /^\// { print $3 }')

    local unresolved
    unresolved="$(LD_LIBRARY_PATH="${APPDIR}/usr/lib" ldd "${APPDIR}/usr/bin/${name}" | awk '/not found/ { print }')"
    if [ -n "$unresolved" ]; then
        printf 'Ошибка: не удалось разрешить библиотеки %s:\n%s\n' "$name" "$unresolved" >&2
        return 1
    fi
}

echo "[1/4] Сборка релизных бинарников..."
cargo build --release --manifest-path "${ROOT_DIR}/Cargo.toml" --workspace

echo "[2/4] Подготовка структуры AppDir (${APPDIR})..."
rm -rf "${APPDIR}"
mkdir -p "${APPDIR}/usr/bin" \
         "${APPDIR}/usr/lib" \
         "${APPDIR}/usr/share/applications" \
         "${APPDIR}/usr/share/icons/hicolor/256x256/apps" \
         "${APPDIR}/usr/share/metainfo"

install -m 755 "${ROOT_DIR}/target/release/disc-image-studio" "${APPDIR}/usr/bin/disc-image-studio"
install -m 755 "${ROOT_DIR}/target/release/disc-studio" "${APPDIR}/usr/bin/disc-studio"
install -m 644 "${ROOT_DIR}/assets/disc-image-studio.png" "${APPDIR}/disc-image-studio.png"
install -m 644 "${ROOT_DIR}/assets/disc-image-studio.png" "${APPDIR}/usr/share/icons/hicolor/256x256/apps/disc-image-studio.png"
install -m 644 "${ROOT_DIR}/packaging/io.github.imexoqq.DiscImageStudio.appdata.xml" "${APPDIR}/usr/share/metainfo/io.github.imexoqq.DiscImageStudio.appdata.xml"

echo "      Включение инструментов прожига и их библиотек..."
BUNDLED_BURN_TOOLS=()
for tool in growisofs mkisofs dvd+rw-mediainfo dvd+rw-format; do
    if ! copy_burn_tool "$tool"; then
        echo "Ошибка: ${tool} не найден. Установите dvd+rw-tools и mkisofs/cdrtools на сборочной системе." >&2
        exit 1
    fi
    BUNDLED_BURN_TOOLS+=("$tool")
done
CD_BACKEND_FOUND=0
for tool in cdrskin xorriso; do
    if copy_burn_tool "$tool"; then
        CD_BACKEND_FOUND=1
        BUNDLED_BURN_TOOLS+=("$tool")
    else
        echo "      ${tool} на сборочной системе не найден — пропускаем альтернативный CD-бэкенд."
    fi
done
if [ "$CD_BACKEND_FOUND" -eq 0 ]; then
    echo "Ошибка: нужен хотя бы один CD-бэкенд (cdrskin или xorriso) на сборочной системе." >&2
    exit 1
fi
printf '      В образ включены: %s\n' "${BUNDLED_BURN_TOOLS[*]}"

LICENSE_DIR="${APPDIR}/usr/share/doc/disc-image-studio"
mkdir -p "${LICENSE_DIR}"
install -m 644 "${ROOT_DIR}/packaging/third-party-notices.txt" "${LICENSE_DIR}/third-party-notices.txt"
for license in "${ROOT_DIR}/packaging/licenses/"*.txt; do
    install -m 644 "$license" "${LICENSE_DIR}/$(basename "$license")"
done

cat > "${APPDIR}/io.github.imexoqq.DiscImageStudio.desktop" << 'EOF'
[Desktop Entry]
Name=DiscImageStudio
GenericName=Disc Image Studio (Rust)
Comment=Disc artwork, calibration, and writing on CD/DVD/BD (LabelFlash / DiscT@2)
Exec=disc-image-studio
Icon=disc-image-studio
Terminal=false
Type=Application
Categories=AudioVideo;DiscBurning;
Keywords=disc;burn;dvd;cd;bluray;labelflash;calibration;
StartupWMClass=disc-image-studio
EOF
cp "${APPDIR}/io.github.imexoqq.DiscImageStudio.desktop" "${APPDIR}/usr/share/applications/io.github.imexoqq.DiscImageStudio.desktop"

cat > "${APPDIR}/AppRun" << 'EOF'
#!/usr/bin/env bash
HERE="$(dirname "$(readlink -f "${0}")")"
export PATH="${HERE}/usr/bin:${PATH}"
export LD_LIBRARY_PATH="${HERE}/usr/lib${LD_LIBRARY_PATH:+:${LD_LIBRARY_PATH}}"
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

OUT_APPIMAGE="${DIST_DIR}/DiscImageStudio-${VERSION}-${ARCH}.AppImage"
COMPAT_APPIMAGE="${DIST_DIR}/DiscImageStudio-${ARCH}.AppImage"
if [ -n "${TOOL}" ]; then
    ARCH="${ARCH}" "${TOOL}" "${APPDIR}" "${OUT_APPIMAGE}"
    ln -sfn "$(basename "${OUT_APPIMAGE}")" "${COMPAT_APPIMAGE}"
    sha256sum "${OUT_APPIMAGE}" > "${OUT_APPIMAGE}.sha256"
    echo "[4/4] Готово! AppImage собран: ${OUT_APPIMAGE}"
    echo "      SHA-256: ${OUT_APPIMAGE}.sha256"
    echo "      Симлинк совместимости: ${COMPAT_APPIMAGE}"
else
    echo "[4/4] AppDir собран: ${APPDIR}"
    echo "Внимание: appimagetool не найден в PATH или ./tools/."
    echo "Для финальной упаковки скачайте appimagetool-x86_64.AppImage и запустите:"
    echo "  ARCH=${ARCH} appimagetool \"${APPDIR}\" \"${OUT_APPIMAGE}\""
fi
