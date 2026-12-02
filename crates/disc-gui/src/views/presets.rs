use eframe::egui;

use crate::i18n::tr;
use crate::app::StudioApp;
use crate::icons::{icon_button, AppIcon};
use crate::theme::{badge, section_card};

pub fn show_window(app: &mut StudioApp, ctx: &egui::Context) {
    let mut open = app.show_presets_modal;
    let mut should_close = false;
    let pal = app.palette();

    egui::Window::new(tr("Пресеты и параметры дисков"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(740.0)
        .default_height(540.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if icon_button(ui, AppIcon::Target, tr("Создать новый пресет (Калибровка)"))
                    .on_hover_text(tr("Запустить мастер калибровки на основе активного пресета"))
                    .clicked()
                {
                    let seed = app.project.preset_id.clone();
                    should_close = true;
                    app.enter_calibration_wizard(Some(&seed));
                }
            });
            ui.add_space(6.0);

            egui::ScrollArea::vertical()
                .id_salt("presets_modal_list")
                .show(ui, |ui| {
                    let all_presets = app.preset_store.all().to_vec();
                    let mut to_apply: Option<String> = None;
                    let mut to_calibrate: Option<String> = None;
                    let mut to_delete: Option<String> = None;

                    for p in &all_presets {
                        let active = p.id == app.project.preset_id;
                        section_card(ui, &pal, &p.name, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                badge(ui, p.family.label(), pal.accent);
                                if p.is_user {
                                    badge(ui, tr("Пользовательский"), pal.success);
                                }
                                if active {
                                    badge(ui, tr("В проекте"), pal.warning);
                                }
                                if let Some(spd) = p.calibrated_speed {
                                    badge(ui, &crate::tf!("Скорость: {:.1}x","Speed: {:.1}x", spd), pal.accent);
                                }
                                if app.settings.show_advanced {
                                    if let Some(ref t) = p.preferred_burn_tool {
                                        badge(ui, &crate::tf!("Утилита: {}","Utility: {}", t), pal.text_muted);
                                    }
                                }
                            });
                            if app.settings.show_advanced {
                                ui.label(
                                    egui::RichText::new(crate::tf!("R={:.4}..{:.4} мм | Сект: {}/{} | Bit={:.2} нм | V={:.1} мм/с | c1={:.6}, c2={:.6}, c3={:.6}","R={:.4}..{:.4} mm | Sectors: {}/{} | Bit={:.2} nm | V={:.1} mm/s | c1={:.6}, c2={:.6}, c3={:.6}",
                                        p.inner_radius_mm,
                                        p.outer_radius_mm,
                                        p.usable_sectors,
                                        p.total_sectors,
                                        p.channel_bit_nm,
                                        p.linear_velocity_mm_s,
                                        p.pitch_linear,
                                        p.pitch_quadratic,
                                        p.pitch_cubic,
                                    ))
                                    .monospace()
                                    .size(11.0),
                                );
                            }
                            if !p.description.is_empty() {
                                ui.label(egui::RichText::new(&p.description).size(11.5).color(pal.text_muted));
                            }
                            ui.horizontal_wrapped(|ui| {
                                if icon_button(ui, AppIcon::Check, tr("Применить в проект"))
                                    .on_hover_text(tr("Переключить открытый проект на этот пресет"))
                                    .clicked()
                                {
                                    to_apply = Some(p.id.clone());
                                }
                                if icon_button(ui, AppIcon::Target, tr("Калибровать на основе"))
                                    .on_hover_text(tr("Открыть мастер калибровки с этим пресетом"))
                                    .clicked()
                                {
                                    to_calibrate = Some(p.id.clone());
                                }
                                if p.is_user
                                    && icon_button(ui, AppIcon::Trash, tr("Удалить"))
                                        .on_hover_text(tr("Удалить пользовательский пресет"))
                                        .clicked()
                                {
                                    to_delete = Some(p.id.clone());
                                }
                            });
                        });
                        ui.add_space(4.0);
                    }

                    if let Some(id) = to_apply {
                        app.apply_preset_to_project(&id);
                    }
                    if let Some(id) = to_calibrate {
                        should_close = true;
                        app.enter_calibration_wizard(Some(&id));
                    }
                    if let Some(id) = to_delete {
                        let _ = app.preset_store.delete_user_preset(&id);
                    }

                    if app.settings.show_advanced {
                        ui.add_space(6.0);
                        section_card(ui, &pal, tr("Ручная подстройка геометрии текущего проекта"), |ui| {
                            let p = &mut app.project.parameters;
                        let mut changed = false;
                        egui::Grid::new("preset_manual_grid")
                            .num_columns(4)
                            .spacing([10.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(tr("R_in (мм):"));
                                changed |= ui
                                    .add(
                                        egui::DragValue::new(&mut p.inner_radius_mm)
                                            .speed(0.005)
                                            .max_decimals(5),
                                    )
                                    .changed();
                                ui.label(tr("R_out (мм):"));
                                changed |= ui
                                    .add(
                                        egui::DragValue::new(&mut p.outer_radius_mm)
                                            .speed(0.005)
                                            .max_decimals(5),
                                    )
                                    .changed();
                                ui.end_row();

                                ui.label("Pitch c1:");
                                changed |= ui
                                    .add(egui::DragValue::new(&mut p.pitch_linear).speed(1e-5).max_decimals(7))
                                    .changed();
                                ui.label("Pitch c2:");
                                changed |= ui
                                    .add(egui::DragValue::new(&mut p.pitch_quadratic).speed(1e-5).max_decimals(7))
                                    .changed();
                                ui.end_row();

                                ui.label("Pitch c3:");
                                changed |= ui
                                    .add(egui::DragValue::new(&mut p.pitch_cubic).speed(1e-5).max_decimals(7))
                                    .changed();
                                ui.label(tr("Bit нм:"));
                                changed |= ui
                                    .add(egui::DragValue::new(&mut p.channel_bit_nm).speed(0.1).max_decimals(2))
                                    .changed();
                                ui.end_row();
                            });
                            if changed {
                                app.mark_preview_dirty();
                            }
                        });
                    }
                });

            ui.add_space(6.0);
            section_card(ui, &pal, tr("Где хранятся пользовательские пресеты"), |ui| {
                let path = disc_core::presets::app_config_dir().join("user_presets.json");
                ui.label(
                    egui::RichText::new(path.to_string_lossy())
                        .monospace()
                        .size(11.5),
                );
                if icon_button(ui, AppIcon::Copy, tr("Скопировать путь")).clicked() {
                    ui.ctx().copy_text(path.to_string_lossy().into_owned());
                }
            });
        });

    app.show_presets_modal = open && !should_close;
}
