[Русская версия](README.ru.md)

# WARNING!!! EXTREME VIBE CODING!!! USE IT IF YOU LIKE, BUT I BUILT IT PRIMARILY FOR MYSELF!!!

**Verified on a real DVD+RW: Coarse → Boundary → Fine calibration, image generation, and writing all work.**

<img src="images/Result.jpg" alt="Artwork written to a DVD+RW with DiscImageStudio" width="720">

*A real DVD+RW result after calibration. [Process and interface photos are in the wiki](wiki/Home.md#verified-on-dvd).*

# DiscImageStudio Rust (`disc-image-studio-rs`)

A cross-platform (Linux-native) implementation of **DiscImageStudio** in **100% Rust**: a physical generation engine, multilayer image editor, step-by-step optical and disc-geometry calibration, Readback simulator, safe writing engine, CLI (`disc-studio`), and native GUI (`disc-image-studio` built with `eframe` / `egui`).

Detailed documentation is split across pages in the [`wiki/`](./wiki/Home.md) directory. The primary documentation language is English; Russian versions are provided alongside with the `.ru.md` suffix.

---

## Key features

### 1. Separate interface modes and Linux settings (`disc-gui`)
- **Independent workspaces (`WorkspaceMode`)**:
  - **Launcher** — select media type (`CD`, `DVD`, `Blu-ray`) and a calibrated preset before starting a project, open the calibration wizard, browse recent projects, and check drive status.
  - **Project** — `1. Design` → `2. Generate` → `3. Write`.
  - **Calibration wizard** — an isolated four-step calibration cycle that saves a new user preset.
- **Draggable panel splitters**: draggable column borders (`split_columns_draggable`) with widths saved to `~/.config/disc-image-studio/app_settings.json`.
- **Themes and settings**: eight themes — `System (KDE/GTK)` (reads `~/.config/kdeglobals` and GTK `settings.ini`), `Breeze Dark / Light`, `Adwaita Dark / Light`, `Nord`, and `Catppuccin Mocha / Latte`, plus guides, transform-frame, and hover-to-enlarge preview options. The simple interface is enabled by default; **Advanced settings** expose the backend, FIFO, engineering flags, physical tests, and technical log.
- **Russian and English UI**: the application detects the system locale, selecting Russian for Russian locales and English for all other locales or when locale detection is unavailable. An explicit language choice is saved in `app_settings.json`; buttons, tooltips, file dialogs, and statuses are translated in both basic and advanced modes.

### 2. Multilayer PNG/JPG design and burn preview
- **Layer support (`ImageLayer` / `LoadedLayer`)**: stack multiple images (`PNG` with alpha transparency and `JPG`), reorder them (`↑` / `↓`), change visibility and opacity, and transform them with the mouse.
- **Per-layer and master tone controls**: each layer has its own `Brightness`, `Contrast`, and optional `Layer dithering/noise`, followed by master settings and burn simulation (`render_design_layers_preview`).
- **Automatic project migration**: opening an old project (`schema_version = 1` with one image) automatically converts the image into the first layer (`promote_legacy_image_if_needed`).

### 3. Accurate spiral physics and calibration (`disc_core::solver`)
- **Exact spiral geometry (`ExactSpiralGeometry`)**: solves $\frac{dr}{d\theta} = b(1 + c_1 x + c_2 x^2 + c_3 x^3)$ using Gauss–Legendre quadrature, adaptive Hermite segments, and Newton's method (`asinh`).
- **Perspective rectification (`PhotoRectify`)**: automatic placement of `6+6` control points (`suggest_photo_contours`), Pratt circle fitting (`fit_circle_pratt`), a 7-DOF projective homography (`rectify_disc_photo`), and photo resampling into millimetre coordinates (`rectify_rgba`) for `120 mm` and `80 mm` discs.
- **Specialized calibration solvers**:
  - `Coarse` — radial ray with `B1..B6` band edges (`solve_radii_from_coarse_bands`);
  - `Boundary` — S-curve tracing and a phase solver (`fit_boundary_curves`);
  - `Fine` — four spiral-curved cross arms (`0° / 90° / 180° / 270°`) and 5-DOF Levenberg–Marquardt fitting for $(R_{in}, R_{out}, c_1, c_2, c_3)$ (`fit_fine_cross_curves`).
- **Zoom to cursor (`apply_zoom_to_cursor`)**: the mouse wheel zooms toward the point under the cursor instead of the canvas center.

### 4. Disc writing with fixes for errors 252 and 5 (`disc-burn`)
- **Rewriting `DVD+RW` without a terminal (`code 252`)**: automatic `-use-the-force-luke=tty` and `-use-the-force-luke=notray` flags, no forced `-dvd-compat` for `DVD+RW`, simultaneous `stdout`/`stderr` reading, and `/proc/mounts` checks with an unmount action.
- **Diagnosis and recovery for error `5` (`stopping de-icing` / `BG Format: suspended`)**: detects `BG Format` via `dvd+rw-mediainfo`, offers **Prepare RW**, and provides **Full RW format** in Advanced mode (`format_rw_disc`).
- **Automatic write configuration**: **Choose automatically** safely compares configurations without writing to disc, accounts for speed diagnostics, applies a suitable option, and saves it to the preset.
- **Writing formats**:
  - **DVD (`disc_core::dvd`)**: ECMA-267 plus six `DvdReadCompatibilityMode` modes (`write-safe-light-v1` and others) and hybrid `ISO9660 + Joliet` (`--data-dir`, `--files-outer-ring`).
  - **CD (`disc_core::cd`)**: CIRC interleaving (109 frames), `.wav` / `.raw` + `.cue`, 2/4 tone levels, and Readback with deinterleaving.
  - **Blu-ray 25 GB (`disc_core::bluray`)**: clusters of 32 sectors and calibration/design ISO images.

---

## Repository structure

```text
disc-image-studio-rs/
├── Cargo.toml                  # Cargo workspace
├── AGENTS.md                   # Mandatory code verification rules (strict_qa_verifier)
├── README.md                   # General project description (English)
├── README.ru.md                # General project description (Russian)
├── install.sh                  # Release build and installation to ~/.local
├── assets/                     # Application icon
├── .agents/skills/             # strict-qa-verifier skill (logic and test audit)
├── wiki/                       # Project wiki; English .md and Russian .ru.md pages
│   ├── Home.md
│   ├── Design-Layers.md
│   ├── Calibration-Guide.md
│   └── Burning-And-Troubleshooting.md
└── crates/
    ├── disc-core/              # Core: geometry, layer compositing, ISO/WAV/BD, Readback, calibration
    ├── disc-burn/              # Drive/media detection, format_rw_disc, and BurnExecutor
    ├── disc-cli/               # `disc-studio` command-line utility
    └── disc-gui/               # Native `disc-image-studio` GUI (eframe / egui)
```

---

## Build, test, and run

### Requirements (Linux / Fedora / Ubuntu)
- Rust toolchain (`rustc` + `cargo`, edition 2024)
- For writing/formatting discs when installed with `install.sh`: `dvd+rw-tools` (`growisofs`, `dvd+rw-mediainfo`, `dvd+rw-format`) and/or `cdrskin` / `xorriso`
- **Writing tools are already bundled in the AppImage** together with the required third-party libraries, so no separate installation is needed. When building the package yourself, these tools must be present on the build system.
- Fallback file dialogs: `kdialog` or `zenity`

### Tests and release build
```bash
cd ~/disc-image-studio-rs
cargo test --workspace
cargo build --release --workspace
```

### Install into `~/.local/bin` and the application menu
```bash
cd ~/disc-image-studio-rs
chmod +x install.sh
./install.sh          # rebuild + install (or ./install.sh --no-build)
```
Installed files:
- GUI: `~/.local/bin/disc-image-studio` and launcher `~/.local/share/applications/disc-image-studio.desktop`
- CLI: `~/.local/bin/disc-studio`

### Build the versioned AppImage
```bash
./scripts/build_appimage.sh
# dist/DiscImageStudio-0.1.2-x86_64.AppImage
# dist/DiscImageStudio-0.1.2-x86_64.AppImage.sha256
```
The script reads the version from `Cargo.toml`, bundles the writing tools, creates a compatibility symlink `DiscImageStudio-x86_64.AppImage`, and writes a SHA-256 checksum. Verify it with `sha256sum -c dist/DiscImageStudio-0.1.2-x86_64.AppImage.sha256`.

### CLI quick start (`disc-studio`)
```bash
# Check the drive and inserted disc
disc-studio info

# List available presets
disc-studio presets

# Generate a DVD ISO with a hybrid file folder
disc-studio generate --family dvd --preset dvd-5-120mm --input art.png --data-dir ./files -o out.iso

# Readback simulation in PNG
disc-studio preview --readback out.iso -o check.png

# Dry-run or real writing with permission to overwrite RW media
disc-studio burn --input out.iso --dry-run
disc-studio burn --input out.iso --allow-overwrite
```

---

## Wiki navigation
- [Wiki: Home](wiki/Home.md)
- [Wiki: Multilayer design and burn preview](wiki/Design-Layers.md)
- [Wiki: Step-by-step calibration guide](wiki/Calibration-Guide.md)
- [Wiki: Writing on Linux, speeds, and errors 252 / 5](wiki/Burning-And-Troubleshooting.md)
