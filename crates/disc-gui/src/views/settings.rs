use std::process::Command;
use eframe::egui;
use disc_burn::BurnTool;
use disc_core::logging;

use crate::app::StudioApp;
use crate::icons::{icon_button, AppIcon};
use crate::theme::{section_card, ThemePreset};

pub fn show_window(app: &mut StudioApp, ctx: &egui::Context) {
    let mut open = app.show_settings_modal;
    let pal = app.palette();
    let mut changed = false;
    let mut open_logs_modal = false;

    egui::Window::new("Настройки приложения")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(460.0)
        .show(ctx, |ui| {
            section_card(ui, &pal, "Оформление и цветовые схемы Linux", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Тема:");
                    egui::ComboBox::from_id_salt("settings_theme_combo")
                        .selected_text(app.settings.theme.label_ru())
                        .width(270.0)
                        .show_ui(ui, |ui| {
                            for preset in ThemePreset::ALL {
                                if ui
                                    .selectable_value(
                                        &mut app.settings.theme,
                                        preset,
                                        preset.label_ru(),
                                    )
                                    .on_hover_text("Применить тему оформления")
                                    .clicked()
                                {
                                    changed = true;
                                }
                            }
                        });
                });
                ui.label(
                    egui::RichText::new(
                        "«Системная» читает тему KDE Plasma (kdeglobals) или GTK (settings.ini).",
                    )
                    .size(11.0)
                    .color(pal.text_muted),
                );
            });

            ui.add_space(6.0);

            section_card(ui, &pal, "Редактор дизайна и панели", |ui| {
                changed |= ui
                    .checkbox(
                        &mut app.settings.show_guides,
                        "Показывать кольца R_in / R_out и границы",
                    )
                    .on_hover_text("Отображать внутреннюю и внешнюю рабочие зоны записи на диске")
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut app.settings.show_transform_box,
                        "Показывать рамку трансформации слоя",
                    )
                    .on_hover_text("Рамка с ручками масштабирования и вращения вокруг активного слоя")
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut app.settings.show_loupe,
                        "Включить лупу пре-рендера (3x при наведении)",
                    )
                    .on_hover_text("Увеличенное окно контроля дизеринга на превью прожига")
                    .changed();

                ui.add_space(4.0);
                if icon_button(ui, AppIcon::Refresh, "Сбросить ширину панелей")
                    .on_hover_text("Вернуть стандартную ширину левой и правой колонок")
                    .clicked()
                {
                    app.settings.left_panel_width = 268.0;
                    app.settings.right_panel_width = 300.0;
                    app.settings.calib_left_width = 335.0;
                    changed = true;
                }
            });

            ui.add_space(6.0);

            section_card(ui, &pal, "Запись и привод по умолчанию", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Утилита:");
                    egui::ComboBox::from_id_salt("settings_burn_tool")
                        .selected_text(app.settings.default_burn_tool.label_ru())
                        .show_ui(ui, |ui| {
                            for tool in BurnTool::ALL {
                                if ui
                                    .selectable_value(
                                        &mut app.settings.default_burn_tool,
                                        tool,
                                        tool.label_ru(),
                                    )
                                    .clicked()
                                {
                                    changed = true;
                                }
                            }
                        });
                });
                changed |= ui
                    .checkbox(&mut app.settings.auto_eject, "Автоматически извлекать диск (eject) после записи")
                    .on_hover_text("Открыть лоток привода по завершении успешной записи")
                    .changed();
            });

            ui.add_space(6.0);

            section_card(ui, &pal, "Логирование и диагностика", |ui| {
                let log_dir = logging::logs_dir();
                ui.label(
                    egui::RichText::new(format!("Папка логов: {}", log_dir.display()))
                        .size(11.0)
                        .color(pal.text_muted),
                );
                ui.horizontal_wrapped(|ui| {
                    if icon_button(ui, AppIcon::Terminal, "Просмотр журнала")
                        .on_hover_text("Показать последние события из файла лога")
                        .clicked()
                    {
                        open_logs_modal = true;
                    }
                    if icon_button(ui, AppIcon::FolderOpen, "Открыть папку логов")
                        .on_hover_text("Открыть каталог журналов в файловом менеджере")
                        .clicked()
                    {
                        let _ = Command::new("xdg-open").arg(&log_dir).spawn();
                    }
                    if icon_button(ui, AppIcon::Copy, "Скопировать отчёт")
                        .on_hover_text("Скопировать последние 80 строк лога в буфер обмена")
                        .clicked()
                    {
                        let tail = logging::read_recent_logs(80).join("\n");
                        ctx.copy_text(tail);
                    }
                });
            });
        });

    if changed {
        app.apply_and_save_settings(ctx);
    }
    if open_logs_modal {
        app.show_logs_modal = true;
    }
    app.show_settings_modal = open;
}

pub fn show_logs_window(app: &mut StudioApp, ctx: &egui::Context) {
    let mut open = app.show_logs_modal;
    let pal = app.palette();

    egui::Window::new("Системный журнал (логи)")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(680.0)
        .default_height(420.0)
        .show(ctx, |ui| {
            let path = logging::current_log_path();
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(path.to_string_lossy().to_string())
                        .size(11.0)
                        .color(pal.text_muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(ui, AppIcon::Copy, "Копировать")
                        .on_hover_text("Скопировать журнал в буфер обмена")
                        .clicked()
                    {
                        let text = logging::read_recent_logs(200).join("\n");
                        ctx.copy_text(text);
                    }
                });
            });
            ui.separator();

            let lines = logging::read_recent_logs(180);
            let body = if lines.is_empty() {
                "Журнал пока пуст.".to_string()
            } else {
                lines.join("\n")
            };
            egui::Frame::new()
                .fill(pal.bg_log)
                .stroke(egui::Stroke::new(1.0_f32, pal.border))
                .corner_radius(6.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(330.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut body.as_str())
                                    .font(egui::TextStyle::Monospace)
                                    .text_color(pal.text_primary)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                });
        });

    app.show_logs_modal = open;
}
