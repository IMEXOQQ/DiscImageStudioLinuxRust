[Русская версия](Design-Layers.ru.md)

# Multilayer design (PNG/JPG) and burn preview

The design editor combines a fast **GPU editing canvas** (color layer display) with an **asynchronous burn preview** that recalculates dithering and the tone curve in the background without blocking the interface.

---

## Working with layers
- Click **Add PNG/JPG** in the image-layer panel on the left.
- **Multiple layers** and **PNG transparency (alpha channel)** are supported: transparent areas of upper layers reveal lower layers and the white disc background.
- Ordering and visibility:
  - Eye icon — show or hide a layer; hidden layers are excluded from the preview and generated image;
  - `↑ / ↓` — move a layer up or down in the stack;
  - Delete icon — remove a layer;
  - Clicking a layer in the list or on the canvas makes it active and displays its transform frame.

## Layer transformation (Photoshop-style)
With the transform frame enabled:
- **Drag inside the frame** — change `offset_x_mm / offset_y_mm`.
- **Corner and side handles** — scale the layer (`scale`).
- **Top rotation handle** — rotate the layer (`rotation_deg`).
- **Mouse wheel** — zoom the canvas **toward the cursor position**.
- Long layer names are shortened visually to avoid overlapping the action buttons; the full path remains available in the tooltip.

## Per-layer and master tone/noise controls
Controls are split into two levels (`composite_layers_at` in `crates/disc-core/src/params.rs`):

1. **Active-layer settings** *(left column)*:
   - `Opacity` — `0.00..1.00`;
   - Layer-specific `Brightness` and `Contrast`;
   - `Custom layer dithering/noise` — optional algorithm and noise-strength override in Advanced mode; otherwise, the layer uses master settings;
   - `Invert`, `Keep aspect`, and transform reset.

2. **Master tone and dithering** *(right column below the preview)*:
   - **Dithering algorithm**: choose the error/noise distribution algorithm from `DitherAlgorithm::ALL`;
   - **Noise strength (`dither_strength`)**: `0.0` produces clean thresholds without grain, while `0.25..0.60` produces smooth midtones;
   - **Master brightness**, **Master contrast**, and **sRGB gamma**;
   - Special flags: `Invert BD reflectivity` (Blu-ray), `CD CIRC interleaving`, and `.cue` creation (CD).

> With the magnifier enabled in Settings, hovering over the burn preview opens a **3× loupe** for inspecting dither grain before writing.

## Hybrid disc (data + artwork)
For **DVD** and **Blu-ray**, the left panel includes a **Hybrid disc** card:
- Click the folder icon and choose a folder containing documents, photos, videos, or other files.
- Set the volume label (`volume_label`) and optionally enable **Files on outer ring**.
- During ISO generation (`generate_dvd_layers_iso` / `generate_bluray_layers_iso`), files are packed into an `ISO9660 + Joliet` filesystem and the remaining sectors are filled with your artwork.
