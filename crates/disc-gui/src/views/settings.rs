use std::process::Command;
use eframe::egui;
use disc_burn::BurnTool;
use disc_core::logging;

use crate::i18n::tr;
use crate::app::StudioApp;
use crate::i18n::Language;
use crate::icons::{icon_button, AppIcon};
use crate::theme::{section_card, ThemePreset};

pub fn show_window(app: &mut StudioApp, ctx: &egui::Context) {
    let mut open = app.show_settings_modal;
    let pal = app.palette();
    let mut changed = false;
    let mut open_logs_modal = false;

    egui::Window::new(tr("Настройки приложения"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(500.0)
        .show(ctx, |ui| {
            section_card(ui, &pal, tr("Язык / Language"), |ui| {
                egui::ComboBox::from_id_salt("settings_language_combo")
                    .selected_text(app.settings.language.label())
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for language in Language::ALL {
                            if ui
                                .selectable_value(&mut app.settings.language, language, language.label())
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
            });

            ui.add_space(6.0);

            section_card(ui, &pal, tr("Оформление и цветовые схемы Linux"), |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr("Тема:"));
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
                                    .on_hover_text(tr("Применить тему оформления"))
                                    .clicked()
                                {
                                    changed = true;
                                }
                            }
                        });
                });
                ui.label(
                    egui::RichText::new(
                        tr("«Системная» читает тему KDE Plasma (kdeglobals) или GTK (settings.ini)."),
                    )
                    .size(11.0)
                    .color(pal.text_muted),
                );
            });

            ui.add_space(6.0);

            section_card(ui, &pal, tr("Режим интерфейса"), |ui| {
                changed |= ui
                    .checkbox(&mut app.settings.show_advanced, tr("Расширенные настройки"))
                    .on_hover_text(tr("Показать инженерные параметры записи, калибровки и диагностики"))
                    .changed();
                ui.label(
                    egui::RichText::new(if app.settings.show_advanced {
                        tr("Показаны все параметры для отладки привода и носителя.")
                    } else {
                        tr("Основные действия доступны сразу, технические параметры скрыты.")
                    })
                    .size(11.0)
                    .color(pal.text_muted),
                );
            });

            ui.add_space(6.0);

            section_card(ui, &pal, tr("Редактор дизайна и панели"), |ui| {
                changed |= ui
                    .checkbox(
                        &mut app.settings.show_guides,
                        tr("Показывать кольца R_in / R_out и границы"),
                    )
                    .on_hover_text(tr("Отображать внутреннюю и внешнюю рабочие зоны записи на диске"))
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut app.settings.show_transform_box,
                        tr("Показывать рамку трансформации слоя"),
                    )
                    .on_hover_text(tr("Рамка с ручками масштабирования и вращения вокруг активного слоя"))
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut app.settings.show_loupe,
                        tr("Включить лупу пре-рендера (3x при наведении)"),
                    )
                    .on_hover_text(tr("Увеличенное окно контроля дизеринга на превью прожига"))
                    .changed();

                ui.add_space(4.0);
                if icon_button(ui, AppIcon::Refresh, tr("Сбросить ширину панелей"))
                    .on_hover_text(tr("Вернуть стандартную ширину левой и правой колонок"))
                    .clicked()
                {
                    app.settings.left_panel_width = 292.0;
                    app.settings.right_panel_width = 312.0;
                    app.settings.calib_left_width = 335.0;
                    changed = true;
                }
            });

            ui.add_space(6.0);

            section_card(ui, &pal, tr("Запись"), |ui| {
                if app.settings.show_advanced {
                    ui.horizontal(|ui| {
                        ui.label(tr("Утилита по умолчанию:"));
                        egui::ComboBox::from_id_salt("settings_burn_tool")
                            .selected_text(tr(app.settings.default_burn_tool.label_ru()))
                            .show_ui(ui, |ui| {
                                for tool in BurnTool::ALL {
                                    if ui
                                        .selectable_value(
                                            &mut app.settings.default_burn_tool,
                                            tool,
                                            tr(tool.label_ru()),
                                        )
                                        .clicked()
                                    {
                                        app.burn_tool = tool;
                                        changed = true;
                                    }
                                }
                            });
                    });
                }
                changed |= ui
                    .checkbox(&mut app.settings.auto_eject, tr("Извлекать диск после успешной записи"))
                    .on_hover_text(tr("Открыть лоток привода по завершении успешной записи"))
                    .changed();
            });

            ui.add_space(6.0);

            section_card(ui, &pal, tr("Логирование и диагностика"), |ui| {
                let log_dir = logging::logs_dir();
                ui.label(
                    egui::RichText::new(crate::tf!("Папка логов: {}","Log folder: {}", log_dir.display()))
                        .size(11.0)
                        .color(pal.text_muted),
                );
                ui.horizontal_wrapped(|ui| {
                    if icon_button(ui, AppIcon::Terminal, tr("Просмотр журнала"))
                        .on_hover_text(tr("Показать последние события из файла лога"))
                        .clicked()
                    {
                        open_logs_modal = true;
                    }
                    if icon_button(ui, AppIcon::FolderOpen, tr("Открыть папку логов"))
                        .on_hover_text(tr("Открыть каталог журналов в файловом менеджере"))
                        .clicked()
                    {
                        let _ = Command::new("xdg-open").arg(&log_dir).spawn();
                    }
                    if icon_button(ui, AppIcon::Copy, tr("Скопировать отчёт"))
                        .on_hover_text(tr("Скопировать последние 80 строк лога в буфер обмена"))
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

    egui::Window::new(tr("Системный журнал (логи)"))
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
                    if icon_button(ui, AppIcon::Copy, tr("Копировать"))
                        .on_hover_text(tr("Скопировать журнал в буфер обмена"))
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
                tr("Журнал пока пуст.").to_string()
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
