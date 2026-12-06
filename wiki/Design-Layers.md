[Русская версия](Design-Layers.ru.md)

# Multilayer design (PNG/JPG) and burn preview

The design editor combines a fast **GPU editing canvas** (color layer display) with an **asynchronous burn preview** that recalculates dithering and the tone curve in the background without blocking the interface.

---

## Working with layers
- Click **Add layer** on the left and choose **PNG/JPG image** or **Text**.
- **Multiple layers** and **PNG transparency (alpha channel)** are supported: transparent areas of upper layers reveal lower layers and the white disc background.
- Ordering and visibility:
  - Eye icon — show or hide a layer; hidden layers are excluded from the preview and generated image;
  - Drag a layer row onto another row to change its position in the stack, or use `↑ / ↓`;
  - Delete icon — remove a layer;
  - Clicking a layer in the list or on the canvas makes it active and displays its transform frame.

## Layer operations and canvas navigation
- Drag image files into the application; both file paths and dropped image bytes are supported. A highlighted drop hint confirms that the application has detected the files.
- **Duplicate** creates an independent copy. **Mirror X/Y** creates a mirrored copy, while the flip checkboxes change the active layer itself.
- **Copies in a circle** distributes 2–32 copies evenly by `360° / N`.
- Mouse wheel zooms the whole canvas toward the cursor; middle- or right-button drag pans it. Use the zoom buttons or **Reset view** to return to the default framing.
- Hovering over the burn preview shows an enlarged preview; clicking it opens a separate large window.

## Painting on a layer
- The active-layer **Paint on layer** selector provides a brush, eraser, line, and ring tool with adjustable millimetre size and dark/light color.
- Painting edits the actual RGBA buffer of the selected layer, so changes appear in the preview and generated ISO. Undo/redo works for paint gestures.

## Text layers
- **Add layer → Text** creates straight horizontal text by default. Multiple lines, a system font selected from installed TTF/OTF fonts, font size, and separate letter, word, and line spacing are supported.
- Enable **On an arc** in the active layer to bend the same text. **Automatic angle** derives the arc span from text length and radius, preserving physical letter size and spacing as the radius changes; manual angle and direction remain available.
- Straight text is cropped to its visible content. Arc text keeps a full disc-centered raster and scales around the disc center; visible glyph bounds are used only to draw a compact transform frame.
- On the editing canvas, text automatically switches between black and white to contrast with the theme. This affects only the GPU display texture, not the RGBA data used for preview and writing.
- The text is rasterized through `ab_glyph`, so it uses the same opacity, brightness, contrast, dithering, duplication, flip, preview, and writing pipeline as image layers.
- Projects using text remain schema 3. Existing arc-text projects without a saved layout continue to open in arc mode with their original angle.

## Layer transformation (Photoshop-style)
With the transform frame enabled:
- **Drag inside the frame** — change `offset_x_mm / offset_y_mm`.
- **Corner and side handles** — scale the layer (`scale`).
- **Top rotation handle** — rotate the layer (`rotation_deg`).
- **Right-click on the canvas** — flip the active layer horizontally or vertically without creating a copy.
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

> With **Enlarge preview on hover** enabled in Settings, hovering over the burn preview shows the full enlarged image for inspecting dither grain before writing.

## Hybrid disc (data + artwork)
For **DVD** and **Blu-ray**, the left panel includes a **Hybrid disc** card:
- Click the folder icon and choose a folder containing documents, photos, videos, or other files.
- Set the volume label (`volume_label`) and optionally enable **Files on outer ring**.
- During ISO generation (`generate_dvd_layers_iso` / `generate_bluray_layers_iso`), files are packed into an `ISO9660 + Joliet` filesystem and the remaining sectors are filled with your artwork.
