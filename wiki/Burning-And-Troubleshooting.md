[Русская версия](Burning-And-Troubleshooting.ru.md)

# Writing on Linux, speeds, and troubleshooting

The `disc-burn` module automatically checks mount state and RW media, then builds a safe command for `growisofs` (DVD/BD), `cdrskin` (CD), or `xorriso`.

---

## Common errors

### 1. `growisofs` error `252` (`FATAL: /dev/sr0 already carries isofs!`)
**Cause:** The rewritable `DVD+RW` already contains a filesystem, and the application is running without a terminal (`non-TTY`), so `growisofs` refuses to overwrite the disc without explicit permission.

**How the application handles it:**
- When a non-blank RW disc is detected, overwriting is enabled automatically and the application passes `-use-the-force-luke=tty`. In Advanced mode, you can control this manually with **Allow overwriting RW (-tty)**.
- If the disc is mounted by the file manager (`/proc/mounts`), an **Unmount** button appears at the top of the writing screen.
- The `-dvd-compat` flag is **not** forced for `DVD+RW` by default.

### 2. Error `5`: `WRITE@LBA=... SK=3h/WRITE ERROR` / `stopping de-icing`
**Cause:** Background formatting was interrupted on a `DVD+RW` / `BD-RE`. Basic mode shows **RW preparation required**; Advanced mode shows a red **`BG Format: suspended`** badge. When writing directly, `growisofs` starts synchronously formatting sectors (`de-icing`), speed drops to `0.2x–0.7x`, and a failure can abort writing with code `5`.

**Solution:**
1. Before writing, click **Prepare RW** (runs `dvd+rw-format` without wiping the entire capacity).
2. If the media is worn or preparation still fails, enable **Advanced settings** and run **Full RW format**. All data on the disc will be erased.

---

## Why writing on Linux may be slower than on Windows, and which speed to choose
1. **Auto mode** selects a moderate speed of approximately `4x–8x`, or the nearest supported value, to balance quality and time. Basic mode also provides **Fast**, **Slow**, and **Exact manual**.
2. **Automatic selection:** **Choose automatically** compares compatible configurations without writing to the disc, applies the recommended one, and saves it to the preset. Running it again after a slow write uses the detected slowdown.
3. **RW state (`de-icing`)**: background formatting on a partially formatted `DVD+RW` can reduce speed to `< 1x`. Preparing the RW disc before writing or using record-once **`DVD-R` / `DVD+R`** media avoids this limitation.
4. **Manual diagnostics:** Advanced mode can compare backends, run a physical measurement, select **`cdrskin`** or **`xorriso`** instead of **`growisofs`**, and enable verbose `cdrskin` output with `-v`. A live write test runs only after an explicit user action. The progress bar uses actual bytes written; FIFO and drive-buffer percentages are shown only as logs.

---

## `disc-studio` CLI reference

```bash
# Probe the drive, media information (BG Format, speeds), and preset suggestion
disc-studio info [--device /dev/sr0] [--json]

# List all built-in and user presets
disc-studio presets [--family dvd|cd|bd]

# Generate an image
disc-studio generate \
  --family <cd|dvd|bd> \
  [--preset <id>] \
  --input <image.png> \
  [--calib <coarse|boundary|fine>] \
  [--data-dir <folder> --volume-label NAME --files-outer-ring] \
  --output <out.iso|out.wav> [--cue <out.cue>] \
  [--dither 0.45] [--dither-algo blue-noise] [--brightness 0.0] [--contrast 1.0] [--srgb]

# Preview or Readback simulation in PNG
disc-studio preview --readback <image.iso|audio.wav> -o check.png [--dim 800]

# Write an image
disc-studio burn --input <file> [--device /dev/sr0] [--family dvd] [--speed 4] [--tool auto|growisofs|cdrskin|xorriso] [--allow-overwrite] [--dry-run]
```
