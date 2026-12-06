use eframe::egui;
use disc_core::{automatic_arc_span_deg, system_fonts, DiscFamily, DitherAlgorithm, TextLayout};

use crate::i18n::tr;
use crate::app::{DesignSubPane, PaintTool, ProjectStage, StudioApp, WorkspaceMode};
use crate::canvas::draw_multilayer_design_canvas;
use crate::dialogs::{pick_folder, pick_image_file};
use crate::icons::{icon_button, AppIcon};
use crate::theme::{badge, file_chip, next_step_button, section_card, split_columns_draggable};

pub fn show(app: &mut StudioApp, ui: &mut egui::Ui) {
    let pal = app.palette();
    let total_w = ui.available_width();

    if total_w >= 1020.0 {
        let gap = 6.0_f32;
        let max_side = ((total_w - 320.0) * 0.48).max(220.0);
        let left_w = app.settings.left_panel_width.clamp(220.0, max_side);
        let right_w = app.settings.right_panel_width.clamp(240.0, max_side);
        let center_w = (total_w - left_w - right_w - 2.0 * gap).max(300.0);

        let mut delta_left = 0.0_f32;
        let mut delta_right = 0.0_f32;

        split_columns_draggable(
            ui,
            [left_w, center_w, right_w],
            gap,
            &pal,
            "design_3pane",
            |idx, dx| {
                if idx == 0 {
                    delta_left += dx;
                } else {
                    delta_right += dx;
                }
            },
            |col, ui| match col {
                0 => show_layers_and_props(app, ui),
                1 => show_center_editor(app, ui),
                _ => show_prerender_and_master(app, ui),
            },
        );

        if delta_left.abs() > 0.1 {
            app.settings.left_panel_width = (app.settings.left_panel_width + delta_left).clamp(220.0, 440.0);
            app.settings.save();
        }
        if delta_right.abs() > 0.1 {
            app.settings.right_panel_width = (app.settings.right_panel_width - delta_right).clamp(240.0, 460.0);
            app.settings.save();
        }
    } else if total_w >= 720.0 {
        if matches!(app.design_subpane, DesignSubPane::Editor) {
            app.design_subpane = DesignSubPane::Layers;
        }
        let gap = 6.0_f32;
        let left_w = app.settings.left_panel_width.clamp(240.0, (total_w - 300.0).max(250.0));
        let right_w = (total_w - left_w - gap).max(280.0);
        let mut delta = 0.0_f32;

        split_columns_draggable(
            ui,
            [left_w, right_w],
            gap,
            &pal,
            "design_2pane",
            |_, dx| delta += dx,
            |col, ui| {
                if col == 0 {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut app.design_subpane, DesignSubPane::Layers, tr("Слои"));
                        ui.selectable_value(
                            &mut app.design_subpane,
                            DesignSubPane::PreRender,
                            tr("Пре-рендер / Тон"),
                        );
                    });
                    ui.add_space(4.0);
                    match app.design_subpane {
                        DesignSubPane::PreRender => show_prerender_and_master(app, ui),
                        _ => show_layers_and_props(app, ui),
                    }
                } else {
                    show_center_editor(app, ui);
                }
            },
        );
        if delta.abs() > 0.1 {
            app.settings.left_panel_width = (app.settings.left_panel_width + delta).clamp(220.0, 440.0);
            app.settings.save();
        }
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut app.design_subpane, DesignSubPane::Editor, tr("Холст"));
            ui.selectable_value(&mut app.design_subpane, DesignSubPane::Layers, tr("Слои"));
            ui.selectable_value(&mut app.design_subpane, DesignSubPane::PreRender, tr("Пре-рендер"));
        });
        ui.separator();
        match app.design_subpane {
            DesignSubPane::Editor => show_center_editor(app, ui),
            DesignSubPane::Layers => show_layers_and_props(app, ui),
            DesignSubPane::PreRender => show_prerender_and_master(app, ui),
        }
    }
}

fn show_center_editor(app: &mut StudioApp, ui: &mut egui::Ui) {
    let pal = app.palette();
    let mut picked_preset: Option<String> = None;

    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(!app.design_undo.is_empty(), |ui: &mut egui::Ui| {
                icon_button(ui, AppIcon::Undo, "")
            })
            .on_hover_text(tr("Отменить (Ctrl+Z)"))
            .clicked()
        {
            app.undo_design();
        }
        if ui
            .add_enabled(!app.design_redo.is_empty(), |ui: &mut egui::Ui| {
                icon_button(ui, AppIcon::Redo, "")
            })
            .on_hover_text(tr("Повторить (Ctrl+Y)"))
            .clicked()
        {
            app.redo_design();
        }
        ui.separator();
        ui.checkbox(&mut app.settings.show_transform_box, tr("Рамка"))
            .on_hover_text(tr("Показать маркеры масштаба и вращения вокруг активного слоя"));
        ui.checkbox(&mut app.settings.show_guides, tr("Кольца"))
            .on_hover_text(tr("Отобразить границы рабочей зоны R_in и R_out"));
        ui.separator();
        if ui.button("−").on_hover_text(tr("Уменьшить холст")).clicked() {
            app.design_canvas.zoom = (app.design_canvas.zoom / 1.2).max(0.25);
        }
        if ui.button("+").on_hover_text(tr("Увеличить холст")).clicked() {
            app.design_canvas.zoom = (app.design_canvas.zoom * 1.2).min(16.0);
        }
        if ui.button(tr("Сброс вида")).on_hover_text(tr("Вернуть масштаб и положение холста")).clicked() {
            app.design_canvas.zoom = 1.0;
            app.design_canvas.pan = egui::Vec2::ZERO;
        }
    });

    ui.horizontal(|ui| {
        ui.label(tr("Пресет:"));
        let full_preset_name = app.active_preset_name();
        let cur_preset = short_label(&full_preset_name, 42);
        let presets: Vec<(String, String)> = app
            .preset_store
            .all()
            .iter()
            .map(|p| (p.id.clone(), format!("[{}] {}", p.family.label(), p.name)))
            .collect();
        egui::ComboBox::from_id_salt("design_switch_preset")
            .selected_text(cur_preset)
            .width((ui.available_width() - 12.0).clamp(220.0, 430.0))
            .show_ui(ui, |ui| {
                for (id, label) in &presets {
                    if ui
                        .selectable_label(id == &app.project.preset_id, label)
                        .clicked()
                    {
                        picked_preset = Some(id.clone());
                    }
                }
            })
            .response
            .on_hover_text(crate::tf!("{}\nСменить пресет без пересоздания проекта","{}\nChange preset without recreating the project", full_preset_name));
    });

    if let Some(pid) = picked_preset {
        app.apply_preset_to_project(&pid);
    }

    ui.add_space(4.0);

    if app.paint_tool != PaintTool::Off {
        let view_outer_mm = if app.project.parameters.outer_radius_mm <= 42.0 { 40.0 } else { 60.0 };
        let available = ui.available_size();
        let sq_side = (available.x.min(available.y) - 28.0).max(160.0);
        let disc_center = ui.available_rect_before_wrap().center() + app.design_canvas.pan;
        let px_per_mm = sq_side / (2.0 * view_outer_mm as f32) * app.design_canvas.zoom.clamp(0.2, 8.0);
        if let Some(pos) = ui.input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos())) {
            let pressed = ui.input(|i| i.pointer.primary_pressed());
            let down = ui.input(|i| i.pointer.primary_down());
            app.handle_paint_input(pos, disc_center, px_per_mm, pressed, down);
        }
        return;
    }

    let before_snap = app.capture_design_snapshot();
    let pointer_down = ui.input(|i| i.pointer.any_down());
    let selected_idx = app.selected_layer_index();
    let mut active_clone = selected_idx.map(|i| app.project.layers[i].clone());
    let draw_items = StudioApp::build_layer_draw_items(&app.project.layers, &app.layer_cache);
    let p = &app.project.parameters;

    let outcome = draw_multilayer_design_canvas(
        ui,
        &pal,
        &draw_items,
        selected_idx,
        active_clone.as_mut(),
        p.inner_radius_mm,
        p.outer_radius_mm,
        p.outer_radius_mm,
        app.settings.show_guides,
        app.settings.show_transform_box,
        &mut app.design_canvas,
    );

    drop(draw_items);

    if let Some(new_sel_id) = outcome.selected_layer_id {
        app.selected_layer_id = Some(new_sel_id);
    }
    if outcome.transform_changed {
        if let (Some(idx), Some(edited)) = (selected_idx, active_clone) {
            app.commit_design_undo_gesture(pointer_down, before_snap);
            app.project.layers[idx] = edited;
            app.mark_preview_dirty();
        }
    }
}

fn show_layers_and_props(app: &mut StudioApp, ui: &mut egui::Ui) {
    let pal = app.palette();
    egui::ScrollArea::vertical()
        .id_salt("design_left_layers")
        .show(ui, |ui| {
            section_card(ui, &pal, tr("Слои"), |ui| {
                ui.menu_button(tr("Добавить слой"), |ui| {
                    if ui.button(tr("Изображение PNG/JPG…")).clicked() {
                        ui.close();
                        if let Some(p) = pick_image_file() {
                            app.add_layer_from_path(&p);
                        }
                    }
                    if ui
                        .button(tr("Текст"))
                        .on_hover_text(tr("Добавить прямой текст; позже его можно изогнуть по дуге"))
                        .clicked()
                    {
                        ui.close();
                        app.add_text_layer();
                    }
                })
                .response
                .on_hover_text(tr("Добавить слой (можно перетащить файл прямо в окно)"));

                ui.add_space(4.0);
                if app.project.layers.is_empty() {
                    ui.label(
                        egui::RichText::new(tr("Нет слоёв. Добавьте или перетащите PNG/JPG."))
                            .size(11.5)
                            .color(pal.text_muted),
                    );
                } else {
                    let count = app.project.layers.len();
                    let mut action: Option<(usize, LayerOp)> = None;
                    let mut drop_target: Option<(String, String)> = None;
                    for rev_i in (0..count).rev() {
                        let layer = &app.project.layers[rev_i];
                        let is_sel = app.selected_layer_id.as_deref() == Some(&layer.id);
                        let target_id = layer.id.clone();
                        let row = ui.dnd_drag_source(
                            ui.make_persistent_id(("layer_drag", &layer.id)),
                            LayerDragPayload(layer.id.clone()),
                            |ui| {
                                ui.horizontal(|ui| {
                                    let eye_icon = if layer.visible {
                                        AppIcon::Eye
                                    } else {
                                        AppIcon::EyeOff
                                    };
                                    if icon_button(ui, eye_icon, "")
                                        .on_hover_text(tr("Скрыть или показать слой"))
                                        .clicked()
                                    {
                                        action = Some((rev_i, LayerOp::ToggleVis));
                                    }
                                    let name_width = (ui.available_width() - 112.0).max(42.0);
                                    if ui
                                        .add_sized(
                                            [name_width, 25.0],
                                            egui::Button::selectable(is_sel, &layer.name).truncate(),
                                        )
                                        .on_hover_text(format!(
                                            "{}\n{}",
                                            layer.image_path,
                                            tr("Клик: выбрать • Перетаскивание: изменить порядок")
                                        ))
                                        .clicked()
                                    {
                                        action = Some((rev_i, LayerOp::Select));
                                    }
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if icon_button(ui, AppIcon::Trash, "")
                                            .on_hover_text(tr("Удалить слой"))
                                            .clicked()
                                        {
                                            action = Some((rev_i, LayerOp::Remove));
                                        }
                                        if ui
                                            .add_enabled(rev_i > 0, |ui: &mut egui::Ui| {
                                                icon_button(ui, AppIcon::ArrowDown, "")
                                            })
                                            .on_hover_text(tr("Опустить ниже"))
                                            .clicked()
                                        {
                                            action = Some((rev_i, LayerOp::Down));
                                        }
                                        if ui
                                            .add_enabled(rev_i + 1 < count, |ui: &mut egui::Ui| {
                                                icon_button(ui, AppIcon::ArrowUp, "")
                                            })
                                            .on_hover_text(tr("Поднять выше"))
                                            .clicked()
                                        {
                                            action = Some((rev_i, LayerOp::Up));
                                        }
                                    });
                                });
                            },
                        );
                        if row.response.dnd_hover_payload::<LayerDragPayload>().is_some() {
                            ui.painter().rect_stroke(
                                row.response.rect,
                                4.0,
                                egui::Stroke::new(2.0_f32, pal.accent),
                                egui::StrokeKind::Inside,
                            );
                        }
                        if let Some(payload) = row.response.dnd_release_payload::<LayerDragPayload>() {
                            drop_target = Some((payload.0.clone(), target_id));
                        }
                    }

                    if let Some((idx, op)) = action {
                        match op {
                            LayerOp::Select => {
                                app.selected_layer_id = Some(app.project.layers[idx].id.clone());
                            }
                            LayerOp::ToggleVis => {
                                app.push_design_undo();
                                app.project.layers[idx].visible = !app.project.layers[idx].visible;
                                app.mark_preview_dirty();
                            }
                            LayerOp::Up => app.move_layer_up(idx),
                            LayerOp::Down => app.move_layer_down(idx),
                            LayerOp::Remove => app.remove_layer(idx),
                        }
                    }
                    if let Some((source_id, target_id)) = drop_target {
                        let from = app.project.layers.iter().position(|layer| layer.id == source_id);
                        let to = app.project.layers.iter().position(|layer| layer.id == target_id);
                        if let (Some(from), Some(to)) = (from, to) {
                            app.move_layer_to(from, to);
                        }
                    }
                }
            });

            if let Some(sel_idx) = app.selected_layer_index() {
                ui.add_space(6.0);
                let before_layer = app.capture_design_snapshot();
                let pointer_down = ui.input(|i| i.pointer.any_down());
                let mut discrete_edit = false;
                let mut dirty = false;
                let mut text_changed = false;

                section_card(ui, &pal, tr("Активный слой"), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if icon_button(ui, AppIcon::Plus, tr("Дублировать"))
                            .on_hover_text(tr("Создать копию активного слоя"))
                            .clicked()
                        {
                            app.duplicate_selected_layer();
                        }
                        if ui.button(tr("Зеркало X")).on_hover_text(tr("Добавить зеркальную копию по горизонтали")).clicked() {
                            app.mirror_selected_layer(true);
                        }
                        if ui.button(tr("Зеркало Y")).on_hover_text(tr("Добавить зеркальную копию по вертикали")).clicked() {
                            app.mirror_selected_layer(false);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr("Копии по кругу:"));
                        ui.add(egui::DragValue::new(&mut app.radial_copy_count).range(2..=32));
                        if ui.button(tr("Создать")).on_hover_text(tr("Равномерно распределить копии по 360°")).clicked() {
                            app.radial_copy_selected_layer(app.radial_copy_count);
                        }
                    });
                    ui.add_space(4.0);
                    let layer = &mut app.project.layers[sel_idx];
                    if let Some(style) = &mut layer.text {
                        ui.label(egui::RichText::new(tr("Текст")).strong().size(12.0));
                        text_changed |= ui
                            .add(egui::TextEdit::multiline(&mut style.text).desired_width(220.0).desired_rows(3))
                            .changed();

                        let selected_font = style
                            .font_path
                            .as_ref()
                            .and_then(|path| {
                                system_fonts().iter().find(|font| {
                                    font.path.to_string_lossy().as_ref() == path.as_str()
                                })
                            })
                            .map(|font| font.name.clone())
                            .unwrap_or_else(|| tr("Системный по умолчанию").to_string());
                        ui.horizontal(|ui| {
                            ui.label(tr("Шрифт:"));
                            egui::ComboBox::from_id_salt("text_system_font")
                                .selected_text(selected_font)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(style.font_path.is_none(), tr("Системный по умолчанию"))
                                        .clicked()
                                    {
                                        style.font_path = None;
                                        text_changed = true;
                                    }
                                    for font in system_fonts() {
                                        let path = font.path.to_string_lossy().to_string();
                                        if ui
                                            .selectable_label(
                                                style.font_path.as_deref() == Some(path.as_str()),
                                                &font.name,
                                            )
                                            .clicked()
                                        {
                                            style.font_path = Some(path);
                                            text_changed = true;
                                        }
                                    }
                                });
                        });

                        ui.horizontal_wrapped(|ui| {
                            ui.label(tr("Размер шрифта, мм:"));
                            text_changed |= ui
                                .add(egui::DragValue::new(&mut style.font_size_mm).speed(0.1).range(0.5..=12.0))
                                .changed();
                            ui.label(tr("Между буквами, мм:"));
                            text_changed |= ui
                                .add(egui::DragValue::new(&mut style.letter_spacing_mm).speed(0.1).range(-2.0..=5.0))
                                .changed();
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tr("Между словами, мм:"));
                            text_changed |= ui
                                .add(egui::DragValue::new(&mut style.word_spacing_mm).speed(0.5).range(0.0..=20.0))
                                .changed();
                            if style.layout == TextLayout::Straight {
                                ui.label(tr("Между строками, мм:"));
                                text_changed |= ui
                                    .add(egui::DragValue::new(&mut style.line_spacing_mm).speed(0.5).range(0.0..=20.0))
                                    .changed();
                            }
                        });

                        let mut arc_enabled = style.layout == TextLayout::Arc;
                        if ui
                            .checkbox(&mut arc_enabled, tr("По дуге"))
                            .on_hover_text(tr("Изогнуть текст вдоль окружности диска"))
                            .changed()
                        {
                            style.layout = if arc_enabled { TextLayout::Arc } else { TextLayout::Straight };
                            text_changed = true;
                        }
                        if arc_enabled {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(tr("Радиус, мм:"));
                                text_changed |= ui
                                    .add(egui::DragValue::new(&mut style.radius_mm).speed(0.5).range(5.0..=60.0))
                                    .changed();
                                ui.label(tr("Центр дуги, °:"));
                                text_changed |= ui
                                    .add(egui::DragValue::new(&mut style.center_angle_deg).speed(1.0).range(-180.0..=180.0))
                                    .changed();
                            });
                            let mut auto_span = style.arc_span_deg <= 0.0;
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .checkbox(&mut auto_span, tr("Автоматический угол"))
                                    .on_hover_text(tr("Вычислять угол по длине текста и расстоянию до центра"))
                                    .changed()
                                {
                                    style.arc_span_deg = if auto_span { 0.0 } else { 120.0 };
                                    text_changed = true;
                                }
                                if auto_span {
                                    if let Ok(angle) = automatic_arc_span_deg(style) {
                                        ui.label(crate::tf!("{:.1}°", "{:.1}°", angle));
                                    }
                                } else {
                                    text_changed |= ui
                                        .add(egui::DragValue::new(&mut style.arc_span_deg).speed(5.0).range(1.0..=360.0))
                                        .changed();
                                }
                                text_changed |= ui
                                    .checkbox(&mut style.clockwise, tr("По часовой"))
                                    .changed();
                            });
                        }
                        if text_changed {
                            dirty = true;
                            discrete_edit = true;
                        }
                        ui.separator();
                    }
                    dirty |= ui
                        .add(
                            egui::Slider::new(&mut layer.opacity, 0.0..=1.0)
                                .text(tr("Непрозрачность"))
                                .fixed_decimals(2),
                        )
                        .on_hover_text(tr("Прозрачность слоя поверх нижних слоёв"))
                        .changed();

                    ui.separator();
                    ui.label(egui::RichText::new(tr("Рисование на слое")).strong().size(11.5));
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt("paint_tool")
                            .selected_text(match app.paint_tool {
                                PaintTool::Off => tr("Выключено"),
                                PaintTool::Brush => tr("Кисть"),
                                PaintTool::Eraser => tr("Ластик"),
                                PaintTool::Line => tr("Линия"),
                                PaintTool::Ring => tr("Кольцо"),
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut app.paint_tool, PaintTool::Off, tr("Выключено"));
                                ui.selectable_value(&mut app.paint_tool, PaintTool::Brush, tr("Кисть"));
                                ui.selectable_value(&mut app.paint_tool, PaintTool::Eraser, tr("Ластик"));
                                ui.selectable_value(&mut app.paint_tool, PaintTool::Line, tr("Линия"));
                                ui.selectable_value(&mut app.paint_tool, PaintTool::Ring, tr("Кольцо"));
                            });
                        ui.label(tr("Размер, мм:"));
                        ui.add(egui::DragValue::new(&mut app.paint_radius_mm).speed(0.1).range(0.1..=10.0));
                        ui.checkbox(&mut app.paint_dark, tr("Тёмный цвет"));
                    });

                    ui.separator();
                    ui.label(egui::RichText::new(tr("Яркость и шум слоя")).strong().size(11.5));
                    dirty |= ui
                        .add(
                            egui::Slider::new(&mut layer.brightness, -64.0..=64.0)
                                .text(tr("Яркость"))
                                .fixed_decimals(1),
                        )
                        .on_hover_text(tr("Индивидуальный сдвиг яркости этого слоя (-64..+64)"))
                        .changed();
                    dirty |= ui
                        .add(
                            egui::Slider::new(&mut layer.contrast, 0.4..=2.5)
                                .text(tr("Контраст"))
                                .fixed_decimals(2),
                        )
                        .on_hover_text(tr("Индивидуальный контраст этого слоя (0.4..2.5)"))
                        .changed();

                    if app.settings.show_advanced {
                        let mut has_override = layer.dither_algorithm_override.is_some()
                            || layer.dither_strength_override.is_some();
                        if ui
                            .checkbox(&mut has_override, tr("Свой дизеринг/шум слоя"))
                            .on_hover_text(tr("Включить отдельный алгоритм и силу шума для этого слоя"))
                            .changed()
                        {
                            if has_override {
                                layer.dither_algorithm_override = Some(DitherAlgorithm::ALL[0]);
                                layer.dither_strength_override = Some(0.45);
                            } else {
                                layer.dither_algorithm_override = None;
                                layer.dither_strength_override = None;
                            }
                            dirty = true;
                            discrete_edit = true;
                        }
                        if has_override {
                            let alg = layer
                                .dither_algorithm_override
                                .get_or_insert(DitherAlgorithm::ALL[0]);
                            egui::ComboBox::from_id_salt("layer_dither_alg")
                                .selected_text(tr(alg.label_ru()))
                                .show_ui(ui, |ui| {
                                    for a in DitherAlgorithm::ALL {
                                        if ui.selectable_value(alg, a, tr(a.label_ru())).changed() {
                                            dirty = true;
                                            discrete_edit = true;
                                        }
                                    }
                                });
                            let strg = layer.dither_strength_override.get_or_insert(0.45);
                            dirty |= ui
                                .add(
                                    egui::Slider::new(strg, 0.0..=1.0)
                                        .text(tr("Сила шума"))
                                        .fixed_decimals(2),
                                )
                                .on_hover_text(tr("Амплитуда шума слоя в допустимом диапазоне 0..1"))
                                .changed();
                        }
                    }

                    ui.separator();
                    ui.label(egui::RichText::new(tr("Трансформация (стрелки: 0.25 мм)")).strong().size(11.5));
                    let t = &mut layer.transform;
                    dirty |= ui
                        .add(egui::Slider::new(&mut t.scale, 0.05..=5.0).text(tr("Масштаб")))
                        .changed();
                    dirty |= ui
                        .add(egui::Slider::new(&mut t.rotation_deg, -180.0..=180.0).text(tr("Поворот°")))
                        .changed();
                    dirty |= ui
                        .add(egui::Slider::new(&mut t.offset_x_mm, -65.0..=65.0).text(tr("Сдвиг X")))
                        .changed();
                    dirty |= ui
                        .add(egui::Slider::new(&mut t.offset_y_mm, -65.0..=65.0).text(tr("Сдвиг Y")))
                        .changed();
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .checkbox(&mut t.invert_colors, tr("Инверсия"))
                            .on_hover_text(tr("Инвертировать светлые/тёмные тона слоя"))
                            .changed()
                        {
                            dirty = true;
                            discrete_edit = true;
                        }
                        if ui
                            .checkbox(&mut t.flip_x, tr("Отразить X"))
                            .on_hover_text(tr("Зеркально отразить слой по горизонтали"))
                            .changed()
                        {
                            dirty = true;
                            discrete_edit = true;
                        }
                        if ui
                            .checkbox(&mut t.flip_y, tr("Отразить Y"))
                            .on_hover_text(tr("Зеркально отразить слой по вертикали"))
                            .changed()
                        {
                            dirty = true;
                            discrete_edit = true;
                        }
                        if ui
                            .checkbox(&mut t.keep_aspect, tr("Пропорции"))
                            .on_hover_text(tr("Сохранять соотношение сторон"))
                            .changed()
                        {
                            dirty = true;
                            discrete_edit = true;
                        }
                        if icon_button(ui, AppIcon::Refresh, tr("Сброс"))
                            .on_hover_text(tr("Сбросить смещение, масштаб и поворот слоя"))
                            .clicked()
                        {
                            t.scale = 1.0;
                            t.offset_x_mm = 0.0;
                            t.offset_y_mm = 0.0;
                            t.rotation_deg = 0.0;
                            dirty = true;
                            discrete_edit = true;
                        }
                    });
                });

                if text_changed {
                    app.refresh_text_layer(sel_idx);
                }
                if dirty {
                    app.commit_design_undo_gesture(pointer_down && !discrete_edit, before_layer);
                    app.mark_preview_dirty();
                }
            }

            if app.project.parameters.family != DiscFamily::Cd {
                ui.add_space(6.0);
                section_card(ui, &pal, tr("Гибридный диск (данные + рисунок)"), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let _ = file_chip(ui, &pal, &app.project.data_directory, tr("Папка не выбрана"));
                        if icon_button(ui, AppIcon::FolderOpen, "")
                            .on_hover_text(tr("Выбрать папку с реальными файлами для ISO9660"))
                            .clicked()
                        {
                            if let Some(p) = pick_folder() {
                                app.project.data_directory = p.to_string_lossy().to_string();
                            }
                        }
                        if !app.project.data_directory.is_empty()
                            && icon_button(ui, AppIcon::Close, "")
                                .on_hover_text(tr("Очистить папку данных"))
                                .clicked()
                        {
                            app.project.data_directory.clear();
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr("Метка:"));
                        ui.add(
                            egui::TextEdit::singleline(&mut app.project.volume_label)
                                .desired_width(120.0),
                        )
                        .on_hover_text(tr("Метка тома ISO9660/Joliet"));
                    });
                    ui.checkbox(&mut app.project.files_at_outer_ring, tr("Файлы по внешнему краю"))
                        .on_hover_text(tr("Разместить файлы данных у внешнего края, а рисунок ближе к центру"));
                });
            }
        });
}

fn show_prerender_and_master(app: &mut StudioApp, ui: &mut egui::Ui) {
    let pal = app.palette();
    egui::ScrollArea::vertical()
        .id_salt("design_right_prerender")
        .show(ui, |ui| {
            section_card(ui, &pal, tr("Пре-рендер прожига"), |ui| {
                ui.horizontal_wrapped(|ui| {
                    badge(ui, tr("Симуляция записи (dither + тон)"), pal.accent);
                    if app.preview_rendering {
                        badge(ui, tr("Рендер..."), pal.warning);
                    }
                });

                ui.add_space(6.0);
                let avail = (ui.available_width() - 8.0).clamp(150.0, 290.0);
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(avail, avail), egui::Sense::click());
                ui.painter().rect_filled(rect, 8.0, pal.bg_log);
                let img_rect = rect.shrink(4.0);
                if let Some(ref tex) = app.design_tex {
                    ui.painter().image(
                        tex.id(),
                        img_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                    if app.settings.show_loupe {
                        resp.clone().on_hover_ui_at_pointer(|ui| {
                            let screen = ui.ctx().content_rect();
                            let side = 440.0_f32
                                .min(screen.width() - 40.0)
                                .min(screen.height() - 70.0)
                                .max(160.0);
                            let (hover_rect, _) = ui.allocate_exact_size(
                                egui::vec2(side, side),
                                egui::Sense::hover(),
                            );
                            ui.painter().image(
                                tex.id(),
                                hover_rect,
                                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                egui::Color32::WHITE,
                            );
                            ui.label(tr("Клик по пре-рендеру — открыть в отдельном окне"));
                        });
                    }
                }
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ZoomIn);
                    ui.painter().rect_stroke(
                        rect,
                        8.0,
                        egui::Stroke::new(1.5_f32, pal.accent),
                        egui::StrokeKind::Inside,
                    );
                }
                if resp.clicked() {
                    app.show_preview_modal = true;
                }
            });

            ui.add_space(6.0);
            let before_master = app.capture_design_snapshot();
            let pointer_down = ui.input(|i| i.pointer.any_down());
            let mut dirty = false;
            let mut discrete_edit = false;
            section_card(ui, &pal, tr("Общий тон и дизеринг (мастер)"), |ui| {
                let p = &mut app.project.parameters;
                ui.horizontal(|ui| {
                    ui.label(tr("Алгоритм:"));
                    egui::ComboBox::from_id_salt("master_dither_alg")
                        .selected_text(tr(p.tone.algorithm.label_ru()))
                        .show_ui(ui, |ui| {
                            for alg in DitherAlgorithm::ALL {
                                if ui
                                    .selectable_value(&mut p.tone.algorithm, alg, tr(alg.label_ru()))
                                    .changed()
                                {
                                    dirty = true;
                                    discrete_edit = true;
                                }
                            }
                        })
                        .response
                        .on_hover_text(tr("Базовый алгоритм дизеринга для всех слоёв без переопределения"));
                });

                dirty |= ui
                    .add(
                        egui::Slider::new(&mut p.tone.dither_strength, 0.0..=1.0)
                            .text(tr("Сила шума"))
                            .fixed_decimals(2),
                    )
                    .on_hover_text(tr("Амплитуда шума перед квантованием тонов (0..1)"))
                    .changed();
                dirty |= ui
                    .add(
                        egui::Slider::new(&mut p.tone.brightness, -64.0..=64.0)
                            .text(tr("Мастер яркость"))
                            .fixed_decimals(1),
                    )
                    .on_hover_text(tr("Общая яркость итоговой композиции всех слоёв (-64..+64)"))
                    .changed();
                dirty |= ui
                    .add(
                        egui::Slider::new(&mut p.tone.contrast, 0.4..=2.5)
                            .text(tr("Мастер контраст"))
                            .fixed_decimals(2),
                    )
                    .on_hover_text(tr("Общий контраст итоговой композиции (0.4..2.5)"))
                    .changed();
                if ui
                    .checkbox(&mut p.tone.srgb_linearization, tr("sRGB гамма"))
                    .on_hover_text(tr("Перевод в линейную яркость перед дизерингом для ровных полутонов"))
                    .changed()
                {
                    dirty = true;
                    discrete_edit = true;
                }

                if p.family == DiscFamily::BluRay {
                    if ui
                        .checkbox(&mut p.bluray_invert_mapping, tr("Инверсия отражения BD"))
                        .on_hover_text(tr("Поменять светлые/тёмные биты для Blu-ray носителя"))
                        .changed()
                    {
                        dirty = true;
                        discrete_edit = true;
                    }
                } else if p.family == DiscFamily::Cd {
                    ui.checkbox(&mut app.project.cd_interleave, tr("CD CIRC интерливинг"))
                        .on_hover_text(tr("Обязательное перемежение кадров ECMA-130 для CD Audio"));
                    ui.checkbox(&mut app.project.write_cue, tr("Создавать .cue"))
                        .on_hover_text(tr("Сохранять CUE-разметку рядом с WAV-файлом"));
                }
            });

            if dirty {
                app.commit_design_undo_gesture(pointer_down && !discrete_edit, before_master);
                app.mark_preview_dirty();
            }

            ui.add_space(8.0);
            let ready_for_gen = !app.project.layers.is_empty();
            if next_step_button(ui, &pal, ready_for_gen, tr("Далее: Генерация и проверка"))
                .on_hover_text(tr("Перейти к сборке ISO/WAV образа и проверке Readback"))
                .clicked()
            {
                app.mode = WorkspaceMode::Project(ProjectStage::Generate);
            }
        });
}

pub fn show_preview_window(app: &mut StudioApp, ctx: &egui::Context) {
    let mut open = app.show_preview_modal;
    let pal = app.palette();
    egui::Window::new(tr("Пре-рендер прожига"))
        .open(&mut open)
        .resizable(true)
        .default_width(680.0)
        .default_height(700.0)
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                let side = 620.0_f32.min(ui.available_width() - 16.0);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
                ui.painter().rect_filled(rect, 8.0, pal.bg_log);
                if let Some(ref tex) = app.design_tex {
                    ui.painter().image(
                        tex.id(),
                        rect.shrink(4.0),
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                } else {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        tr("Пре-рендер ещё не готов"),
                        egui::FontId::proportional(16.0),
                        pal.text_muted,
                    );
                }
            });
        });
    app.show_preview_modal = open;
}

fn short_label(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let mut shortened: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    shortened.push('…');
    shortened
}

struct LayerDragPayload(String);

enum LayerOp {
    Select,
    ToggleVis,
    Up,
    Down,
    Remove,
}
