[Русская версия](Home.ru.md)

# DiscImageStudio Wiki — Home

Welcome to the **DiscImageStudio Rust** documentation.

## Wiki pages
1. [Multilayer design (PNG/JPG) and burn preview](Design-Layers.md) — layers, transparency, brightness/noise controls, and hybrid discs.
2. [Disc calibration guide](Calibration-Guide.md) — step-by-step target creation, 7-DOF perspective rectification, `Coarse`, `Boundary`, `Fine`, and preset saving.
3. [Writing on Linux, speeds, and troubleshooting](Burning-And-Troubleshooting.md) — utilities (`growisofs`, `cdrskin`, `xorriso`), fixes for errors `252` and `5` (`de-icing`), speed selection, and the `disc-studio` CLI.

---

## Verified on DVD

The complete **Coarse → Boundary → Fine → generation → writing** cycle has been verified on a real DVD+RW (TSSTcorp TS-L633C, Verbatim MKM/A02 media).

<img src="../images/Result.jpg" alt="Artwork written to a DVD+RW" width="720">

<table>
<tr>
<td><img src="../images/design.png" alt="Layer editor and burn preview" width="420"></td>
<td><img src="../images/DiscPerpective.png" alt="Outer edge and center hole annotation" width="420"></td>
</tr>
<tr>
<td>Design and burn preview</td>
<td>Perspective rectification</td>
</tr>
<tr>
<td><img src="../images/CoarseCalibration.png" alt="Annotation of six Coarse edges" width="420"></td>
<td><img src="../images/burn.png" alt="DVD+RW writing with telemetry" width="420"></td>
</tr>
<tr>
<td>Coarse calibration</td>
<td>Writing with telemetry</td>
</tr>
</table>

---

## GUI architecture and workflow

The application has three separate states (`WorkspaceMode` in `crates/disc-gui/src/app.rs`) so that design, projects, and calibration do not interfere with one another:

1. **Launcher**
   - Select the media family (`CD`, `DVD`, `Blu-ray`) and preset, or match a preset to the inserted disc.
   - Start a new project **or** open the calibration wizard if the required preset does not exist yet.
   - Open `.discproj.json` files and recent projects.
2. **Project**
   - **1. Design**: a three-column editor on wide screens with draggable splitters, a layer list, and a live burn preview.
   - **2. Generate**: build an `.iso` (DVD/BD) or `.wav` + `.cue` (CD) and check the generated file with Readback.
   - **3. Write**: probe the drive, prepare RW media, automatically select a configuration, and write. Basic mode shows only essential actions; the technical log, backend, FIFO, and physical tests are available after enabling **Advanced settings**.
3. **Calibration wizard**
   - Four sequential steps: `1. Target` → `2. Perspective` → `3. Trace` → `4. Preset`.

## Settings and configuration files
Under **Language / Язык**, you can switch between Russian and English. The application detects the system locale on first launch: Russian locales select Russian, while all other locales and an unavailable locale fall back to English. Your explicit choice is preserved.

The selected language, theme, interface mode, and panel widths are saved automatically to:
`~/.config/disc-image-studio/app_settings.json`

User presets are stored in:
`~/.config/disc-image-studio-rs/user_presets.json`

Recent projects and the calibration wizard autosave are stored in the same directory:
`~/.config/disc-image-studio-rs/recent_projects.json` and `autosave_calibration.json`.

When a project or preset name already exists, the application adds a numeric suffix `(2)`, `(3)`, and so on. User preset IDs also remain unique after entries are deleted.

Themes (Settings): `System` (KDE `~/.config/kdeglobals` / GTK `settings.ini`), `Breeze Dark`, `Breeze Light`, `Adwaita Dark`, `Adwaita Light`, `Nord`, `Catppuccin Mocha`, and `Catppuccin Latte`.
