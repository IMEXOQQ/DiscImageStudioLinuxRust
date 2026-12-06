use std::f64::consts::PI;

use disc_core::solver::{BandEdgePoint, CircleFit, CurvePointError, CurveTraceSegment};
use disc_core::ImageLayer;
use eframe::egui::epaint::{Mesh, Vertex};
use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, PointerButton, Pos2, Rect, Sense, Shape, Stroke,
    TextureHandle, Vec2,
};

use crate::i18n::tr;
use crate::theme::ThemePalette;

#[derive(Debug, Clone, Copy, PartialEq)]
enum TransformDragMode {
    Move {
        start_offset_x: f64,
        start_offset_y: f64,
        start_pointer: Pos2,
    },
    Scale {
        start_scale: f64,
        start_dist: f32,
        center_screen: Pos2,
    },
    Rotate {
        start_rot_deg: f64,
        start_angle_rad: f64,
        center_screen: Pos2,
    },
}

#[derive(Debug, Clone)]
pub struct DesignCanvasState {
    drag: Option<TransformDragMode>,
    pub is_interacting: bool,
    pub zoom: f32,
    pub pan: Vec2,
}

impl Default for DesignCanvasState {
    fn default() -> Self {
        Self {
            drag: None,
            is_interacting: false,
            zoom: 1.0,
            pan: Vec2::ZERO,
        }
    }
}

pub struct LayerDrawItem<'a> {
    pub tex: Option<&'a TextureHandle>,
    pub img_size: (usize, usize),
    pub frame_bounds: Option<(u32, u32, u32, u32)>,
    pub layer: &'a ImageLayer,
}

pub struct DesignCanvasOutcome {
    pub transform_changed: bool,
    pub selected_layer_id: Option<String>,
}

fn layer_quad_screen(
    layer: &ImageLayer,
    img_size: (usize, usize),
    frame_bounds: Option<(u32, u32, u32, u32)>,
    sampling_outer_mm: f64,
    disc_center: Pos2,
    px_per_mm: f32,
) -> [Pos2; 4] {
    let tr = &layer.transform;
    let sc = if tr.scale > 0.001 && tr.scale.is_finite() {
        tr.scale
    } else {
        1.0
    };
    let (min_x, min_y, max_x, max_y) = frame_bounds.unwrap_or((
        0,
        0,
        img_size.0.saturating_sub(1) as u32,
        img_size.1.saturating_sub(1) as u32,
    ));
    let to_mm = |x: u32, y: u32| {
        if tr.keep_aspect && img_size.0 > 0 && img_size.1 > 0 {
            let max_span = (img_size.0.max(img_size.1) as f64 - 1.0).max(1.0);
            let cx = (img_size.0 as f64 - 1.0) * 0.5;
            let cy = (img_size.1 as f64 - 1.0) * 0.5;
            let half_span = max_span * 0.5;
            (
                (x as f64 - cx) / half_span * sampling_outer_mm * sc,
                (y as f64 - cy) / half_span * sampling_outer_mm * sc,
            )
        } else {
            let width = (img_size.0 as f64 - 1.0).max(1.0);
            let height = (img_size.1 as f64 - 1.0).max(1.0);
            (
                (x as f64 / width * 2.0 - 1.0) * sampling_outer_mm * sc,
                (y as f64 / height * 2.0 - 1.0) * sampling_outer_mm * sc,
            )
        }
    };
    let (left, top) = to_mm(min_x, min_y);
    let (right, bottom) = to_mm(max_x, max_y);
    let rot_rad = tr.rotation_deg.to_radians();
    let cos_r = rot_rad.cos();
    let sin_r = rot_rad.sin();
    let to_scr = |lx: f64, ly: f64| -> Pos2 {
        let x_mm = tr.offset_x_mm + lx * cos_r - ly * sin_r;
        let y_mm = tr.offset_y_mm + lx * sin_r + ly * cos_r;
        Pos2::new(
            disc_center.x + (x_mm as f32) * px_per_mm,
            disc_center.y + (y_mm as f32) * px_per_mm,
        )
    };

    [
        to_scr(left, top),
        to_scr(right, top),
        to_scr(right, bottom),
        to_scr(left, bottom),
    ]
}

fn point_in_quad(pt: Pos2, q: &[Pos2; 4]) -> bool {
    let mut pos = 0;
    let mut neg = 0;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let cross = (b.x - a.x) * (pt.y - a.y) - (b.y - a.y) * (pt.x - a.x);
        if cross > 0.0 {
            pos += 1;
        } else if cross < 0.0 {
            neg += 1;
        }
    }
    pos == 4 || neg == 4
}

#[allow(clippy::too_many_arguments)]
pub fn draw_multilayer_design_canvas(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    layers: &[LayerDrawItem<'_>],
    selected_idx: Option<usize>,
    active_layer_mut: Option<&mut ImageLayer>,
    inner_radius_mm: f64,
    outer_radius_mm: f64,
    sampling_outer_mm: f64,
    show_guides: bool,
    show_transform_box: bool,
    state: &mut DesignCanvasState,
) -> DesignCanvasOutcome {
    let mut outcome = DesignCanvasOutcome {
        transform_changed: false,
        selected_layer_id: None,
    };

    let avail = ui.available_size();
    let height = avail.y.max(260.0);
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(avail.x.max(220.0), height), Sense::click_and_drag());

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, pal.canvas_bg);

    let view_outer_mm = if outer_radius_mm <= 42.0 { 40.0 } else { 60.0 };
    let sq_side = (rect.width().min(rect.height()) - 28.0).max(160.0);
    let disc_center = rect.center() + state.pan;
    let px_per_mm = sq_side / (2.0 * view_outer_mm as f32) * state.zoom.clamp(0.2, 8.0);

    let disc_outer_px = (view_outer_mm as f32) * px_per_mm;
    let hub_hole_px = 7.5_f32 * px_per_mm;
    let hub_ring_px = 16.5_f32 * px_per_mm;
    let burn_inner_px = (inner_radius_mm as f32) * px_per_mm;
    let burn_outer_px = (outer_radius_mm as f32) * px_per_mm;

    painter.circle_filled(disc_center, disc_outer_px, pal.disc_body);

    let mut active_quad_and_size: Option<([Pos2; 4], (usize, usize))> = None;
    let mut all_quads: Vec<(usize, [Pos2; 4])> = Vec::with_capacity(layers.len());

    // 1. Render all visible layers bottom-to-top using GPU textured meshes (PNG transparency respected!)
    let mut any_visible = false;
    for (idx, item) in layers.iter().enumerate() {
        if !item.layer.visible || item.layer.opacity <= 0.001 {
            continue;
        }
        any_visible = true;
        let mesh_corners = layer_quad_screen(
            item.layer,
            item.img_size,
            None,
            sampling_outer_mm,
            disc_center,
            px_per_mm,
        );
        let frame_corners = layer_quad_screen(
            item.layer,
            item.img_size,
            item.frame_bounds,
            sampling_outer_mm,
            disc_center,
            px_per_mm,
        );
        all_quads.push((idx, frame_corners));
        if Some(idx) == selected_idx {
            active_quad_and_size = Some((frame_corners, item.img_size));
        }
        if let Some(texture) = item.tex {
            let mut mesh = Mesh::with_texture(texture.id());
            let left = if item.layer.transform.flip_x { 1.0 } else { 0.0 };
            let right = if item.layer.transform.flip_x { 0.0 } else { 1.0 };
            let top = if item.layer.transform.flip_y { 1.0 } else { 0.0 };
            let bottom = if item.layer.transform.flip_y { 0.0 } else { 1.0 };
            let uvs = [
                Pos2::new(left, top),
                Pos2::new(right, top),
                Pos2::new(right, bottom),
                Pos2::new(left, bottom),
            ];
            let alpha = (item.layer.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
            let b_factor = (1.0 + item.layer.brightness / 128.0).clamp(0.45, 1.45);
            let tint_v = (255.0 * b_factor).clamp(90.0, 255.0) as u8;
            let tint = Color32::from_rgba_unmultiplied(tint_v, tint_v, tint_v, alpha);
            for i in 0..4 {
                mesh.vertices.push(Vertex {
                    pos: mesh_corners[i],
                    uv: uvs[i],
                    color: tint,
                });
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            painter.add(Shape::mesh(mesh));
        }
    }

    if !any_visible {
        painter.text(
            disc_center - Vec2::new(0.0, hub_hole_px + 22.0),
            egui::Align2::CENTER_CENTER,
            tr("Добавьте слой (PNG с альфа-фоном или JPG)"),
            egui::FontId::proportional(14.0),
            pal.text_muted,
        );
    }

    // 2. Non-burnable zone masks
    draw_annulus(&painter, disc_center, disc_outer_px, sq_side * 1.4, pal.disc_inactive);
    if burn_outer_px < disc_outer_px - 1.0 {
        draw_annulus(&painter, disc_center, burn_outer_px, disc_outer_px, pal.disc_inactive);
    }
    if burn_inner_px > hub_ring_px + 1.0 {
        draw_annulus(&painter, disc_center, hub_ring_px, burn_inner_px, pal.disc_inactive);
    }
    painter.circle_filled(disc_center, hub_ring_px, pal.disc_body.gamma_multiply(0.92));
    painter.circle_filled(disc_center, hub_hole_px, pal.disc_hole);

    // 3. Guides
    if show_guides {
        let rim_stroke = Stroke::new(1.4_f32, pal.border);
        painter.circle_stroke(disc_center, disc_outer_px, rim_stroke);
        painter.circle_stroke(disc_center, hub_ring_px, rim_stroke);
        painter.circle_stroke(disc_center, hub_hole_px, rim_stroke);
        painter.circle_stroke(
            disc_center,
            burn_inner_px,
            Stroke::new(1.3_f32, pal.accent.gamma_multiply(0.85)),
        );
        painter.circle_stroke(
            disc_center,
            burn_outer_px,
            Stroke::new(1.3_f32, pal.accent.gamma_multiply(0.85)),
        );
        let cross_col = Color32::from_rgba_unmultiplied(
            pal.text_muted.r(),
            pal.text_muted.g(),
            pal.text_muted.b(),
            120,
        );
        painter.line_segment(
            [disc_center - Vec2::new(12.0, 0.0), disc_center + Vec2::new(12.0, 0.0)],
            Stroke::new(1.0_f32, cross_col),
        );
        painter.line_segment(
            [disc_center - Vec2::new(0.0, 12.0), disc_center + Vec2::new(0.0, 12.0)],
            Stroke::new(1.0_f32, cross_col),
        );
    }

    // 4. Photoshop Transform box on active layer
    let pointer_pos = ui.input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()));
    let primary_down = ui.input(|i| i.pointer.primary_down());
    let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
    let shift_held = ui.input(|i| i.modifiers.shift);
    let alt_held = ui.input(|i| i.modifiers.alt);

    if state.drag.is_none()
        && (resp.dragged_by(PointerButton::Middle) || resp.dragged_by(PointerButton::Secondary))
    {
        state.pan += resp.drag_delta();
    }

    if let (Some(active_layer), Some((corners, _))) = (active_layer_mut, active_quad_and_size) {
        resp.context_menu(|ui| {
            ui.label(egui::RichText::new(&active_layer.name).strong());
            ui.separator();
            if ui.button(tr("Отразить по горизонтали")).clicked() {
                active_layer.transform.flip_x = !active_layer.transform.flip_x;
                outcome.transform_changed = true;
                ui.close();
            }
            if ui.button(tr("Отразить по вертикали")).clicked() {
                active_layer.transform.flip_y = !active_layer.transform.flip_y;
                outcome.transform_changed = true;
                ui.close();
            }
        });

        let tr = &mut active_layer.transform;
        let img_center_screen = Pos2::new(
            disc_center.x + (tr.offset_x_mm as f32) * px_per_mm,
            disc_center.y + (tr.offset_y_mm as f32) * px_per_mm,
        );
        let top_mid = corners[0].lerp(corners[1], 0.5);
        let edge_mids = [
            top_mid,
            corners[1].lerp(corners[2], 0.5),
            corners[2].lerp(corners[3], 0.5),
            corners[3].lerp(corners[0], 0.5),
        ];
        let top_outward = {
            let v = corners[1] - corners[0];
            let n = Vec2::new(v.y, -v.x);
            if n.length_sq() > 1e-4 {
                n.normalized()
            } else {
                Vec2::new(0.0, -1.0)
            }
        };
        let rot_handle_pos = top_mid + top_outward * 22.0;

        if show_transform_box {
            let box_stroke = Stroke::new(1.5_f32, pal.accent);
            for i in 0..4 {
                painter.line_segment([corners[i], corners[(i + 1) % 4]], box_stroke);
            }
            painter.line_segment([top_mid, rot_handle_pos], box_stroke);
            for &c in &corners {
                let hrect = Rect::from_center_size(c, Vec2::splat(9.0));
                painter.rect(
                    hrect,
                    CornerRadius::same(2),
                    Color32::WHITE,
                    Stroke::new(1.5_f32, pal.accent),
                    egui::StrokeKind::Outside,
                );
            }
            for &m in &edge_mids {
                let hrect = Rect::from_center_size(m, Vec2::splat(7.0));
                painter.rect(
                    hrect,
                    CornerRadius::same(1),
                    Color32::WHITE,
                    Stroke::new(1.3_f32, pal.accent),
                    egui::StrokeKind::Outside,
                );
            }
            painter.circle(
                rot_handle_pos,
                6.0,
                pal.accent,
                Stroke::new(1.5_f32, Color32::WHITE),
            );
            painter.circle(
                img_center_screen,
                3.5,
                pal.warning,
                Stroke::new(1.0_f32, Color32::BLACK),
            );
        }

        if let Some(pos) = pointer_pos {
            if resp.hovered() && state.drag.is_none() && show_transform_box {
                if pos.distance(rot_handle_pos) <= 11.0 {
                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                } else if corners.iter().any(|c| pos.distance(*c) <= 10.0) {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe);
                } else if edge_mids.iter().any(|m| pos.distance(*m) <= 9.0) {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
                } else {
                    ui.ctx().set_cursor_icon(CursorIcon::Move);
                }
            }
        }

        if primary_pressed && resp.hovered() {
            if let Some(pos) = pointer_pos {
                if show_transform_box && pos.distance(rot_handle_pos) <= 12.0 {
                    let ang =
                        (pos.y - img_center_screen.y).atan2(pos.x - img_center_screen.x) as f64;
                    state.drag = Some(TransformDragMode::Rotate {
                        start_rot_deg: tr.rotation_deg,
                        start_angle_rad: ang,
                        center_screen: img_center_screen,
                    });
                } else if show_transform_box
                    && (corners.iter().any(|c| pos.distance(*c) <= 11.0)
                        || edge_mids.iter().any(|m| pos.distance(*m) <= 10.0))
                {
                    let d = pos.distance(img_center_screen).max(12.0);
                    state.drag = Some(TransformDragMode::Scale {
                        start_scale: tr.scale,
                        start_dist: d,
                        center_screen: img_center_screen,
                    });
                } else {
                    state.drag = Some(TransformDragMode::Move {
                        start_offset_x: tr.offset_x_mm,
                        start_offset_y: tr.offset_y_mm,
                        start_pointer: pos,
                    });
                }
            }
        }

        if primary_down {
            if let (Some(mode), Some(pos)) = (state.drag, pointer_pos) {
                state.is_interacting = true;
                match mode {
                    TransformDragMode::Move {
                        start_offset_x,
                        start_offset_y,
                        start_pointer,
                    } => {
                        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                        let delta = pos - start_pointer;
                        let mut nx = start_offset_x + (delta.x / px_per_mm) as f64;
                        let mut ny = start_offset_y + (delta.y / px_per_mm) as f64;
                        if !alt_held {
                            if nx.abs() < 0.75 {
                                nx = 0.0;
                                painter.line_segment(
                                    [
                                        disc_center - Vec2::new(0.0, disc_outer_px),
                                        disc_center + Vec2::new(0.0, disc_outer_px),
                                    ],
                                    Stroke::new(1.0_f32, pal.warning),
                                );
                            }
                            if ny.abs() < 0.75 {
                                ny = 0.0;
                                painter.line_segment(
                                    [
                                        disc_center - Vec2::new(disc_outer_px, 0.0),
                                        disc_center + Vec2::new(disc_outer_px, 0.0),
                                    ],
                                    Stroke::new(1.0_f32, pal.warning),
                                );
                            }
                        }
                        tr.offset_x_mm = nx.clamp(-65.0, 65.0);
                        tr.offset_y_mm = ny.clamp(-65.0, 65.0);
                        outcome.transform_changed = true;
                    }
                    TransformDragMode::Scale {
                        start_scale,
                        start_dist,
                        center_screen,
                    } => {
                        ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe);
                        let cur_dist = pos.distance(center_screen).max(6.0);
                        let ratio = (cur_dist / start_dist) as f64;
                        tr.scale = (start_scale * ratio).clamp(0.08, 6.0);
                        outcome.transform_changed = true;
                    }
                    TransformDragMode::Rotate {
                        start_rot_deg,
                        start_angle_rad,
                        center_screen,
                    } => {
                        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                        let cur_ang =
                            (pos.y - center_screen.y).atan2(pos.x - center_screen.x) as f64;
                        let mut delta_deg = (cur_ang - start_angle_rad) * (180.0 / PI);
                        while delta_deg > 180.0 {
                            delta_deg -= 360.0;
                        }
                        while delta_deg < -180.0 {
                            delta_deg += 360.0;
                        }
                        let mut new_deg = start_rot_deg + delta_deg;
                        while new_deg > 180.0 {
                            new_deg -= 360.0;
                        }
                        while new_deg < -180.0 {
                            new_deg += 360.0;
                        }
                        if shift_held {
                            new_deg = (new_deg / 15.0).round() * 15.0;
                        }
                        tr.rotation_deg = new_deg.clamp(-180.0, 180.0);
                        outcome.transform_changed = true;
                    }
                }
            }
        } else {
            state.drag = None;
            state.is_interacting = false;
        }

        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.1 {
                ui.input_mut(|i| {
                    i.smooth_scroll_delta.y = 0.0;
                    i.raw_scroll_delta.y = 0.0;
                });
                let factor = (1.0 + scroll * 0.0018).clamp(0.85, 1.18);
                apply_zoom_to_cursor(
                    &mut state.zoom,
                    &mut state.pan,
                    factor,
                    sq_side / (2.0 * view_outer_mm as f32),
                    egui::vec2(2.0 * view_outer_mm as f32, 2.0 * view_outer_mm as f32),
                    rect.center(),
                    pointer_pos.unwrap_or_else(|| rect.center()),
                );
            }
        }

        if resp.clicked_by(PointerButton::Primary) {
            if let Some(click_pos) = resp.interact_pointer_pos() {
                if !point_in_quad(click_pos, &corners) {
                    // Topmost layer under cursor takes selection
                    for (idx, q) in all_quads.iter().rev() {
                        if point_in_quad(click_pos, q) {
                            outcome.selected_layer_id = Some(layers[*idx].layer.id.clone());
                            break;
                        }
                    }
                }
            }
        }

        painter.text(
            rect.left_top() + Vec2::new(10.0, 8.0),
            egui::Align2::LEFT_TOP,
            crate::tf!("{} • {:.2}× • {:.1}° • ({:+.1}, {:+.1}) мм","{} • {:.2}× • {:.1}° • ({:+.1}, {:+.1}) mm",
                active_layer.name, tr.scale, tr.rotation_deg, tr.offset_x_mm, tr.offset_y_mm
            ),
            egui::FontId::proportional(11.5),
            pal.text_primary,
        );
    } else {
        state.drag = None;
        state.is_interacting = false;
    }

    painter.text(
        rect.left_bottom() + Vec2::new(10.0, -7.0),
        egui::Align2::LEFT_BOTTOM,
        tr("Перетаск: сдвиг • Углы: масштаб • Верхний маркер: поворот • Колёсико: зум • ПКМ: отражение"),
        egui::FontId::proportional(11.0),
        pal.text_muted,
    );

    outcome
}

fn draw_annulus(
    painter: &egui::Painter,
    center: Pos2,
    r_inner: f32,
    r_outer: f32,
    color: Color32,
) {
    if r_outer <= r_inner + 0.5 || color.a() == 0 {
        return;
    }
    const SEGMENTS: usize = 72;
    let mut mesh = Mesh::default();
    for i in 0..=SEGMENTS {
        let a = (i as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
        let (sa, ca) = a.sin_cos();
        mesh.vertices.push(Vertex {
            pos: Pos2::new(center.x + r_inner * ca, center.y + r_inner * sa),
            uv: Pos2::ZERO,
            color,
        });
        mesh.vertices.push(Vertex {
            pos: Pos2::new(center.x + r_outer * ca, center.y + r_outer * sa),
            uv: Pos2::ZERO,
            color,
        });
    }
    for i in 0..SEGMENTS {
        let b = (i * 2) as u32;
        mesh.add_triangle(b, b + 1, b + 2);
        mesh.add_triangle(b + 1, b + 3, b + 2);
    }
    painter.add(Shape::mesh(mesh));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhotoContourKind {
    OuterRim,
    CenterHole,
}

impl PhotoContourKind {
    pub fn label_ru(self) -> &'static str {
        match self {
            PhotoContourKind::OuterRim => tr("Внешний край диска"),
            PhotoContourKind::CenterHole => tr("Центральное отверстие"),
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            PhotoContourKind::OuterRim => Color32::from_rgb(56, 189, 248),
            PhotoContourKind::CenterHole => Color32::from_rgb(245, 158, 11),
        }
    }
}

pub struct PhotoCanvasState {
    pub zoom: f32,
    pub pan: Vec2,
    pub dragging_idx: Option<(usize, usize)>,
    pub selected_idx: Option<(usize, usize)>,
    pub pressed_existing: bool,
    pub show_loupe: bool,
}

impl Default for PhotoCanvasState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: Vec2::ZERO,
            dragging_idx: None,
            selected_idx: None,
            pressed_existing: false,
            show_loupe: true,
        }
    }
}

/// Step 2 Canvas: Clean few-point contour placement/dragging on raw photo for scale & perspective!
#[allow(clippy::too_many_arguments)]
pub fn draw_photo_contour_canvas(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    tex: Option<&TextureHandle>,
    img_size: (usize, usize),
    state: &mut PhotoCanvasState,
    active_ring: PhotoContourKind,
    outer_pts: &mut Vec<(f64, f64)>,
    hole_pts: &mut Vec<(f64, f64)>,
    outer_fit: Option<CircleFit>,
    hole_fit: Option<CircleFit>,
    show_circle_fits: bool,
) -> bool {
    let mut changed = false;
    let avail = ui.available_size();
    let height = avail.y.max(300.0);
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(avail.x.max(240.0), height), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, pal.canvas_bg);

    let Some(texture) = tex else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            tr("Загрузите фото или скан диска"),
            egui::FontId::proportional(14.0),
            pal.text_muted,
        );
        return false;
    };
    if img_size.0 == 0 || img_size.1 == 0 {
        return false;
    }

    let img_w = img_size.0 as f32;
    let img_h = img_size.1 as f32;
    let fit_scale = ((rect.width() - 20.0) / img_w)
        .min((rect.height() - 36.0) / img_h)
        .max(0.05);

    handle_pan_and_zoom(ui, &resp, rect, state, fit_scale, egui::vec2(img_w, img_h));

    let draw_scale = fit_scale * state.zoom;
    let draw_size = egui::vec2(img_w * draw_scale, img_h * draw_scale);
    let top_left = rect.center() - draw_size * 0.5 + state.pan;
    painter.image(
        texture.id(),
        Rect::from_min_size(top_left, draw_size),
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );

    let to_screen = |px: f64, py: f64| -> Pos2 {
        Pos2::new(top_left.x + (px as f32) * draw_scale, top_left.y + (py as f32) * draw_scale)
    };
    let to_image = |pos: Pos2| -> (f64, f64) {
        (((pos.x - top_left.x) / draw_scale) as f64, ((pos.y - top_left.y) / draw_scale) as f64)
    };

    if show_circle_fits {
        if let Some(c) = outer_fit {
            painter.circle_stroke(
                to_screen(c.cx, c.cy),
                (c.r as f32) * draw_scale,
                Stroke::new(1.6_f32, PhotoContourKind::OuterRim.color()),
            );
        }
        if let Some(c) = hole_fit {
            painter.circle_stroke(
                to_screen(c.cx, c.cy),
                (c.r as f32) * draw_scale,
                Stroke::new(1.6_f32, PhotoContourKind::CenterHole.color()),
            );
        }
    }

    let hit_fn = |cursor: Pos2, o: &[(f64, f64)], h: &[(f64, f64)]| -> Option<(usize, usize)> {
        let mut best: Option<(f32, usize, usize)> = None;
        let groups = match active_ring {
            PhotoContourKind::OuterRim => [(0usize, o), (1usize, h)],
            PhotoContourKind::CenterHole => [(1usize, h), (0usize, o)],
        };
        for (g, pts) in groups {
            for (idx, &(px, py)) in pts.iter().enumerate() {
                let d = cursor.distance(Pos2::new(
                    top_left.x + (px as f32) * draw_scale,
                    top_left.y + (py as f32) * draw_scale,
                ));
                if d <= 13.0 && best.map(|(bd, _, _)| d < bd).unwrap_or(true) {
                    best = Some((d, g, idx));
                }
            }
        }
        best.map(|(_, g, i)| (g, i))
    };

    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let hovered = state
        .dragging_idx
        .or_else(|| if resp.hovered() { hover_pos.and_then(|p| hit_fn(p, outer_pts, hole_pts)) } else { None });
    update_cursor_for_points(ui, &resp, hovered.is_some(), state.dragging_idx.is_some());

    for (g_idx, pts, kind, prefix) in [
        (0usize, outer_pts.as_slice(), PhotoContourKind::OuterRim, "O"),
        (1usize, hole_pts.as_slice(), PhotoContourKind::CenterHole, "H"),
    ] {
        let col = kind.color();
        for (idx, &(px, py)) in pts.iter().enumerate() {
            let scr = to_screen(px, py);
            let act = hovered == Some((g_idx, idx));
            let is_sel = state.selected_idx == Some((g_idx, idx));
            let r = if act || is_sel { 6.5 } else { 5.0 };
            painter.circle_filled(scr, r, col);
            painter.circle_stroke(
                scr,
                r + 1.2,
                Stroke::new(
                    if act || is_sel { 2.0_f32 } else { 1.1_f32 },
                    if is_sel {
                        Color32::YELLOW
                    } else if act {
                        Color32::WHITE
                    } else {
                        Color32::BLACK
                    },
                ),
            );
            painter.text(
                scr + Vec2::new(7.0, -7.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{}{}", prefix, idx + 1),
                egui::FontId::proportional(11.0),
                col,
            );
        }
    }

    let pressed = ui.input(|i| i.pointer.primary_pressed());
    let down = ui.input(|i| i.pointer.primary_down());
    if pressed && resp.hovered() {
        if let Some(pos) = hover_pos {
            if let Some(hit) = hit_fn(pos, outer_pts, hole_pts) {
                state.dragging_idx = Some(hit);
                state.selected_idx = Some(hit);
                state.pressed_existing = true;
            } else {
                state.dragging_idx = None;
                state.pressed_existing = false;
            }
        }
    }
    if down {
        if let Some((g, idx)) = state.dragging_idx {
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos().or(hover_pos)) {
                let (px, py) = to_image(pos);
                let cx = px.clamp(0.0, img_w as f64);
                let cy = py.clamp(0.0, img_h as f64);
                let list = if g == 0 { &mut *outer_pts } else { &mut *hole_pts };
                if let Some(p) = list.get_mut(idx) {
                    *p = (cx, cy);
                    changed = true;
                }
            }
        }
    } else {
        state.dragging_idx = None;
    }

    if resp.clicked_by(PointerButton::Primary) {
        if !state.pressed_existing {
            if let Some(pos) = resp.interact_pointer_pos() {
                let (px, py) = to_image(pos);
                if px >= 0.0 && py >= 0.0 && px <= img_w as f64 && py <= img_h as f64 {
                    match active_ring {
                        PhotoContourKind::OuterRim => {
                            outer_pts.push((px, py));
                            state.selected_idx = Some((0, outer_pts.len() - 1));
                        }
                        PhotoContourKind::CenterHole => {
                            hole_pts.push((px, py));
                            state.selected_idx = Some((1, hole_pts.len() - 1));
                        }
                    }
                    changed = true;
                }
            }
        }
        state.pressed_existing = false;
    }
    if resp.clicked_by(PointerButton::Secondary) {
        if let Some(pos) = resp.interact_pointer_pos() {
            if let Some((g, idx)) = hit_fn(pos, outer_pts, hole_pts) {
                let list = if g == 0 { &mut *outer_pts } else { &mut *hole_pts };
                if idx < list.len() {
                    list.remove(idx);
                    changed = true;
                }
            }
        }
    }

    draw_loupe(
        &painter,
        rect,
        state,
        &resp,
        hover_pos,
        texture,
        top_left,
        draw_scale,
        img_w,
        img_h,
        pal,
        active_ring.color(),
    );

    painter.text(
        rect.left_bottom() + Vec2::new(10.0, -7.0),
        egui::Align2::LEFT_BOTTOM,
        tr("Перетащите точки O1..O6 на внешний край и H1..H6 на отверстие • Колёсико: зум к курсору"),
        egui::FontId::proportional(11.0),
        pal.text_muted,
    );

    changed
}

pub enum RectifiedCalibTool<'a> {
    CoarseRay {
        snap_ray: bool,
        ray_angle_deg: &'a mut Option<f64>,
        band_edges: &'a mut Vec<BandEdgePoint>,
        active_edge: &'a mut usize,
        solved_radii_mm: Option<(f64, f64)>,
    },
    BoundaryCurves {
        active_seg: usize,
        segments: &'a mut Vec<CurveTraceSegment>,
        predicted_curves: &'a [Vec<(f64, f64)>],
        point_errors: &'a [CurvePointError],
        show_predicted: bool,
    },
    FineCrossArms {
        active_arm: usize,
        arms: &'a mut Vec<CurveTraceSegment>,
        predicted_curves: &'a [Vec<(f64, f64)>],
        predicted_ring_radii_mm: &'a [f64],
        nominal_ring_radii_mm: &'a [f64],
        point_errors: &'a [CurvePointError],
        show_predicted: bool,
    },
}

const ARM_COLORS: [Color32; 4] = [
    Color32::from_rgb(56, 189, 248),
    Color32::from_rgb(52, 211, 153),
    Color32::from_rgb(245, 158, 11),
    Color32::from_rgb(192, 132, 252),
];

/// Step 3 Canvas: Displays perspective-corrected disc in mm coords and adapts tools per pattern!
#[allow(clippy::too_many_arguments)]
pub fn draw_rectified_calibration_canvas(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    rectified_tex: Option<&TextureHandle>,
    canvas_radius_mm: f64,
    physical_outer_mm: f64,
    physical_hole_mm: f64,
    state: &mut PhotoCanvasState,
    mut tool: RectifiedCalibTool<'_>,
) -> bool {
    let mut changed = false;
    let avail = ui.available_size();
    let height = avail.y.max(300.0);
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(avail.x.max(240.0), height), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, pal.canvas_bg);

    let Some(texture) = rectified_tex else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            tr("Выполните Шаг 2: Выровнять перспективу фото"),
            egui::FontId::proportional(14.0),
            pal.text_muted,
        );
        return false;
    };

    let tex_px = 720.0_f32;
    let fit_scale = ((rect.width() - 24.0).min(rect.height() - 40.0) / tex_px).max(0.1);
    handle_pan_and_zoom(ui, &resp, rect, state, fit_scale, egui::vec2(tex_px, tex_px));

    let draw_scale = fit_scale * state.zoom;
    let draw_size = egui::vec2(tex_px * draw_scale, tex_px * draw_scale);
    let top_left = rect.center() - draw_size * 0.5 + state.pan;
    let img_rect = Rect::from_min_size(top_left, draw_size);

    painter.image(
        texture.id(),
        img_rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );

    let disc_center_scr = top_left + draw_size * 0.5;
    let px_per_mm = (draw_size.x * 0.5) / (canvas_radius_mm as f32);

    let mm_to_scr = |xm: f64, ym: f64| -> Pos2 {
        Pos2::new(
            disc_center_scr.x + (xm as f32) * px_per_mm,
            disc_center_scr.y + (ym as f32) * px_per_mm,
        )
    };
    let scr_to_mm = |p: Pos2| -> (f64, f64) {
        (
            ((p.x - disc_center_scr.x) / px_per_mm) as f64,
            ((p.y - disc_center_scr.y) / px_per_mm) as f64,
        )
    };

    // Physical rim & hole verification rings
    painter.circle_stroke(
        disc_center_scr,
        (physical_outer_mm as f32) * px_per_mm,
        Stroke::new(1.1_f32, Color32::from_rgba_unmultiplied(120, 180, 255, 110)),
    );
    painter.circle_stroke(
        disc_center_scr,
        (physical_hole_mm as f32) * px_per_mm,
        Stroke::new(1.1_f32, Color32::from_rgba_unmultiplied(245, 158, 11, 120)),
    );

    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
    let primary_down = ui.input(|i| i.pointer.primary_down());

    match &mut tool {
        RectifiedCalibTool::CoarseRay {
            snap_ray,
            ray_angle_deg,
            band_edges,
            active_edge,
            solved_radii_mm,
        } => {
            if let Some((ri, ro)) = *solved_radii_mm {
                painter.circle_stroke(
                    disc_center_scr,
                    (ri as f32) * px_per_mm,
                    Stroke::new(1.5_f32, pal.success),
                );
                painter.circle_stroke(
                    disc_center_scr,
                    (ro as f32) * px_per_mm,
                    Stroke::new(1.5_f32, pal.success),
                );
            }
            if *snap_ray {
                if let Some(deg) = *ray_angle_deg {
                    let rrad = deg.to_radians();
                    draw_dashed_line(
                        &painter,
                        mm_to_scr(7.5 * rrad.cos(), 7.5 * rrad.sin()),
                        mm_to_scr(physical_outer_mm * rrad.cos(), physical_outer_mm * rrad.sin()),
                        7.0,
                        4.0,
                        Stroke::new(1.6_f32, ARM_COLORS[1]),
                    );
                }
            }

            let hit = |cursor: Pos2, pts: &[BandEdgePoint]| -> Option<usize> {
                pts.iter()
                    .enumerate()
                    .map(|(i, b)| (i, cursor.distance(mm_to_scr(b.x_mm, b.y_mm))))
                    .filter(|&(_, d)| d <= 13.0)
                    .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                    .map(|(i, _)| i)
            };

            let hov = state.dragging_idx.map(|d| d.1).or_else(|| {
                if resp.hovered() {
                    hover_pos.and_then(|p| hit(p, band_edges))
                } else {
                    None
                }
            });
            update_cursor_for_points(ui, &resp, hov.is_some(), state.dragging_idx.is_some());

            for (i, b) in band_edges.iter().enumerate() {
                let scr = mm_to_scr(b.x_mm, b.y_mm);
                let act = hov == Some(i);
                painter.circle_filled(scr, if act { 6.5 } else { 5.0 }, ARM_COLORS[1]);
                painter.circle_stroke(scr, 6.5, Stroke::new(1.2_f32, Color32::WHITE));
                painter.text(
                    scr + Vec2::new(8.0, -6.0),
                    egui::Align2::LEFT_BOTTOM,
                    format!("B{}", b.edge + 1),
                    egui::FontId::proportional(11.0),
                    ARM_COLORS[1],
                );
            }

            let snap_mm = |xm: f64, ym: f64, ang_opt: &mut Option<f64>| -> (f64, f64) {
                if !*snap_ray {
                    return (xm, ym);
                }
                let deg = match *ang_opt {
                    Some(d) => d,
                    None => {
                        let d = ym.atan2(xm).to_degrees();
                        *ang_opt = Some(d);
                        d
                    }
                };
                let rrad = deg.to_radians();
                let proj = (xm * rrad.cos() + ym * rrad.sin()).clamp(physical_hole_mm, physical_outer_mm);
                (proj * rrad.cos(), proj * rrad.sin())
            };

            if primary_pressed && resp.hovered() {
                if let Some(pos) = hover_pos {
                    if let Some(idx) = hit(pos, band_edges) {
                        state.dragging_idx = Some((0, idx));
                        state.selected_idx = Some((0, idx));
                        state.pressed_existing = true;
                    } else {
                        state.dragging_idx = None;
                        state.pressed_existing = false;
                    }
                }
            }
            if primary_down {
                if let Some((_, idx)) = state.dragging_idx {
                    if let Some(pos) = ui.input(|i| i.pointer.interact_pos().or(hover_pos)) {
                        let (xm, ym) = scr_to_mm(pos);
                        let pt = snap_mm(xm, ym, ray_angle_deg);
                        if let Some(slot) = band_edges.get_mut(idx) {
                            slot.x_mm = pt.0;
                            slot.y_mm = pt.1;
                            changed = true;
                        }
                    }
                }
            } else {
                state.dragging_idx = None;
            }
            if resp.clicked_by(PointerButton::Primary) {
                if !state.pressed_existing {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let (xm, ym) = scr_to_mm(pos);
                        let r = (xm * xm + ym * ym).sqrt();
                        if r <= physical_outer_mm * 1.05 {
                            let pt = snap_mm(xm, ym, ray_angle_deg);
                            let edge = (**active_edge).min(5);
                            if let Some(slot) = band_edges.iter_mut().find(|b| b.edge == edge) {
                                slot.x_mm = pt.0;
                                slot.y_mm = pt.1;
                            } else {
                                band_edges.push(BandEdgePoint { edge, x_mm: pt.0, y_mm: pt.1 });
                            }
                            if let Some(next) =
                                (0..6).find(|e| !band_edges.iter().any(|b| b.edge == *e))
                            {
                                **active_edge = next;
                            }
                            changed = true;
                        }
                    }
                }
                state.pressed_existing = false;
            }
            if resp.clicked_by(PointerButton::Secondary) {
                if let Some(pos) = resp.interact_pointer_pos() {
                    if let Some(idx) = hit(pos, band_edges) {
                        band_edges.remove(idx);
                        changed = true;
                    }
                }
            }

            painter.text(
                rect.left_bottom() + Vec2::new(10.0, -7.0),
                egui::Align2::LEFT_BOTTOM,
                tr("Режим Coarse: клик ставит границу выбранного края B1..B6 по лучу • ЛКМ по точке: двигать • ПКМ: удалить"),
                egui::FontId::proportional(11.0),
                pal.text_muted,
            );
        }

        RectifiedCalibTool::BoundaryCurves {
            active_seg,
            segments,
            predicted_curves,
            point_errors,
            show_predicted,
        } => {
            changed = draw_curve_trace_tool(
                ui,
                &painter,
                rect,
                &resp,
                pal,
                state,
                physical_outer_mm,
                physical_hole_mm,
                &mm_to_scr,
                &scr_to_mm,
                false,
                *active_seg,
                segments,
                predicted_curves,
                &[],
                &[],
                point_errors,
                *show_predicted,
                hover_pos,
                primary_pressed,
                primary_down,
            );
        }
        RectifiedCalibTool::FineCrossArms {
            active_arm: active_seg,
            arms: segments,
            predicted_curves,
            predicted_ring_radii_mm,
            nominal_ring_radii_mm,
            point_errors,
            show_predicted,
        } => {
            changed = draw_curve_trace_tool(
                ui,
                &painter,
                rect,
                &resp,
                pal,
                state,
                physical_outer_mm,
                physical_hole_mm,
                &mm_to_scr,
                &scr_to_mm,
                true,
                *active_seg,
                segments,
                predicted_curves,
                predicted_ring_radii_mm,
                nominal_ring_radii_mm,
                point_errors,
                *show_predicted,
                hover_pos,
                primary_pressed,
                primary_down,
            );
        }
    }

    draw_loupe(
        &painter,
        rect,
        state,
        &resp,
        hover_pos,
        texture,
        top_left,
        draw_scale,
        tex_px,
        tex_px,
        pal,
        pal.accent,
    );

    changed
}

#[allow(clippy::too_many_arguments)]
fn draw_curve_trace_tool(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    rect: Rect,
    resp: &egui::Response,
    pal: &ThemePalette,
    state: &mut PhotoCanvasState,
    physical_outer_mm: f64,
    physical_hole_mm: f64,
    mm_to_scr: &dyn Fn(f64, f64) -> Pos2,
    scr_to_mm: &dyn Fn(Pos2) -> (f64, f64),
    is_fine: bool,
    active_seg: usize,
    segments: &mut Vec<CurveTraceSegment>,
    predicted_curves: &[Vec<(f64, f64)>],
    predicted_ring_radii_mm: &[f64],
    nominal_ring_radii_mm: &[f64],
    point_errors: &[CurvePointError],
    show_predicted: bool,
    hover_pos: Option<Pos2>,
    primary_pressed: bool,
    primary_down: bool,
) -> bool {
    let mut changed = false;
    let disc_center_scr = mm_to_scr(0.0, 0.0);
    let px_per_mm = (mm_to_scr(1.0, 0.0).x - disc_center_scr.x).abs();

    if is_fine {
        // Faint nominal 0/90/180/270 deg crosshair reference axes + nominal concentric rings
        let axis_col = Color32::from_rgba_unmultiplied(150, 165, 185, 70);
        for ang in [-PI * 0.5, 0.0, PI * 0.5, PI] {
            draw_dashed_line(
                painter,
                mm_to_scr(10.0 * ang.cos(), 10.0 * ang.sin()),
                mm_to_scr(physical_outer_mm * ang.cos(), physical_outer_mm * ang.sin()),
                5.0,
                6.0,
                Stroke::new(1.0_f32, axis_col),
            );
        }
        for &r_nom in nominal_ring_radii_mm {
            painter.circle_stroke(
                disc_center_scr,
                (r_nom as f32) * px_per_mm,
                Stroke::new(0.9_f32, axis_col),
            );
        }
    }

    // Orange predicted distortion curves & concentric rings from solver
    if show_predicted {
        let pred_col = Color32::from_rgb(255, 145, 50);
        for curve in predicted_curves {
            if curve.len() >= 2 {
                let scr_pts: Vec<Pos2> = curve.iter().map(|&(x, y)| mm_to_scr(x, y)).collect();
                painter.add(Shape::line(scr_pts, Stroke::new(2.0_f32, pred_col)));
            }
        }
        for &r_pred in predicted_ring_radii_mm {
            painter.circle_stroke(
                disc_center_scr,
                (r_pred as f32) * px_per_mm,
                Stroke::new(1.6_f32, Color32::from_rgba_unmultiplied(255, 145, 50, 180)),
            );
        }
    }

    let hit_fn = |cursor: Pos2, segs: &[CurveTraceSegment]| -> Option<(usize, usize)> {
        let mut best: Option<(f32, usize, usize)> = None;
        for (si, seg) in segs.iter().enumerate() {
            for (pi, &(xm, ym)) in seg.points_mm.iter().enumerate() {
                let d = cursor.distance(mm_to_scr(xm, ym));
                if d <= 13.0 && best.map(|(bd, _, _)| d < bd).unwrap_or(true) {
                    best = Some((d, si, pi));
                }
            }
        }
        best.map(|(_, si, pi)| (si, pi))
    };

    let hov = state.dragging_idx.or_else(|| {
        if resp.hovered() {
            hover_pos.and_then(|p| hit_fn(p, segments))
        } else {
            None
        }
    });
    update_cursor_for_points(ui, resp, hov.is_some(), state.dragging_idx.is_some());

    // Per-point residuals from the latest fit. The solver retains exact observed
    // coordinates (Boundary sorts/deduplicates internally), so nearest-coordinate matching
    // here is exact up to serialization roundoff and also covers Fine's original point order.
    let mut errors_by_point: Vec<Vec<Option<f64>>> = segments
        .iter()
        .map(|seg| vec![None; seg.points_mm.len()])
        .collect();
    for error in point_errors {
        let Some(si) = segments.iter().position(|seg| seg.id == error.segment_id) else {
            continue;
        };
        let Some(pi) = segments[si]
            .points_mm
            .iter()
            .enumerate()
            .map(|(pi, &(x, y))| {
                (pi, (x - error.x_mm).powi(2) + (y - error.y_mm).powi(2))
            })
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(pi, _)| pi)
        else {
            continue;
        };
        let slot = &mut errors_by_point[si][pi];
        *slot = Some(slot.unwrap_or(0.0).max(error.error_mm));
    }
    let worst_error = point_errors
        .iter()
        .map(|error| error.error_mm)
        .fold(0.0_f64, f64::max);

    // Draw user-traced segments & points
    let mut worst_screen: Option<(Pos2, f64)> = None;
    for (si, seg) in segments.iter().enumerate() {
        let col = ARM_COLORS[si % ARM_COLORS.len()];
        let is_active = seg.id == active_seg || si == active_seg;
        if seg.points_mm.len() >= 2 {
            let pts_scr: Vec<Pos2> =
                seg.points_mm.iter().map(|&(x, y)| mm_to_scr(x, y)).collect();
            painter.add(Shape::line(
                pts_scr,
                Stroke::new(if is_active { 1.8_f32 } else { 1.2_f32 }, col.gamma_multiply(0.85)),
            ));
        }
        for (pi, &(xm, ym)) in seg.points_mm.iter().enumerate() {
            let scr = mm_to_scr(xm, ym);
            let pt_hov = hov == Some((si, pi));
            let is_sel = state.selected_idx == Some((si, pi));
            let error = errors_by_point[si][pi].unwrap_or(0.0);
            let is_worst = error > 0.0 && (error - worst_error).abs() < 1e-12;
            let mut r = if pt_hov || is_sel { 6.0 } else { 4.5 };
            let mut point_col = col;
            if error >= 0.05 {
                point_col = if error >= 0.15 {
                    Color32::from_rgb(239, 68, 68)
                } else {
                    Color32::from_rgb(251, 191, 36)
                };
            }
            if is_worst && error >= 0.05 {
                r = 7.0;
                point_col = Color32::from_rgb(239, 68, 68);
                worst_screen = Some((scr, error));
            }
            painter.circle_filled(scr, r, point_col);
            painter.circle_stroke(
                scr,
                r + 1.0,
                Stroke::new(
                    if pt_hov || is_sel || is_worst { 2.0_f32 } else { 1.0_f32 },
                    if is_sel || is_worst {
                        Color32::YELLOW
                    } else if pt_hov {
                        Color32::WHITE
                    } else {
                        Color32::BLACK
                    },
                ),
            );
        }
    }
    if let Some((scr, error)) = worst_screen {
        painter.text(
            scr + Vec2::new(10.0, -10.0),
            egui::Align2::LEFT_BOTTOM,
            crate::tf!("{error:.2} мм","{error:.2} mm"),
            egui::FontId::proportional(13.0),
            Color32::from_rgb(255, 90, 90),
        );
    }

    if primary_pressed && resp.hovered() {
        if let Some(pos) = hover_pos {
            if let Some(hit) = hit_fn(pos, segments) {
                state.dragging_idx = Some(hit);
                state.selected_idx = Some(hit);
                state.pressed_existing = true;
            } else {
                state.dragging_idx = None;
                state.pressed_existing = false;
            }
        }
    }
    if primary_down {
        if let Some((si, pi)) = state.dragging_idx {
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos().or(hover_pos)) {
                let (xm, ym) = scr_to_mm(pos);
                if let Some(seg) = segments.get_mut(si) {
                    if let Some(p) = seg.points_mm.get_mut(pi) {
                        *p = (xm, ym);
                        changed = true;
                    }
                }
            }
        }
    } else {
        state.dragging_idx = None;
    }
    if resp.clicked_by(PointerButton::Primary) {
        if !state.pressed_existing {
            if let Some(pos) = resp.interact_pointer_pos() {
                let (xm, ym) = scr_to_mm(pos);
                let r = (xm * xm + ym * ym).sqrt();
                if r >= physical_hole_mm * 0.9 && r <= physical_outer_mm * 1.05 {
                    if let Some(pos_si) = segments.iter().position(|s| s.id == active_seg) {
                        segments[pos_si].points_mm.push((xm, ym));
                        state.selected_idx = Some((pos_si, segments[pos_si].points_mm.len() - 1));
                    } else if let Some(seg) = segments.get_mut(active_seg) {
                        seg.points_mm.push((xm, ym));
                        state.selected_idx = Some((active_seg, seg.points_mm.len() - 1));
                    } else {
                        segments.push(CurveTraceSegment {
                            id: active_seg,
                            points_mm: vec![(xm, ym)],
                        });
                        state.selected_idx = Some((segments.len() - 1, 0));
                    }
                    changed = true;
                }
            }
        }
        state.pressed_existing = false;
    }
    if resp.clicked_by(PointerButton::Secondary) {
        if let Some(pos) = resp.interact_pointer_pos() {
            if let Some((si, pi)) = hit_fn(pos, segments) {
                if let Some(seg) = segments.get_mut(si) {
                    if pi < seg.points_mm.len() {
                        seg.points_mm.remove(pi);
                        changed = true;
                    }
                }
            }
        }
    }

    let hint = if is_fine {
        tr("Режим Fine: прокликайте лучи креста (кольца и лучи можно найти Авто-разметкой) • ЛКМ: двигать • ПКМ: удалить")
    } else {
        tr("Режим Boundary: прокликайте S-кривую чёрно-белой границы (добавляйте сегменты при разрывах) • Оранжевая — расчётная кривая")
    };
    painter.text(
        rect.left_bottom() + Vec2::new(10.0, -7.0),
        egui::Align2::LEFT_BOTTOM,
        hint,
        egui::FontId::proportional(11.0),
        pal.text_muted,
    );

    changed
}

fn handle_pan_and_zoom(
    ui: &egui::Ui,
    resp: &egui::Response,
    rect: Rect,
    state: &mut PhotoCanvasState,
    fit_scale: f32,
    img_size: Vec2,
) {
    if resp.dragged_by(PointerButton::Middle) || resp.dragged_by(PointerButton::Secondary) {
        state.pan += resp.drag_delta();
    }
    if resp.hovered() {
        let (scroll_y, pinch, cursor_opt) =
            ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.pointer.hover_pos()));
        let factor = if (pinch - 1.0).abs() > 1e-4 {
            Some(pinch)
        } else if scroll_y.abs() > 0.1 {
            ui.input_mut(|i| {
                i.smooth_scroll_delta.y = 0.0;
                i.raw_scroll_delta.y = 0.0;
            });
            Some((1.0 + scroll_y * 0.0025).clamp(0.82, 1.25))
        } else {
            None
        };
        if let Some(fac) = factor {
            let cursor = cursor_opt.unwrap_or_else(|| rect.center());
            apply_zoom_to_cursor(&mut state.zoom, &mut state.pan, fac, fit_scale, img_size, rect.center(), cursor);
        }
    }
}

fn update_cursor_for_points(ui: &egui::Ui, resp: &egui::Response, hovered: bool, dragging: bool) {
    if hovered {
        ui.ctx().set_cursor_icon(if dragging {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        });
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_loupe(
    painter: &egui::Painter,
    rect: Rect,
    state: &PhotoCanvasState,
    resp: &egui::Response,
    hover_pos: Option<Pos2>,
    texture: &TextureHandle,
    top_left: Pos2,
    draw_scale: f32,
    img_w: f32,
    img_h: f32,
    pal: &ThemePalette,
    cross_col: Color32,
) {
    if !state.show_loupe || !resp.hovered() || rect.width() < 340.0 || rect.height() < 280.0 {
        return;
    }
    let Some(cursor) = hover_pos else {
        return;
    };
    let px = (cursor.x - top_left.x) / draw_scale;
    let py = (cursor.y - top_left.y) / draw_scale;
    if px < 0.0 || py < 0.0 || px > img_w || py > img_h {
        return;
    }
    let loupe_size = 104.0_f32;
    let lrect = Rect::from_min_size(
        Pos2::new(rect.right() - loupe_size - 10.0, rect.top() + 10.0),
        Vec2::splat(loupe_size),
    );
    let half_span_uv = 0.045 / state.zoom.max(0.5);
    let u = px / img_w;
    let v = py / img_h;
    let uv_rect = Rect::from_min_max(
        Pos2::new((u - half_span_uv).max(0.0), (v - half_span_uv).max(0.0)),
        Pos2::new((u + half_span_uv).min(1.0), (v + half_span_uv).min(1.0)),
    );
    painter.rect_filled(lrect.expand(2.0), CornerRadius::same(6), pal.bg_card);
    painter.image(texture.id(), lrect, uv_rect, Color32::WHITE);
    painter.rect_stroke(
        lrect,
        CornerRadius::same(6),
        Stroke::new(1.5_f32, pal.accent),
        egui::StrokeKind::Outside,
    );
    let lc = lrect.center();
    painter.line_segment(
        [lc - Vec2::new(10.0, 0.0), lc + Vec2::new(10.0, 0.0)],
        Stroke::new(1.0_f32, cross_col),
    );
    painter.line_segment(
        [lc - Vec2::new(0.0, 10.0), lc + Vec2::new(0.0, 10.0)],
        Stroke::new(1.0_f32, cross_col),
    );
}

fn draw_dashed_line(
    painter: &egui::Painter,
    a: Pos2,
    b: Pos2,
    dash_len: f32,
    gap_len: f32,
    stroke: Stroke,
) {
    let delta = b - a;
    let total = delta.length();
    if total < 1.0 {
        return;
    }
    let dir = delta / total;
    let mut dist = 0.0;
    while dist < total {
        let seg_end = (dist + dash_len).min(total);
        painter.line_segment([a + dir * dist, a + dir * seg_end], stroke);
        dist += dash_len + gap_len;
    }
}

fn apply_zoom_to_cursor(
    zoom: &mut f32,
    pan: &mut Vec2,
    factor: f32,
    fit_scale: f32,
    img_size: Vec2,
    rect_center: Pos2,
    cursor: Pos2,
) {
    let old_zoom = *zoom;
    let new_zoom = (old_zoom * factor).clamp(0.25, 16.0);
    if (new_zoom - old_zoom).abs() <= f32::EPSILON {
        return;
    }

    let old_scale = fit_scale * old_zoom;
    let old_size = img_size * old_scale;
    let old_tl = rect_center - old_size * 0.5 + *pan;
    let img_pt = (cursor - old_tl) / old_scale;

    *zoom = new_zoom;
    let new_scale = fit_scale * new_zoom;
    let new_size = img_size * new_scale;
    let new_tl = cursor - img_pt * new_scale;
    *pan = new_tl - (rect_center - new_size * 0.5);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calibration_zoom_to_cursor_keeps_pixel_pinned() {
        let mut zoom = 1.0_f32;
        let mut pan = Vec2::ZERO;
        let fit_scale = 0.5_f32;
        let img_size = egui::vec2(1000.0, 1000.0);
        let center = Pos2::new(400.0, 300.0);
        let cursor = Pos2::new(612.0, 487.0);

        let scale_before = fit_scale * zoom;
        let tl_before = center - img_size * scale_before * 0.5 + pan;
        let img_pt_before = (cursor - tl_before) / scale_before;

        apply_zoom_to_cursor(&mut zoom, &mut pan, 2.5, fit_scale, img_size, center, cursor);
        apply_zoom_to_cursor(&mut zoom, &mut pan, 1.4, fit_scale, img_size, center, cursor);

        let scale_after = fit_scale * zoom;
        let tl_after = center - img_size * scale_after * 0.5 + pan;
        let screen_after = tl_after + img_pt_before * scale_after;

        assert!((screen_after.x - cursor.x).abs() < 1e-3);
        assert!((screen_after.y - cursor.y).abs() < 1e-3);
    }

    #[test]
    fn test_text_frame_bounds_do_not_move_transform_origin() {
        let layer = ImageLayer::default();
        let full = layer_quad_screen(&layer, (1024, 1024), None, 58.0, Pos2::ZERO, 1.0);
        let compact = layer_quad_screen(
            &layer,
            (1024, 1024),
            Some((255, 255, 768, 768)),
            58.0,
            Pos2::ZERO,
            1.0,
        );
        assert!(compact[1].x - compact[0].x < full[1].x - full[0].x);
        assert!(compact[2].y - compact[1].y < full[2].y - full[1].y);
        assert!((compact[0].x + compact[1].x).abs() < 1e-4);
        assert!((compact[0].y + compact[3].y).abs() < 1e-4);
    }
}
