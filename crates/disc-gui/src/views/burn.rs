use std::path::Path;
use eframe::egui;
use disc_burn::{build_burn_command, BurnTool, PhysicalProbeMode, SpeedPolicy};
use disc_core::DiscFamily;

use crate::i18n::tr;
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
    let advanced = app.settings.show_advanced;
    let mut render_inner = |ui: &mut egui::Ui| {
        section_card(ui, &pal, tr("1. Привод и проверка диска"), |ui| {
            ui.horizontal_wrapped(|ui| {
                if app.drives.is_empty() {
                    ui.label(egui::RichText::new(tr("Приводы не найдены")).color(pal.warning));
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
                        .on_hover_text(tr("Выбор целевого CD/DVD/BD-привода"));
                    if refresh_needed {
                        app.refresh_drives();
                    }
                }

                if ui
                    .add_enabled(app.active_job.is_none(), |ui: &mut egui::Ui| {
                        icon_button(ui, AppIcon::Refresh, tr("Обновить"))
                    })
                    .on_hover_text(tr("Проверить состояние привода и вставленного диска"))
                    .clicked()
                {
                    app.refresh_drives();
                }

                if advanced
                    && ui
                        .add_enabled(app.active_job.is_none(), |ui: &mut egui::Ui| {
                            icon_button(ui, AppIcon::Close, tr("Остановить привод"))
                        })
                        .on_hover_text(tr("Принудительно остановить шпиндель привода без открытия лотка"))
                        .clicked()
                {
                    app.stop_selected_drive_spindle();
                }

                if let Some(d) = app.drives.get(app.selected_drive_idx) {
                    if let Some(ref mnt) = d.mounted_at {
                        badge(ui, &crate::tf!("Смонтирован: {}","Mounted: {}", mnt), pal.danger);
                        if ui
                            .button(tr("Отмонтировать"))
                            .on_hover_text(tr("Освободить устройство перед записью"))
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
                        if advanced {
                            if let Some(ref mid) = m.media_id {
                                badge(ui, mid, pal.success);
                            }
                        }
                        if m.is_rewritable {
                            badge(ui, tr("Перезаписываемый"), pal.warning);
                        }
                        if let Some(ref bg) = m.bg_format_status {
                            let suspended = bg.eq_ignore_ascii_case("suspended");
                            if advanced {
                                badge(
                                    ui,
                                    &format!("BG Format: {}", bg),
                                    if suspended { pal.danger } else { pal.success },
                                );
                            } else if suspended {
                                badge(ui, tr("Требуется подготовка RW"), pal.danger);
                            }
                        }
                        ui.label(crate::tf!("{} • {:.2} ГБ","{} • {:.2} GB",
                            m.disc_status,
                            m.capacity_bytes as f64 / 1e9
                        ));
                    });
                } else {
                    ui.label(
                        egui::RichText::new(tr("В приводе нет диска. Можно проверить запись без лазера."))
                            .color(pal.text_muted),
                    );
                }
            }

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

            preflight_row(ui, &pal, !is_mounted, tr("Диск не смонтирован системой"), |ui| {
                if is_mounted && ui.button(tr("Отмонтировать")).clicked() {
                    app.unmount_selected_drive();
                }
            });
            if is_rw {
                preflight_row(ui, &pal, !bg_suspended, tr("Диск RW подготовлен к записи"), |ui| {
                    let busy = app.active_job.is_some();
                    if bg_suspended
                        && ui
                            .add_enabled(!busy, |ui: &mut egui::Ui| {
                                icon_button(ui, AppIcon::Format, tr("Подготовить RW"))
                            })
                            .on_hover_text(tr("Завершить подготовку диска, чтобы запись не замедлялась"))
                            .clicked()
                    {
                        app.start_format_rw(false);
                    }
                });
            }
            preflight_row(ui, &pal, img_exists && cap_ok, tr("Образ готов и помещается на диск"), |_| {});

            if is_rw && advanced {
                ui.add_space(4.0);
                if ui
                    .add_enabled(app.active_job.is_none(), |ui: &mut egui::Ui| {
                        icon_button(ui, AppIcon::Disc, tr("Полное форматирование RW"))
                    })
                    .on_hover_text(tr("Полностью перезаписать разметку RW; все данные на диске будут удалены"))
                    .clicked()
                {
                    app.start_format_rw(true);
                }
            }
        });

        ui.add_space(8.0);

        // 2. Image, Speed Policy, Fractional Speeds, FIFO & Speed Calibration Benchmark
        section_card(ui, &pal, tr("2. Образ и скорость записи"), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr("Образ:"));
                let _ = file_chip(ui, &pal, &app.burn_file_path, tr("Файл не выбран"));
                if icon_button(ui, AppIcon::FolderOpen, tr("Выбрать (.iso / .cue / .wav)..."))
                    .on_hover_text(tr("Указать файл образа или аудио-трека для записи"))
                    .clicked()
                {
                    if let Some(p) = pick_burn_file() {
                        app.burn_file_path = p.to_string_lossy().to_string();
                    }
                }
                if img_exists_size(&app.burn_file_path) > 0 {
                    badge(
                        ui,
                        &crate::tf!("{:.2} ГБ","{:.2} GB", img_exists_size(&app.burn_file_path) as f64 / 1e9),
                        pal.success,
                    );
                }
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(tr("Скорость:"));
                let selected_speed = if advanced {
                    advanced_speed_label(app.burn_speed_policy)
                } else {
                    basic_speed_label(app.burn_speed_policy)
                };
                egui::ComboBox::from_id_salt("burn_speed_policy_combo")
                    .selected_text(selected_speed)
                    .width(240.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut app.burn_speed_policy,
                            SpeedPolicy::OptimalForArt,
                            tr("Авто (рекомендуется для рисунка)"),
                        );
                        ui.selectable_value(
                            &mut app.burn_speed_policy,
                            SpeedPolicy::Fastest,
                            tr("Быстро"),
                        );
                        ui.selectable_value(
                            &mut app.burn_speed_policy,
                            SpeedPolicy::Minimum,
                            tr("Медленно"),
                        );
                        if advanced {
                            ui.selectable_value(
                                &mut app.burn_speed_policy,
                                SpeedPolicy::DriveNativeNoFlag,
                                tr("Без флага -speed= (режим привода)"),
                            );

                            let mut presets_spd: Vec<f64> = app
                                .media_info
                                .as_ref()
                                .filter(|m| !m.supported_speeds_f64.is_empty())
                                .map(|m| m.supported_speeds_f64.clone())
                                .unwrap_or_else(|| {
                                    vec![1.0, 2.0, 2.4, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0]
                                });
                            for frac in [2.4, 3.0, 4.0, 8.0] {
                                if !presets_spd.iter().any(|&v| (v - frac).abs() < 0.05) {
                                    presets_spd.push(frac);
                                }
                            }
                            presets_spd.sort_by(|a, b| {
                                a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
                            });
                            for speed in presets_spd {
                                let label = if (speed - speed.round()).abs() > 0.05 {
                                    format!("{:.1}x", speed)
                                } else {
                                    format!("{:.0}x", speed)
                                };
                                if ui
                                    .selectable_value(
                                        &mut app.burn_speed_policy,
                                        SpeedPolicy::Custom(speed),
                                        label,
                                    )
                                    .clicked()
                                {
                                    app.burn_custom_speed = speed;
                                    app.calib_burn_speed = speed;
                                }
                            }
                            ui.separator();
                        }
                        let manual = app.burn_custom_speed;
                        ui.selectable_value(
                            &mut app.burn_speed_policy,
                            SpeedPolicy::Exact(manual),
                            crate::tf!("Точная вручную ({:.1}x)","Exact manual ({:.1}x)", manual),
                        );
                    })
                    .response
                    .on_hover_text(if advanced {
                        tr("Автоматический режим, скорость из списка диска или точное ручное значение")
                    } else {
                        tr("Авто обычно даёт лучший баланс качества и времени записи")
                    });

                if advanced
                    || matches!(
                        app.burn_speed_policy,
                        SpeedPolicy::Custom(_) | SpeedPolicy::Exact(_)
                    )
                {
                    ui.label(tr("Вручную:"));
                    if ui
                        .add(
                            egui::DragValue::new(&mut app.burn_custom_speed)
                                .speed(0.1)
                                .range(0.1..=52.0)
                                .fixed_decimals(1)
                                .suffix("x"),
                        )
                        .on_hover_text(tr("Точная скорость от 0.1x"))
                        .changed()
                    {
                        app.burn_speed_policy = SpeedPolicy::Exact(app.burn_custom_speed);
                        app.calib_burn_speed = app.burn_custom_speed;
                    }
                }
            });

            if advanced {
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("Утилита:"));
                    egui::ComboBox::from_id_salt("burn_tool_combo")
                        .selected_text(tr(app.burn_tool.label_ru()))
                        .show_ui(ui, |ui| {
                            for tool in BurnTool::ALL {
                                ui.selectable_value(&mut app.burn_tool, tool, tr(tool.label_ru()));
                            }
                        })
                        .response
                        .on_hover_text(tr("Ручной выбор backend для диагностики привода"));

                    ui.label(tr("Буфер FIFO:"));
                    egui::ComboBox::from_id_salt("burn_fifo_combo")
                        .selected_text(crate::tf!("{} МиБ","{} MiB", app.burn_fifo_mb))
                        .show_ui(ui, |ui| {
                            for mb in [32u32, 64, 128] {
                                ui.selectable_value(&mut app.burn_fifo_mb, mb, crate::tf!("{} МиБ","{} MiB", mb));
                            }
                        });
                });
            }

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if advanced {
                    ui.checkbox(&mut app.allow_rw_overwrite, tr("Разрешить перезапись RW (-tty)"))
                        .on_hover_text(tr("Передаёт -use-the-force-luke=tty для перезаписи непустого RW"));
                    ui.checkbox(&mut app.force_dvd_compat, "-dvd-compat")
                        .on_hover_text(tr("Принудительная финализация совместимости DVD"));
                    ui.checkbox(&mut app.cdrskin_verbose, tr("Подробный вывод cdrskin (-v)"))
                        .on_hover_text(tr("Добавить флаг -v только в команду cdrskin"));
                }
                ui.checkbox(&mut app.auto_eject, tr("Извлечь диск после записи"))
                    .on_hover_text(tr("Открыть лоток привода по завершении записи"));
                ui.checkbox(&mut app.dry_run, tr("Проверка без записи"))
                    .on_hover_text(tr("Пробный прогон без включения лазера"));
            });

            if advanced {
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
            }

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(app.active_job.is_none(), |ui: &mut egui::Ui| {
                        icon_button(ui, AppIcon::Sparkles, tr("Подобрать автоматически"))
                    })
                    .on_hover_text(tr("Выбрать совместимые настройки без записи на диск и сохранить их в пресет"))
                    .clicked()
                {
                    let _ = app.auto_select_burn_configuration(target_family);
                }
                if icon_button(ui, AppIcon::Save, tr("Сохранить настройки"))
                    .on_hover_text(tr("Сохранить текущие настройки записи в активный пресет"))
                    .clicked()
                {
                    let _ = app.save_burn_hints_to_current_preset();
                }
                if advanced
                    && icon_button(ui, AppIcon::Search, tr("Сравнить команды"))
                        .on_hover_text(tr("Сравнить сгенерированные команды backend без записи"))
                        .clicked()
                {
                    app.run_speed_backend_benchmark(target_family);
                }
            });

            let bg_suspended = app
                .media_info
                .as_ref()
                .and_then(|media| media.bg_format_status.as_deref())
                .map(|status| status.eq_ignore_ascii_case("suspended"))
                .unwrap_or(false);
            ui.add_space(4.0);
            if bg_suspended {
                ui.label(
                    egui::RichText::new(
                        tr("Сначала нажмите «Подготовить RW» выше — это обычно устраняет очень медленную запись."),
                    )
                    .size(11.5)
                    .color(pal.warning),
                );
            } else if app.bench_results.iter().any(|entry| entry.recommended) {
                ui.label(
                    egui::RichText::new(
                        tr("Подходящая конфигурация выбрана. Если запись всё равно идёт медленно, повторите автоподбор после её завершения."),
                    )
                    .size(11.5)
                    .color(pal.success),
                );
            } else {
                ui.label(
                    egui::RichText::new(
                        tr("Режим «Авто» выбирает умеренную скорость для качества изображения. При проблемах нажмите «Подобрать автоматически»."),
                    )
                    .size(11.5)
                    .color(pal.text_muted),
                );
            }

            if advanced {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("Физический тест:"));
                    egui::ComboBox::from_id_salt("burn_phys_probe_mode")
                        .selected_text(tr(app.probe_mode.label_ru()))
                        .show_ui(ui, |ui| {
                            for mode in PhysicalProbeMode::ALL {
                                ui.selectable_value(&mut app.probe_mode, mode, tr(mode.label_ru()));
                            }
                        })
                        .response
                        .on_hover_text(tr("Симуляция и чтение не изменяют диск; живой тест записывает небольшой фрагмент на RW"));

                    if ui
                        .add_enabled(app.active_job.is_none(), |ui: &mut egui::Ui| {
                            icon_button(ui, AppIcon::Speed, tr("Проверить скорость"))
                        })
                        .on_hover_text(tr("Измерить скорость и автоматически применить рекомендованную конфигурацию"))
                        .clicked()
                    {
                        app.start_physical_speed_probe(target_family);
                    }
                });

                for (index, entry) in app.bench_results.clone().iter().enumerate() {
                    ui.horizontal_wrapped(|ui| {
                        if entry.recommended {
                            badge(ui, tr("Рекомендуется"), pal.success);
                        }
                        ui.label(egui::RichText::new(&entry.label).strong().size(11.5));
                        ui.label(egui::RichText::new(&entry.status).size(11.5).color(pal.text_muted));
                        if ui
                            .push_id(index, |ui| ui.small_button(tr("Применить")))
                            .inner
                            .on_hover_text(tr("Выбрать этот backend и параметры скорости"))
                            .clicked()
                        {
                            app.apply_burn_benchmark_entry(entry);
                        }
                    });
                }
            }
        });

        ui.add_space(8.0);

        section_card(
            ui,
            &pal,
            if advanced {
                tr("3. Запись и логи")
            } else {
                tr("3. Запись на диск")
            },
            |ui| {
                if let Some(report) = app.speed_analysis.clone() {
                    if advanced {
                        let diagnosis = localized_speed_diagnosis(&report);
                        badge(
                            ui,
                            &diagnosis,
                            if report.throttled { pal.danger } else { pal.success },
                        );
                    } else {
                        badge(
                            ui,
                            if report.throttled {
                                tr("Скорость ниже ожидаемой")
                            } else {
                                tr("Скорость записи стабильна")
                            },
                            if report.throttled { pal.warning } else { pal.success },
                        );
                    }
                    if report.throttled
                        && icon_button(ui, AppIcon::Sparkles, tr("Исправить автоматически"))
                            .on_hover_text(tr("Применить рекомендованные настройки и сохранить их в пресет"))
                            .clicked()
                    {
                        let _ = app.auto_select_burn_configuration(target_family);
                    }
                    ui.add_space(4.0);
                }

                if !app.dry_run {
                    ui.checkbox(&mut app.confirm_burn, tr("Подтверждаю запись на выбранный диск"))
                        .on_hover_text(tr("Активирует кнопку физической записи"));
                }
                let can_start = app.active_job.is_none()
                    && (app.dry_run || app.confirm_burn)
                    && !app.burn_file_path.trim().is_empty();
                let start_label = if app.dry_run {
                    tr("Начать проверку без записи")
                } else {
                    tr("Начать запись на диск")
                };

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(can_start, |ui: &mut egui::Ui| {
                            next_step_button(ui, &pal, can_start, start_label)
                        })
                        .on_hover_text(if app.dry_run {
                            tr("Проверить процесс без включения лазера")
                        } else {
                            tr("Записать образ на выбранный оптический диск")
                        })
                        .clicked()
                    {
                        app.start_burn(target_family);
                    }
                    if matches!(
                        app.active_job,
                        Some(ActiveJob::Burning | ActiveJob::Formatting | ActiveJob::SpeedProbe)
                    ) && icon_button(ui, AppIcon::Close, tr("Прервать"))
                        .on_hover_text(tr("Остановить текущую операцию и привод"))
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
                if advanced {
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
                                        tr("Журнал процесса записи...").to_string()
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
                } else {
                    ui.label(
                        egui::RichText::new(if app.active_job.is_some() {
                            tr("Операция выполняется. Не извлекайте диск до её завершения.")
                        } else if app.dry_run {
                            tr("Лазер останется выключенным, данные на диске не изменятся.")
                        } else {
                            tr("После завершения записи появится уведомление.")
                        })
                        .size(11.5)
                        .color(pal.text_muted),
                    );
                }
            },
        );
    };

    if with_scroll {
        egui::ScrollArea::vertical()
            .id_salt("burn_scroll")
            .show(ui, |ui| render_inner(ui));
    } else {
        render_inner(ui);
    }
}

fn localized_speed_diagnosis(report: &disc_burn::SpeedAnalysisReport) -> String {
    if crate::i18n::language() != crate::i18n::Language::English {
        return report.diagnosis.clone();
    }
    if report.throttled {
        format!(
            "Speed is lower than expected: median {:.2}x, peak {:.2}x. Choose automatically to try another configuration.",
            report.median_speed_x, report.max_speed_x
        )
    } else {
        format!(
            "Write speed is stable: median {:.2}x, peak {:.2}x.",
            report.median_speed_x, report.max_speed_x
        )
    }
}

fn advanced_speed_label(policy: SpeedPolicy) -> String {
    match policy {
        SpeedPolicy::OptimalForArt => tr("Авто (оптим. ~4x-8x для рисунка)").into(),
        SpeedPolicy::Fastest => tr("Авто (максимальная)").into(),
        SpeedPolicy::Minimum => tr("Авто (минимальная)").into(),
        SpeedPolicy::Custom(speed) => format!("{:.1}x", speed),
        SpeedPolicy::Exact(speed) => {
            crate::tf!("Точная {:.1}x (без округления)", "Exact {:.1}x (no rounding)", speed)
        }
        SpeedPolicy::DriveNativeNoFlag => tr("Без флага -speed= (нативная привода)").into(),
    }
}

fn basic_speed_label(policy: SpeedPolicy) -> String {
    match policy {
        SpeedPolicy::OptimalForArt => tr("Авто (рекомендуется)").into(),
        SpeedPolicy::Fastest => tr("Быстро").into(),
        SpeedPolicy::Minimum => tr("Медленно").into(),
        SpeedPolicy::Custom(speed) | SpeedPolicy::Exact(speed) => {
            crate::tf!("Точная вручную ({:.1}x)","Exact manual ({:.1}x)", speed)
        }
        SpeedPolicy::DriveNativeNoFlag => tr("Авто (режим привода)").into(),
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
