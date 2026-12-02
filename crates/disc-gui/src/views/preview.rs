use std::path::PathBuf;
use eframe::egui;
use disc_core::DiscFamily;

use crate::i18n::tr;
use crate::app::{ActiveJob, ProjectStage, StudioApp, WorkspaceMode};
use crate::dialogs::{pick_burn_file, pick_output_image};
use crate::icons::{icon_button, AppIcon};
use crate::theme::{badge, file_chip, next_step_button, section_card};

pub fn show(app: &mut StudioApp, ui: &mut egui::Ui) {
    let pal = app.palette();
    egui::ScrollArea::vertical().show(ui, |ui| {
        section_card(ui, &pal, tr("1. Сборка образа диска"), |ui| {
            let fam = app.project.parameters.family;
            ui.horizontal_wrapped(|ui| {
                badge(ui, fam.label(), pal.accent);
                badge(
                    ui,
                    &crate::tf!("Слоёв: {}","Layers: {}", app.project.layers.iter().filter(|l| l.visible).count()),
                    pal.success,
                );
                if app.settings.show_advanced {
                    badge(
                        ui,
                        &crate::tf!("R={:.2}..{:.2} мм","R={:.2}..{:.2} mm",
                            app.project.parameters.inner_radius_mm,
                            app.project.parameters.outer_radius_mm
                        ),
                        pal.text_muted,
                    );
                }
            });

            if app.settings.show_advanced {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("Тестовое ограничение (секторов, 0 = весь диск):"));
                    ui.add(
                        egui::DragValue::new(&mut app.max_test_sectors)
                            .speed(1024)
                            .range(0..=app.project.parameters.total_sectors),
                    )
                    .on_hover_text(tr("Позволяет быстро собрать укороченный тестовый образ для проверки на RW"));
                });
            }

            ui.add_space(8.0);
            let default_out = match fam {
                DiscFamily::Cd => "disc_audio.wav",
                DiscFamily::Dvd => "disc_design.iso",
                DiscFamily::BluRay => "bd_design.iso",
            };
            let is_cd = fam == DiscFamily::Cd;
            let busy = app.active_job.is_some();

            if ui
                .add_enabled(!busy, |ui: &mut egui::Ui| {
                    icon_button(ui, AppIcon::Save, tr("Сгенерировать образ диска..."))
                })
                .on_hover_text(tr("Скомпоновать готовый .iso (DVD/BD) или .wav+.cue (CD)"))
                .clicked()
            {
                if let Some(p) = pick_output_image(default_out, is_cd) {
                    app.start_generation(p, false);
                }
            }

            ui.add_space(6.0);
            ui.add(
                egui::ProgressBar::new((app.gen_percent / 100.0).clamp(0.0, 1.0))
                    .show_percentage()
                    .animate(matches!(app.active_job, Some(ActiveJob::Generating))),
            );
            ui.label(egui::RichText::new(&app.gen_status).size(12.0).color(pal.text_muted));
            let _ = file_chip(ui, &pal, &app.project.output_path, tr("Образ ещё не создан"));

            ui.add_space(8.0);
            let image_ready = !app.burn_file_path.trim().is_empty()
                && PathBuf::from(app.burn_file_path.trim()).exists();
            if next_step_button(ui, &pal, image_ready, tr("Далее: Перейти к записи на диск"))
                .on_hover_text(tr("Открыть страницу проверки привода и прожига"))
                .clicked()
            {
                app.mode = WorkspaceMode::Project(ProjectStage::Burn);
            }
        });

        ui.add_space(8.0);

        section_card(ui, &pal, tr("2. Проверка готового образа"), |ui| {
            ui.horizontal_wrapped(|ui| {
                let _ = file_chip(ui, &pal, &app.readback_path, tr("Файл .iso / .wav не выбран"));
                if icon_button(ui, AppIcon::FolderOpen, tr("Выбрать..."))
                    .on_hover_text(tr("Выбрать образ и посмотреть, как будет выглядеть записанный диск"))
                    .clicked()
                {
                    if let Some(p) = pick_burn_file() {
                        app.readback_path = p.to_string_lossy().to_string();
                    }
                }
                if app.settings.show_advanced && app.project.parameters.family == DiscFamily::Cd {
                    ui.checkbox(&mut app.readback_deinterleave, tr("CD деинтерливинг"));
                }
                let can_rb = app.active_job.is_none()
                    && !app.readback_path.is_empty()
                    && PathBuf::from(&app.readback_path).exists();
                if ui
                    .add_enabled(can_rb, |ui: &mut egui::Ui| {
                        icon_button(ui, AppIcon::Search, tr("Проверить образ"))
                    })
                    .on_hover_text(tr("Восстановить изображение из готового образа для визуальной проверки"))
                    .clicked()
                {
                    app.start_readback();
                }
            });

            ui.add_space(6.0);
            ui.label(egui::RichText::new(&app.readback_status).size(11.5).color(pal.text_muted));

            if let Some(ref tex) = app.readback_tex {
                ui.add_space(6.0);
                let side = 320.0_f32.min(ui.available_width() - 16.0);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
                ui.painter().image(
                    tex.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
        });
    });
}
