[Русская версия](Calibration-Guide.ru.md)

# Disc calibration guide

Calibration makes the artwork fit the physical boundaries of your disc (`R_in`, `R_out`) without unwanted spiral curvature or angular displacement. The result is a **user preset** that can be reused in projects.

Start the calibration wizard from the Home screen or the Presets window.

---

## Step 1 — Target (generate and burn the pattern)
Select the disc family (`CD`, `DVD`, `Blu-ray`) and one of three calibration patterns:

1. **`Coarse`**: three wide concentric bands (`B1..B6`). Determines approximate inner and outer writing radii `R_in` and `R_out`.
2. **`Boundary`**: a sinusoidal wave across the disc area. The S-curve allows precise measurement of angular rotation (`θ₀`) and refinement of `R_in / R_out`.
3. **`Fine`**: four cross arms at nominal angles `0°`, `90°`, `180°`, and `270°`, plus concentric rings. Even a small difference between actual and nominal track pitch bends these arms **into spirals**. Arm curvature determines the nonlinear track-pitch coefficients **`c1, c2, c3` (`pitch_linear`, `pitch_quadratic`, `pitch_cubic`)** and the precise radii.

Click **Generate target image** to create the `.iso`/`.wav`, then write it to a test disc on the same screen.

---

## Step 2 — Perspective (photo scale and tilt)
1. Photograph the burned disc from above, preferably with side lighting so the pattern lines have strong contrast, and load the photo.
2. Select the physical disc size: **`120 mm (R=60)`** or **`80 mm (R=40)`** *(the center hole is fixed at `R = 7.5 mm`)*.
3. Use automatic outline detection or place points manually:
   - **`OuterRim`** — place 3–8 points exactly on the outer disc edge;
   - **`CenterHole`** — place 3–8 points on the inner center-hole edge.
   - *Canvas controls*: left-click to add or drag a point, right-click to delete it, and use the mouse wheel to zoom toward the cursor.
4. Click **Straighten perspective and continue to tracing**: `rectify_disc_photo` computes a 7-DOF projective homography and converts the image into flat millimetre coordinates centered at `(0, 0)`.

---

## Step 3 — Trace (pattern-specific tools)
The tracing tool changes according to the selected target:

- **For `Coarse`**:
  - Enable **Keep B1..B6 points on the ray** and mark all six edges of the three visible bands along one radius from the center to the outer edge (at least four points are required).
  - Click **Calculate calibration** to update `R_in` and `R_out`.

- **For `Boundary`**:
  - Add segments and place a dense chain of points along the visible S-shaped boundary. Frequent points are especially important around sharp transitions.
  - Click **Calculate calibration**. The algorithm performs phase scanning and Levenberg–Marquardt optimization (`fit_boundary_curves`), updates `R_in`, `R_out`, and rotation, then draws orange calculated curves for comparison.

- **For `Fine`**:
  - Select each cross arm in turn and place points along its real, usually spiral-curved line from the center to the outer edge.
  - If necessary, enable **Cubic pitch (c1..c3)** in Advanced mode.
  - Click **Calculate calibration**. The solver updates `R_in`, `R_out`, and coefficients `c1, c2, c3`.

> You can switch between `Coarse`, `Boundary`, and `Fine` on the same rectified photo, refining parameters without repeating perspective correction.

---

## Step 4 — Preset
Review the final parameters (`R_in`, `R_out`, `c1..c3`), enter a preset name and an optional note such as the disc brand, then click **Save preset** or **Save and create a project with this preset**.
