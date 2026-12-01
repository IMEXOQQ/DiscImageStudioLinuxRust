use eframe::egui;
use disc_core::DiscFamily;

use crate::app::{CalibStage, ProjectStage, StudioApp, WorkspaceMode};
use crate::dialogs::pick_project_open;
use crate::icons::{icon_button_min_w, icon_button, AppIcon};
use crate::theme::{badge, file_chip, section_card, split_columns_draggable};

pub fn show(app: &mut StudioApp, ui: &mut egui::Ui) {
    let pal = app.palette();
    let total_w = ui.available_width();

    if total_w >= 820.0 {
        let gap = 8.0_f32;
        let left_w = (total_w * 0.50).clamp(340.0, total_w - 300.0);
        let right_w = (total_w - left_w - gap).max(260.0);
        split_columns_draggable(
            ui,
            [left_w, right_w],
            gap,
            &pal,
            "launcher_cols",
            |_, _| {},
            |col, ui| match col {
                0 => show_actions_column(app, ui),
                _ => show_recents_and_drive_column(app, ui),
            },
        );
    } else {
        egui::ScrollArea::vertical().show(ui, |ui| {
            show_actions_column(app, ui);
            ui.add_space(8.0);
            show_recents_and_drive_column(app, ui);
        });
    }
}

fn show_actions_column(app: &mut StudioApp, ui: &mut egui::Ui) {
    let pal = app.palette();
    egui::ScrollArea::vertical()
        .id_salt("launcher_left_scroll")
        .show(ui, |ui| {
            section_card(ui, &pal, "Быстрый старт", |ui| {
                let w = ui.available_width();
                if icon_button_min_w(ui, AppIcon::Plus, "Создать новый проект...", w)
                    .on_hover_text("Открыть форму выбора типа диска, пресета и имени проекта")
                    .clicked()
                {
                    app.open_new_project_modal();
                }

                ui.add_space(6.0);
                if icon_button_min_w(ui, AppIcon::FolderOpen, "Открыть файл проекта (.discproj.json)...", w)
                    .on_hover_text("Загрузить сохранённый проект со слоями и параметрами")
                    .clicked()
                {
                    if let Some(p) = pick_project_open() {
                        app.open_project_file(&p);
                    }
                }

                ui.add_space(6.0);
                if icon_button_min_w(ui, AppIcon::Target, "Создать пресет / Калибровка диска...", w)
                    .on_hover_text("Запустить пошаговый мастер калибровки геометрии и скорости для своего диска")
                    .clicked()
                {
                    app.open_new_calib_modal();
                }

                ui.add_space(6.0);
                if icon_button_min_w(ui, AppIcon::Presets, "Каталог пресетов и параметров", w)
                    .on_hover_text("Просмотр и редактирование встроенных и пользовательских пресетов")
                    .clicked()
                {
                    app.show_presets_modal = true;
                }
            });

            if app.has_active_project || app.has_active_calibration {
                ui.add_space(8.0);
                section_card(ui, &pal, "Открытые сессии", |ui| {
                    if app.has_active_project
                        && icon_button(
                            ui,
                            AppIcon::Disc,
                            &format!("Вернуться в проект: {}", app.project.name),
                        )
                        .on_hover_text("Продолжить работу над текущим проектом")
                        .clicked()
                    {
                        app.mode = WorkspaceMode::Project(ProjectStage::Design);
                    }
                    if app.has_active_calibration
                        && icon_button(ui, AppIcon::Crosshair, "Вернуться в мастер калибровки")
                            .on_hover_text("Продолжить открытую сессию калибровки")
                            .clicked()
                    {
                        app.mode = WorkspaceMode::CalibrationWizard(CalibStage::PhotoRectify);
                    }
                });
            }
        });
}

fn show_recents_and_drive_column(app: &mut StudioApp, ui: &mut egui::Ui) {
    let pal = app.palette();
    egui::ScrollArea::vertical()
        .id_salt("launcher_right_scroll")
        .show(ui, |ui| {
            section_card(ui, &pal, "Недавние проекты", |ui| {
                let items = app.recents.entries().to_vec();
                if items.is_empty() {
                    ui.label(
                        egui::RichText::new("Нет недавних проектов. Перетащите PNG/JPG или проект в окно.")
                            .size(12.0)
                            .color(pal.text_muted),
                    );
                } else {
                    for rec in items.iter().take(6) {
                        ui.horizontal(|ui| {
                            badge(ui, rec.family.label(), pal.accent);
                            if ui
                                .button(&rec.name)
                                .on_hover_text(&rec.path)
                                .clicked()
                            {
                                app.open_project_file(std::path::Path::new(&rec.path));
                            }
                            let _ = file_chip(ui, &pal, &rec.path, "");
                        });
                    }
                }
            });

            ui.add_space(8.0);

            section_card(ui, &pal, "Оптический привод", |ui| {
                if app.drives.is_empty() {
                    ui.label(
                        egui::RichText::new("Приводы не обнаружены.")
                            .size(12.0)
                            .color(pal.text_muted),
                    );
                } else if let Some(drv) = app.drives.get(app.selected_drive_idx) {
                    ui.label(egui::RichText::new(&drv.name).strong());
                }

                if let Some(ref m) = app.media_info {
                    ui.add_space(4.0);
                    if m.present {
                        ui.horizontal_wrapped(|ui| {
                            badge(ui, &m.media_type, pal.accent);
                            if let Some(ref mid) = m.media_id {
                                badge(ui, mid, pal.success);
                            }
                            if m.is_rewritable {
                                badge(ui, "RW", pal.warning);
                            }
                        });
                    } else {
                        ui.label(
                            egui::RichText::new("Диск не вставлен.")
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                    }
                }

                ui.add_space(6.0);
                if icon_button(ui, AppIcon::Refresh, "Обновить привод")
                    .on_hover_text("Повторно просканировать приводы и вставленный диск")
                    .clicked()
                {
                    app.refresh_drives();
                }
            });

            ui.add_space(8.0);

            section_card(ui, &pal, "Проверено на DVD", |ui| {
                if app.dvd_proof_tex.is_none() {
                    if let Ok(img) = image::load_from_memory(include_bytes!(
                        "../../../../assets/dvd-proof.jpg"
                    )) {
                        let rgba = img.to_rgba8();
                        let size = [rgba.width() as usize, rgba.height() as usize];
                        let image = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                        app.dvd_proof_tex = Some(ui.ctx().load_texture(
                            "dvd_proof",
                            image,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
                if let Some(ref tex) = app.dvd_proof_tex {
                    let side = ui.available_width().min(360.0);
                    ui.image((tex.id(), egui::vec2(side, side)));
                }
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(
                        "Реальная запись на DVD+RW после калибровки Coarse → Boundary → Fine.",
                    )
                    .size(11.5)
                    .color(pal.text_muted),
                );
            });
        });
}

pub fn show_new_project_modal(app: &mut StudioApp, ctx: &egui::Context) {
    let mut open = app.show_new_project_modal;
    let mut create_now = false;
    let pal = app.palette();

    egui::Window::new("Создать новый проект")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(460.0)
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Тип диска:");
                for fam in [DiscFamily::Dvd, DiscFamily::Cd, DiscFamily::BluRay] {
                    if ui
                        .selectable_label(app.launcher_family == fam, fam.label())
                        .clicked()
                    {
                        app.select_launcher_family(fam);
                    }
                }
            });

            ui.add_space(6.0);
            let family_presets: Vec<(String, String)> = app
                .preset_store
                .by_family(app.launcher_family)
                .into_iter()
                .map(|p| (p.id.clone(), p.name.clone()))
                .collect();

            let cur_name = family_presets
                .iter()
                .find(|(id, _)| id == &app.launcher_preset_id)
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| "Выберите пресет".into());

            ui.horizontal(|ui| {
                ui.label("Пресет:");
                egui::ComboBox::from_id_salt("modal_launcher_preset")
                    .selected_text(cur_name)
                    .width(340.0)
                    .show_ui(ui, |ui| {
                        for (id, name) in &family_presets {
                            ui.selectable_value(&mut app.launcher_preset_id, id.clone(), name);
                        }
                    });
            });

            if let Some(p) = app.preset_store.by_id(&app.launcher_preset_id).cloned() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    badge(
                        ui,
                        &format!("R={:.2}..{:.2} мм", p.inner_radius_mm, p.outer_radius_mm),
                        pal.accent,
                    );
                    badge(ui, &format!("{} сект.", p.usable_sectors), pal.text_muted);
                    if let Some(spd) = p.calibrated_speed {
                        badge(ui, &format!("{:.1}x", spd), pal.success);
                    }
                });
            }

            if let Some(ref m) = app.media_info {
                if m.present {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        badge(ui, &format!("В приводе: {}", m.media_type), pal.success);
                        if ui.button("Подобрать по диску").clicked() {
                            if let Some(suggested) = app
                                .preset_store
                                .suggest_for_media(&m.media_type, m.media_id.as_deref())
                                .cloned()
                            {
                                app.launcher_family = suggested.family;
                                app.launcher_preset_id = suggested.id;
                            }
                        }
                    });
                }
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Название:");
                ui.add(
                    egui::TextEdit::singleline(&mut app.launcher_project_name)
                        .desired_width(330.0),
                );
            });

            ui.add_space(10.0);
            if icon_button_min_w(ui, AppIcon::Check, "Создать и открыть редактор", ui.available_width())
                .clicked()
            {
                create_now = true;
            }
        });

    app.show_new_project_modal = open;
    if create_now {
        let id = app.launcher_preset_id.clone();
        let name = app.launcher_project_name.clone();
        app.start_project_with_preset(&id, &name);
    }
}

pub fn show_new_calib_modal(app: &mut StudioApp, ctx: &egui::Context) {
    let mut open = app.show_new_calib_modal;
    let mut seed_selected: Option<String> = None;
    let mut start_blank = false;

    egui::Window::new("Мастер новой калибровки и пресета")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(440.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Название калибровки:");
                ui.add(egui::TextEdit::singleline(&mut app.new_preset_name).desired_width(240.0));
            });
            ui.add_space(6.0);
            ui.label("Выберите базовый профиль диска для калибровки:");
            ui.add_space(6.0);
            let presets: Vec<(String, String)> = app
                .preset_store
                .all()
                .iter()
                .map(|p| (p.id.clone(), format!("[{}] {}", p.family.label(), p.name)))
                .collect();

            let cur = presets
                .iter()
                .find(|(id, _)| id == &app.launcher_preset_id)
                .map(|(_, l)| l.clone())
                .unwrap_or_else(|| "Базовый пресет".into());
            egui::ComboBox::from_id_salt("modal_calib_seed")
                .selected_text(cur)
                .width(380.0)
                .show_ui(ui, |ui| {
                    for (id, label) in &presets {
                        ui.selectable_value(&mut app.launcher_preset_id, id.clone(), label);
                    }
                });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if icon_button_min_w(ui, AppIcon::Target, "Начать калибровку", 220.0).clicked() {
                    seed_selected = Some(app.launcher_preset_id.clone());
                }
                if ui.button("Стандарт DVD-5").clicked() {
                    start_blank = true;
                }
            });
        });

    app.show_new_calib_modal = open;
    if let Some(id) = seed_selected {
        app.enter_calibration_wizard(Some(&id));
    } else if start_blank {
        app.enter_calibration_wizard(Some("dvd-5-120mm"));
    }
}
