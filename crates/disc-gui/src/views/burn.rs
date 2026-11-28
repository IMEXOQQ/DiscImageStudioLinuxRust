use std::path::Path;
use eframe::egui;
use disc_burn::{build_burn_command, BurnTool, PhysicalProbeMode, SpeedPolicy};
use disc_core::DiscFamily;

use crate::app::{ActiveJob, StudioApp};
use crate::dialogs::pick_burn_file;
use crate::icons::{icon_button, paint_icon, AppIcon};
use crate::theme::{badge, file_chip, next_step_button, section_card};

pub fn show(app: &mut StudioApp, ui: &mut egui::Ui, target_family: DiscFamily) {
    show_embedded(app, ui, target_family, true);
}

pub fn show_embedded(
    app: &mut StudioApp,
    ui: &mut egui::Ui,
    target_family: DiscFamily,
    with_scroll: bool,
) {
    let pal = app.palette();
    let mut render_inner = |ui: &mut egui::Ui| {
        // 1. Optical Drive & Media State + Preflight 1-Click Fixes
        section_card(ui, &pal, "1. Оптический привод и предполётный чеклист", |ui| {
            ui.horizontal_wrapped(|ui| {
                if app.drives.is_empty() {
                    ui.label(egui::RichText::new("Приводы не найдены").color(pal.warning));
                } else {
                    let cur_name = app
                        .drives
                        .get(app.selected_drive_idx)
                        .map(|d| d.name.as_str())
                        .unwrap_or("/dev/sr0");
                    let mut refresh_needed = false;
                    let drive_names: Vec<String> =
                        app.drives.iter().map(|d| d.name.clone()).collect();
                    egui::ComboBox::from_id_salt("burn_drive_combo")
                        .selected_text(cur_name)
                        .width(300.0_f32.min(ui.available_width() - 100.0))
                        .show_ui(ui, |ui| {
                            for (idx, name) in drive_names.iter().enumerate() {
                                if ui
                                    .selectable_value(&mut app.selected_drive_idx, idx, name)
                                    .clicked()
                                {
                                    refresh_needed = true;
                                }
                            }
                        })
                        .response
                        .on_hover_text("Выбор целевого CD/DVD/BD-привода");
                    if refresh_needed {
                        app.refresh_drives();
                    }
                }

                if ui
                    .add_enabled(app.active_job.is_none(), |ui: &mut egui::Ui| {
                        icon_button(ui, AppIcon::Refresh, "Обновить")
                    })
                    .on_hover_text("Проверить состояние привода и вставленного диска")
                    .clicked()
                {
                    app.refresh_drives();
                }

                if ui
                    .add_enabled(app.active_job.is_none(), |ui: &mut egui::Ui| {
                        icon_button(ui, AppIcon::Close, "Стоп мотор")
                    })
                    .on_hover_text("Принудительно остановить шпиндель привода (CDROMSTOP) без открытия лотка")
                    .clicked()
                {
                    app.stop_selected_drive_spindle();
                }

                if let Some(d) = app.drives.get(app.selected_drive_idx) {
                    if let Some(ref mnt) = d.mounted_at {
                        badge(ui, &format!("Смонтирован: {}", mnt), pal.danger);
                        if ui
                            .button("Отмонтировать")
                            .on_hover_text("Освободить устройство перед записью (umount)")
                            .clicked()
                        {
                            app.unmount_selected_drive();
                        }
                    }
                }
            });

            if let Some(ref m) = app.media_info {
                ui.add_space(6.0);
                if m.present {
                    ui.horizontal_wrapped(|ui| {
                        badge(ui, &m.media_type, pal.accent);
                        if let Some(ref mid) = m.media_id {
                            badge(ui, mid, pal.success);
                        }
                        if m.is_rewritable {
                            badge(ui, "RW/RE", pal.warning);
                        }
                        if let Some(ref bg) = m.bg_format_status {
                            let col = if bg.eq_ignore_ascii_case("suspended") {
                                pal.danger
                            } else {
                                pal.success
                            };
                            badge(ui, &format!("BG Format: {}", bg), col);
                        }
                        ui.label(format!(
                            "{} • {:.2} ГБ",
                            m.disc_status,
                            m.capacity_bytes as f64 / 1e9
                        ));
                    });
                } else {
                    ui.label(egui::RichText::new("В приводе нет диска (доступен Dry-Run).").color(pal.text_muted));
                }
            }

            // Preflight Checklist with 1-Click Fixes!
            ui.add_space(6.0);
            let is_mounted = app
                .drives
                .get(app.selected_drive_idx)
                .and_then(|d| d.mounted_at.as_ref())
                .is_some();
            let bg_suspended = app
                .media_info
                .as_ref()
                .and_then(|m| m.bg_format_status.as_deref())
                .map(|s| s.eq_ignore_ascii_case("suspended"))
                .unwrap_or(false);
            let is_rw = app.media_info.as_ref().map(|m| m.is_rewritable).unwrap_or(false);
            let img_exists = !app.burn_file_path.trim().is_empty()
                && Path::new(app.burn_file_path.trim()).exists();
            let img_len = Path::new(app.burn_file_path.trim())
                .metadata()
                .map(|m| m.len())
                .unwrap_or(0);
            let cap_ok = app
                .media_info
                .as_ref()
                .map(|m| m.capacity_bytes == 0 || img_len <= m.capacity_bytes)
                .unwrap_or(true);

            preflight_row(ui, &pal, !is_mounted, "Диск не смонтирован системой", |ui| {
                if is_mounted && ui.button("Исправить: Отмонтировать").clicked() {
                    app.unmount_selected_drive();
                }
            });
            if is_rw {
                preflight_row(
                    ui,
                    &pal,
                    !bg_suspended,
                    "Фоновое форматирование RW (нет BG Format: suspended)",
                    |ui| {
                        let busy = app.active_job.is_some();
                        if bg_suspended
                            && ui
                                .add_enabled(!busy, |ui: &mut egui::Ui| {
                                    icon_button(ui, AppIcon::Format, "Исправить: Быстрый de-icing")
                                })
                                .clicked()
                        {
                            app.start_format_rw(false);
                        }
                    },
                );
            }
            preflight_row(ui, &pal, img_exists && cap_ok, "Файл образа готов и помещается на носитель", |_| {});

            if is_rw {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let busy = app.active_job.is_some();
                    if ui
                        .add_enabled(!busy, |ui: &mut egui::Ui| {
                            icon_button(ui, AppIcon::Format, "Быстрое форматирование RW (de-icing)")
                        })
                        .on_hover_text("Завершить фоновую разметку RW перед записью (убирает ошибку 5 и @0.2x)")
                        .clicked()
                    {
                        app.start_format_rw(false);
                    }
                    if ui
                        .add_enabled(!busy, |ui: &mut egui::Ui| {
                            icon_button(ui, AppIcon::Disc, "Полное форматирование RW (-force=full)")
                        })
                        .on_hover_text("Полная перезапись разметки RW при изношенных секторах")
                        .clicked()
                    {
                        app.start_format_rw(true);
                    }
                });
            }
        });

        ui.add_space(8.0);

        // 2. Image, Speed Policy, Fractional Speeds, FIFO & Speed Calibration Benchmark
        section_card(ui, &pal, "2. Образ, скорость и утилита записи", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Образ:");
                let _ = file_chip(ui, &pal, &app.burn_file_path, "Файл не выбран");
                if icon_button(ui, AppIcon::FolderOpen, "Выбрать (.iso / .cue / .wav)...")
                    .on_hover_text("Указать файл образа или аудио-трека для прожига")
                    .clicked()
                {
                    if let Some(p) = pick_burn_file() {
                        app.burn_file_path = p.to_string_lossy().to_string();
                    }
                }
                if img_exists_size(&app.burn_file_path) > 0 {
                    badge(
                        ui,
                        &format!("{:.2} ГБ", img_exists_size(&app.burn_file_path) as f64 / 1e9),
                        pal.success,
                    );
                }
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label("Режим скорости:");
                egui::ComboBox::from_id_salt("burn_speed_policy_combo")
                    .selected_text(app.burn_speed_policy.label_ru())
                    .width(240.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut app.burn_speed_policy,
                            SpeedPolicy::OptimalForArt,
                            "Авто (оптим. ~4x-8x для рисунка)",
                        );
                        ui.selectable_value(
                            &mut app.burn_speed_policy,
                            SpeedPolicy::Fastest,
                            "Авто (максимальная)",
                        );
                        ui.selectable_value(
                            &mut app.burn_speed_policy,
                            SpeedPolicy::Minimum,
                            "Авто (минимальная)",
                        );
                        ui.selectable_value(
                            &mut app.burn_speed_policy,
                            SpeedPolicy::DriveNativeNoFlag,
                            "Без флага -speed= (обход 0.7x)",
                        );

                        let mut presets_spd: Vec<f64> = app
                            .media_info
                            .as_ref()
                            .filter(|m| !m.supported_speeds_f64.is_empty())
                            .map(|m| m.supported_speeds_f64.clone())
                            .unwrap_or_else(|| vec![1.0, 2.0, 2.4, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0]);
                        for frac in [2.4, 3.0, 4.0, 8.0] {
                            if !presets_spd.iter().any(|&v| (v - frac).abs() < 0.05) {
                                presets_spd.push(frac);
                            }
                        }
                        presets_spd.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                        for s in presets_spd {
                            let label = if (s - s.round()).abs() > 0.05 {
                                format!("{:.1}x", s)
                            } else {
                                format!("{:.0}x", s)
                            };
                            if ui
                                .selectable_value(&mut app.burn_speed_policy, SpeedPolicy::Custom(s), label)
                                .clicked()
                            {
                                app.burn_custom_speed = s;
                                app.calib_burn_speed = s;
                            }
                        }
                        ui.separator();
                        let cur_manual = app.burn_custom_speed;
                        ui.selectable_value(
                            &mut app.burn_speed_policy,
                            SpeedPolicy::Exact(cur_manual),
                            format!("Точная вручную ({:.1}x)", cur_manual),
                        );
                    })
                    .response
                    .on_hover_text("Если привод на Linux падает до 0.7x при -speed=N, выберите «Без флага -speed=» или введите точную скорость вручную справа");

                ui.label("Вручную:");
                if ui
                    .add(
                        egui::DragValue::new(&mut app.burn_custom_speed)
                            .speed(0.1)
                            .range(0.1..=52.0)
                            .fixed_decimals(1)
                            .suffix("x"),
                    )
                    .on_hover_text("Ввести любую точную скорость от 0.1x (например 0.7x, 2.4x, 3.0x) без подгонки к списку диска")
                    .changed()
                {
                    app.burn_speed_policy = SpeedPolicy::Exact(app.burn_custom_speed);
                    app.calib_burn_speed = app.burn_custom_speed;
                }

                ui.label("Утилита:");
                egui::ComboBox::from_id_salt("burn_tool_combo")
                    .selected_text(app.burn_tool.label_ru())
                    .show_ui(ui, |ui| {
                        for t in BurnTool::ALL {
                            ui.selectable_value(&mut app.burn_tool, t, t.label_ru());
                        }
                    })
                    .response
                    .on_hover_text("growisofs, cdrskin (часто быстрее/стабильнее на RW) или xorriso");

                ui.label("Буфер FIFO:");
                egui::ComboBox::from_id_salt("burn_fifo_combo")
                    .selected_text(format!("{} МиБ", app.burn_fifo_mb))
                    .show_ui(ui, |ui| {
                        for mb in [32u32, 64, 128] {
                            ui.selectable_value(&mut app.burn_fifo_mb, mb, format!("{} МиБ", mb));
                        }
                    })
                    .response
                    .on_hover_text("Размер буфера FIFO (fs=...m) для cdrskin/xorriso");
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut app.allow_rw_overwrite, "Перезапись RW (-tty)")
                    .on_hover_text("Передаёт -use-the-force-luke=tty для перезаписи RW без ошибки 252");
                ui.checkbox(&mut app.force_dvd_compat, "-dvd-compat")
                    .on_hover_text("Принудительная финализация совместимости DVD (для DVD+RW обычно выкл.)");
                ui.checkbox(&mut app.auto_eject, "Извлечь диск (eject)")
                    .on_hover_text("Открыть лоток привода по завершении записи");
                ui.checkbox(&mut app.dry_run, "Dry-Run (симуляция)")
                    .on_hover_text("Пробный прогон без включения лазера");
            });

            let spec = build_burn_command(
                Path::new(if app.burn_file_path.is_empty() {
                    "image.iso"
                } else {
                    &app.burn_file_path
                }),
                &app.current_burn_options(target_family),
                app.media_info.as_ref(),
            );
            ui.label(
                egui::RichText::new(format!("{} {}", spec.program, spec.args.join(" ")))
                    .monospace()
                    .size(11.0)
                    .color(pal.text_muted),
            );

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if icon_button(ui, AppIcon::Search, "Проверить команды")
                    .on_hover_text("Быстро сравнить сгенерированные команды growisofs, без -speed=, cdrskin и xorriso")
                    .clicked()
                {
                    app.run_speed_backend_benchmark(target_family);
                }
                if icon_button(ui, AppIcon::Save, "Сохранить скорость/бэкенд в пресет")
                    .on_hover_text("Запомнить выбранную скорость, утилиту и FIFO-буфер для активного пресета")
                    .clicked()
                {
                    app.save_burn_hints_to_current_preset();
                }
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label("Физический тест:");
                egui::ComboBox::from_id_salt("burn_phys_probe_mode")
                    .selected_text(app.probe_mode.label_ru())
                    .show_ui(ui, |ui| {
                        for m in PhysicalProbeMode::ALL {
                            ui.selectable_value(&mut app.probe_mode, m, m.label_ru());
                        }
                    })
                    .response
                    .on_hover_text("«Симуляция (-dummy)» безопасна для диска (лазер выкл.); «Тест чтения» замеряет чтение с привода; «Живой тест на RW» проверяет реальный прожиг ~24 МБ на RW");

                if ui
                    .add_enabled(app.active_job.is_none(), |ui: &mut egui::Ui| {
                        icon_button(ui, AppIcon::Speed, "Проверить скорость физически")
                    })
                    .on_hover_text("Запустить реальный замер пропускной способности на приводе (можно прервать в любой момент с остановкой мотора)")
                    .clicked()
                {
                    app.start_physical_speed_probe(target_family);
                }
            });

            if !app.bench_results.is_empty() {
                ui.add_space(4.0);
                for (bi, entry) in app.bench_results.clone().iter().enumerate() {
                    ui.horizontal_wrapped(|ui| {
                        if entry.recommended {
                            badge(ui, "Рекомендуется", pal.success);
                        }
                        ui.label(egui::RichText::new(&entry.label).strong().size(11.5));
                        ui.label(egui::RichText::new(&entry.status).size(11.5).color(pal.text_muted));
                        if ui
                            .push_id(bi, |ui| ui.small_button("Применить"))
                            .inner
                            .on_hover_text("Выбрать этот бэкенд и параметры скорости")
                            .clicked()
                        {
                            app.burn_tool = entry.tool;
                            app.burn_speed_policy = entry.speed_policy;
                            app.burn_fifo_mb = entry.fifo_mb;
                            if let SpeedPolicy::Custom(s) | SpeedPolicy::Exact(s) = entry.speed_policy {
                                app.burn_custom_speed = s;
                                app.calib_burn_speed = s;
                            }
                        }
                    });
                }
            }
        });

        ui.add_space(8.0);

        // 3. Burn Trigger, Real-time Telemetry & Log
        section_card(ui, &pal, "3. Прожиг и живой журнал телеметрии", |ui| {
            if let Some(ref rep) = app.speed_analysis {
                let col = if rep.throttled { pal.danger } else { pal.success };
                badge(ui, &rep.diagnosis, col);
                if rep.throttled
                    && icon_button(ui, AppIcon::Sparkles, "Применить рекомендованный бэкенд")
                        .clicked()
                {
                    app.burn_tool = rep.recommended_tool;
                    app.burn_speed_policy = rep.recommended_policy;
                    app.burn_fifo_mb = 64;
                    if let SpeedPolicy::Custom(s) | SpeedPolicy::Exact(s) = rep.recommended_policy {
                        app.burn_custom_speed = s;
                        app.calib_burn_speed = s;
                    }
                }
                ui.add_space(4.0);
            }

            ui.checkbox(&mut app.confirm_burn, "Подтверждаю физическую запись на выбранный диск")
                .on_hover_text("Активирует кнопку запуска прожига");
            let can_start = app.active_job.is_none()
                && app.confirm_burn
                && !app.burn_file_path.trim().is_empty();

            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(can_start, |ui: &mut egui::Ui| {
                        next_step_button(ui, &pal, can_start, "Начать запись на диск")
                    })
                    .on_hover_text("Запустить процесс записи на оптический привод")
                    .clicked()
                {
                    app.start_burn(target_family);
                }
                if matches!(
                    app.active_job,
                    Some(ActiveJob::Burning | ActiveJob::Formatting | ActiveJob::SpeedProbe)
                ) && icon_button(ui, AppIcon::Close, "Прервать (стоп мотор)")
                    .on_hover_text("Корректно прервать задачу (SIGINT/SIGTERM) и остановить шпиндель привода")
                    .clicked()
                {
                    app.cancel_active_job();
                }
            });

            ui.add_space(6.0);
            ui.add(
                egui::ProgressBar::new((app.burn_percent as f32 / 100.0).clamp(0.0, 1.0))
                    .show_percentage()
                    .animate(matches!(
                        app.active_job,
                        Some(ActiveJob::Burning | ActiveJob::Formatting | ActiveJob::SpeedProbe)
                    )),
            );

            ui.add_space(6.0);
            egui::Frame::new()
                .fill(pal.bg_log)
                .stroke(egui::Stroke::new(1.0_f32, pal.border))
                .corner_radius(6.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_min_height(150.0);
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            let text = if app.burn_logs.is_empty() {
                                "Лог процесса записи...".to_string()
                            } else {
                                app.burn_logs.join("\n")
                            };
                            ui.add(
                                egui::TextEdit::multiline(&mut text.as_str())
                                    .font(egui::TextStyle::Monospace)
                                    .text_color(pal.text_primary)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                });
        });
    };

    if with_scroll {
        egui::ScrollArea::vertical()
            .id_salt("burn_scroll")
            .show(ui, |ui| render_inner(ui));
    } else {
        render_inner(ui);
    }
}

fn preflight_row(
    ui: &mut egui::Ui,
    pal: &crate::theme::ThemePalette,
    ok: bool,
    label: &str,
    action: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal_wrapped(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
        paint_icon(
            ui.painter(),
            r,
            if ok { AppIcon::Check } else { AppIcon::Alert },
            if ok { pal.success } else { pal.danger },
        );
        ui.label(
            egui::RichText::new(label)
                .size(12.0)
                .color(if ok { pal.text_primary } else { pal.warning }),
        );
        action(ui);
    });
}

fn img_exists_size(path: &str) -> u64 {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return 0;
    }
    Path::new(trimmed).metadata().map(|m| m.len()).unwrap_or(0)
}
