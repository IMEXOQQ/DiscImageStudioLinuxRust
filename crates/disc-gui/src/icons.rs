use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppIcon {
    Disc,
    FolderOpen,
    Save,
    Plus,
    Close,
    ArrowUp,
    ArrowDown,
    ArrowRight,
    Eye,
    EyeOff,
    Refresh,
    Format,
    Check,
    Alert,
    Settings,
    Presets,
    Undo,
    Redo,
    Sparkles,
    Crosshair,
    Terminal,
    Target,
    Camera,
    Copy,
    Search,
    Speed,
    Trash,
}

/// Renders a crisp, resolution-independent vector icon directly onto `painter`
/// so UI icons never degrade into missing-glyph squares on any Linux font config.
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: AppIcon, color: Color32) {
    let c = rect.center();
    let r = (rect.width().min(rect.height()) * 0.42).max(3.5);
    let sw = (r * 0.24).clamp(1.25, 2.0);
    let st = Stroke::new(sw, color);

    match icon {
        AppIcon::Disc | AppIcon::Target => {
            painter.circle_stroke(c, r * 0.9, st);
            painter.circle_stroke(c, r * 0.3, st);
            if matches!(icon, AppIcon::Target) {
                painter.circle_stroke(c, r * 0.6, Stroke::new(sw * 0.8, color.gamma_multiply(0.7)));
            }
        }
        AppIcon::FolderOpen => {
            let body = Rect::from_center_size(c + Vec2::new(0.0, r * 0.12), Vec2::new(r * 1.7, r * 1.2));
            painter.rect_stroke(body, 1.5, st, egui::StrokeKind::Middle);
            painter.line_segment(
                [
                    Pos2::new(body.min.x, body.min.y),
                    Pos2::new(body.min.x + r * 0.65, body.min.y - r * 0.3),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(body.min.x + r * 0.65, body.min.y - r * 0.3),
                    Pos2::new(body.min.x + r * 1.05, body.min.y),
                ],
                st,
            );
        }
        AppIcon::Save => {
            let box_r = Rect::from_center_size(c, Vec2::splat(r * 1.6));
            painter.rect_stroke(box_r, 1.5, st, egui::StrokeKind::Middle);
            let top_slot = Rect::from_min_max(
                Pos2::new(box_r.min.x + r * 0.35, box_r.min.y),
                Pos2::new(box_r.max.x - r * 0.35, box_r.min.y + r * 0.55),
            );
            painter.rect_stroke(top_slot, 0.5, st, egui::StrokeKind::Middle);
        }
        AppIcon::Plus => {
            painter.line_segment([c - Vec2::new(r * 0.75, 0.0), c + Vec2::new(r * 0.75, 0.0)], st);
            painter.line_segment([c - Vec2::new(0.0, r * 0.75), c + Vec2::new(0.0, r * 0.75)], st);
        }
        AppIcon::Close => {
            let d = Vec2::splat(r * 0.65);
            painter.line_segment([c - d, c + d], st);
            painter.line_segment(
                [Pos2::new(c.x - d.x, c.y + d.y), Pos2::new(c.x + d.x, c.y - d.y)],
                st,
            );
        }
        AppIcon::ArrowUp => {
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.75), Pos2::new(c.x, c.y + r * 0.75)], st);
            painter.line_segment(
                [Pos2::new(c.x - r * 0.55, c.y - r * 0.15), Pos2::new(c.x, c.y - r * 0.75)],
                st,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.55, c.y - r * 0.15), Pos2::new(c.x, c.y - r * 0.75)],
                st,
            );
        }
        AppIcon::ArrowDown => {
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.75), Pos2::new(c.x, c.y + r * 0.75)], st);
            painter.line_segment(
                [Pos2::new(c.x - r * 0.55, c.y + r * 0.15), Pos2::new(c.x, c.y + r * 0.75)],
                st,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.55, c.y + r * 0.15), Pos2::new(c.x, c.y + r * 0.75)],
                st,
            );
        }
        AppIcon::ArrowRight => {
            painter.line_segment([Pos2::new(c.x - r * 0.75, c.y), Pos2::new(c.x + r * 0.75, c.y)], st);
            painter.line_segment(
                [Pos2::new(c.x + r * 0.15, c.y - r * 0.55), Pos2::new(c.x + r * 0.75, c.y)],
                st,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.15, c.y + r * 0.55), Pos2::new(c.x + r * 0.75, c.y)],
                st,
            );
        }
        AppIcon::Eye | AppIcon::EyeOff => {
            painter.circle_stroke(c, r * 0.75, st);
            painter.circle_filled(c, r * 0.25, color);
            if matches!(icon, AppIcon::EyeOff) {
                let d = Vec2::splat(r * 0.8);
                painter.line_segment([c - d, c + d], st);
            }
        }
        AppIcon::Refresh => {
            let n = 10;
            for i in 0..n {
                let a0 = -0.3 + (i as f32) * 0.52;
                let a1 = a0 + 0.52;
                painter.line_segment(
                    [c + Vec2::new(a0.cos(), a0.sin()) * r * 0.8, c + Vec2::new(a1.cos(), a1.sin()) * r * 0.8],
                    st,
                );
            }
            painter.circle_filled(c + Vec2::new(r * 0.72, -r * 0.25), r * 0.18, color);
        }
        AppIcon::Format => {
            painter.rect_stroke(
                Rect::from_center_size(c + Vec2::new(0.0, r * 0.25), Vec2::new(r * 1.4, r * 0.9)),
                1.5,
                st,
                egui::StrokeKind::Middle,
            );
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.8), Pos2::new(c.x, c.y - r * 0.2)], st);
        }
        AppIcon::Check => {
            painter.line_segment(
                [Pos2::new(c.x - r * 0.7, c.y + r * 0.05), Pos2::new(c.x - r * 0.15, c.y + r * 0.6)],
                st,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.15, c.y + r * 0.6), Pos2::new(c.x + r * 0.75, c.y - r * 0.55)],
                st,
            );
        }
        AppIcon::Alert => {
            let pts = vec![
                Pos2::new(c.x, c.y - r * 0.85),
                Pos2::new(c.x + r * 0.85, c.y + r * 0.75),
                Pos2::new(c.x - r * 0.85, c.y + r * 0.75),
            ];
            painter.add(egui::Shape::closed_line(pts, st));
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.25), Pos2::new(c.x, c.y + r * 0.25)], st);
            painter.circle_filled(Pos2::new(c.x, c.y + r * 0.52), r * 0.11, color);
        }
        AppIcon::Settings => {
            painter.circle_stroke(c, r * 0.45, st);
            for i in 0..6 {
                let a = (i as f32) * std::f32::consts::TAU / 6.0;
                let dir = Vec2::new(a.cos(), a.sin());
                painter.line_segment([c + dir * (r * 0.58), c + dir * (r * 0.92)], st);
            }
        }
        AppIcon::Presets => {
            let box_r = Rect::from_center_size(c, Vec2::new(r * 1.4, r * 1.65));
            painter.rect_stroke(box_r, 1.5, st, egui::StrokeKind::Middle);
            for off in [-r * 0.35, 0.0, r * 0.35] {
                painter.line_segment(
                    [Pos2::new(c.x - r * 0.4, c.y + off), Pos2::new(c.x + r * 0.4, c.y + off)],
                    st,
                );
            }
        }
        AppIcon::Undo => {
            painter.line_segment([Pos2::new(c.x - r * 0.65, c.y - r * 0.2), Pos2::new(c.x + r * 0.5, c.y - r * 0.2)], st);
            painter.line_segment([Pos2::new(c.x + r * 0.5, c.y - r * 0.2), Pos2::new(c.x + r * 0.5, c.y + r * 0.55)], st);
            painter.line_segment([Pos2::new(c.x - r * 0.25, c.y - r * 0.6), Pos2::new(c.x - r * 0.65, c.y - r * 0.2)], st);
            painter.line_segment([Pos2::new(c.x - r * 0.25, c.y + r * 0.2), Pos2::new(c.x - r * 0.65, c.y - r * 0.2)], st);
        }
        AppIcon::Redo => {
            painter.line_segment([Pos2::new(c.x - r * 0.5, c.y - r * 0.2), Pos2::new(c.x + r * 0.65, c.y - r * 0.2)], st);
            painter.line_segment([Pos2::new(c.x - r * 0.5, c.y - r * 0.2), Pos2::new(c.x - r * 0.5, c.y + r * 0.55)], st);
            painter.line_segment([Pos2::new(c.x + r * 0.25, c.y - r * 0.6), Pos2::new(c.x + r * 0.65, c.y - r * 0.2)], st);
            painter.line_segment([Pos2::new(c.x + r * 0.25, c.y + r * 0.2), Pos2::new(c.x + r * 0.65, c.y - r * 0.2)], st);
        }
        AppIcon::Sparkles => {
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.85), Pos2::new(c.x, c.y + r * 0.85)], st);
            painter.line_segment([Pos2::new(c.x - r * 0.85, c.y), Pos2::new(c.x + r * 0.85, c.y)], st);
            painter.circle_filled(Pos2::new(c.x + r * 0.55, c.y - r * 0.55), r * 0.16, color);
        }
        AppIcon::Crosshair => {
            painter.circle_stroke(c, r * 0.6, st);
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.95), Pos2::new(c.x, c.y + r * 0.95)], st);
            painter.line_segment([Pos2::new(c.x - r * 0.95, c.y), Pos2::new(c.x + r * 0.95, c.y)], st);
        }
        AppIcon::Terminal => {
            let box_r = Rect::from_center_size(c, Vec2::new(r * 1.7, r * 1.35));
            painter.rect_stroke(box_r, 1.5, st, egui::StrokeKind::Middle);
            painter.line_segment([Pos2::new(c.x - r * 0.45, c.y - r * 0.25), Pos2::new(c.x - r * 0.1, c.y)], st);
            painter.line_segment([Pos2::new(c.x - r * 0.45, c.y + r * 0.25), Pos2::new(c.x - r * 0.1, c.y)], st);
            painter.line_segment([Pos2::new(c.x + r * 0.05, c.y + r * 0.25), Pos2::new(c.x + r * 0.5, c.y + r * 0.25)], st);
        }
        AppIcon::Camera => {
            let box_r = Rect::from_center_size(c + Vec2::new(0.0, r * 0.1), Vec2::new(r * 1.75, r * 1.25));
            painter.rect_stroke(box_r, 1.5, st, egui::StrokeKind::Middle);
            painter.circle_stroke(box_r.center(), r * 0.35, st);
        }
        AppIcon::Copy => {
            let b1 = Rect::from_center_size(c - Vec2::splat(r * 0.18), Vec2::splat(r * 1.1));
            let b2 = Rect::from_center_size(c + Vec2::splat(r * 0.22), Vec2::splat(r * 1.1));
            painter.rect_stroke(b1, 1.0, st, egui::StrokeKind::Middle);
            painter.rect_stroke(b2, 1.0, st, egui::StrokeKind::Middle);
        }
        AppIcon::Search => {
            painter.circle_stroke(c - Vec2::splat(r * 0.18), r * 0.55, st);
            painter.line_segment([c + Vec2::splat(r * 0.22), c + Vec2::splat(r * 0.8)], st);
        }
        AppIcon::Speed => {
            painter.circle_stroke(c, r * 0.85, st);
            painter.line_segment([c, c + Vec2::new(r * 0.5, -r * 0.45)], st);
            painter.circle_filled(c, r * 0.16, color);
        }
        AppIcon::Trash => {
            let box_r = Rect::from_center_size(c + Vec2::new(0.0, r * 0.18), Vec2::new(r * 1.15, r * 1.2));
            painter.rect_stroke(box_r, 1.0, st, egui::StrokeKind::Middle);
            painter.line_segment([Pos2::new(c.x - r * 0.75, c.y - r * 0.48), Pos2::new(c.x + r * 0.75, c.y - r * 0.48)], st);
        }
    }
}

pub fn icon_button(ui: &mut egui::Ui, icon: AppIcon, label: &str) -> egui::Response {
    icon_button_min_w(ui, icon, label, 0.0)
}

pub fn icon_button_min_w(ui: &mut egui::Ui, icon: AppIcon, label: &str, min_width: f32) -> egui::Response {
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let text_col = ui.visuals().text_color();
    let galley = ui.painter().layout_no_wrap(label.to_string(), font_id, text_col);
    let icon_sz = 14.0_f32;
    let pad = ui.spacing().button_padding;
    let gap = if label.is_empty() { 0.0 } else { 6.0 };
    let desired_w = (pad.x * 2.0 + icon_sz + gap + galley.size().x).max(min_width);
    let desired_h = (pad.y * 2.0 + icon_sz.max(galley.size().y)).max(24.0);

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(desired_w, desired_h), Sense::click());
    if ui.is_rect_visible(rect) {
        let vis = ui.style().interact(&resp);
        ui.painter().rect(
            rect,
            vis.corner_radius,
            vis.weak_bg_fill,
            vis.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let content_w = icon_sz + gap + galley.size().x;
        let start_x = if min_width > 0.0 {
            rect.center().x - content_w * 0.5
        } else {
            rect.min.x + pad.x
        };
        let icon_rect = Rect::from_center_size(
            Pos2::new(start_x + icon_sz * 0.5, rect.center().y),
            Vec2::splat(icon_sz),
        );
        paint_icon(ui.painter(), icon_rect, icon, vis.text_color());
        if !label.is_empty() {
            let text_pos = Pos2::new(start_x + icon_sz + gap, rect.center().y - galley.size().y * 0.5);
            ui.painter().galley(text_pos, galley, vis.text_color());
        }
    }
    resp
}
