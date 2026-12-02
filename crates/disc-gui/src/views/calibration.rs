use eframe::egui;
use disc_burn::SpeedPolicy;
use disc_core::{CalibrationPattern, DiscFamily, DvdReadCompatibilityMode};

use crate::i18n::tr;
use crate::app::{CalibStage, StudioApp, WorkspaceMode};
use crate::canvas::{
    draw_photo_contour_canvas, draw_rectified_calibration_canvas, PhotoContourKind,
    RectifiedCalibTool,
};
use crate::dialogs::{
    pick_calibration_session_open, pick_calibration_session_save, pick_image_file,
    pick_output_image,
};
use crate::icons::{icon_button, AppIcon};
use crate::theme::{badge, file_chip, next_step_button, section_card, split_columns_draggable};

fn pattern_label_ru(pat: CalibrationPattern) -> &'static str {
    match pat {
        CalibrationPattern::Coarse => tr("1. Грубая — первый проход"),
        CalibrationPattern::Boundary => tr("2. Волна — уточнение после грубой"),
        CalibrationPattern::Fine => tr("3. Точная — финальная настройка"),
    }
}

fn pattern_summary_ru(pat: CalibrationPattern) -> &'static str {
    match pat {
        CalibrationPattern::Coarse => tr("Определяет основные границы записываемой области."),
        CalibrationPattern::Boundary => tr("Уточняет границы по волнообразной линии."),
        CalibrationPattern::Fine => tr("Проверяет геометрию по кольцам и перекрестию."),
    }
}

/// `(segment_id, RMS, maximum, worst point)` sorted by decreasing maximum residual.
fn worst_curve_segments(
    fit: &disc_core::solver::CurveFitResult,
) -> Vec<(usize, f64, f64, (f64, f64))> {
    let mut by_segment = std::collections::BTreeMap::<usize, (f64, usize, f64, (f64, f64))>::new();
    for point in &fit.point_errors {
        let entry = by_segment
            .entry(point.segment_id)
            .or_insert((0.0, 0, 0.0, (0.0, 0.0)));
        entry.0 += point.error_mm * point.error_mm;
        entry.1 += 1;
        if point.error_mm >= entry.2 {
            entry.2 = point.error_mm;
            entry.3 = (point.x_mm, point.y_mm);
        }
    }
    let mut result: Vec<_> = by_segment
        .into_iter()
        .map(|(id, (squared, count, maximum, worst))| {
            (id, (squared / count.max(1) as f64).sqrt(), maximum, worst)
        })
        .collect();
    result.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    result
}

/// Builds a human-readable target filename from calibration name and stage (`<Name>_<stage>.iso`/`.wav`).
pub fn calibration_target_filename(
    calib_name: &str,
    family: DiscFamily,
    pattern: CalibrationPattern,
) -> String {
    let sanitized: String = calib_name
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            ch if ch.is_whitespace() => '_',
            ch => ch,
        })
        .collect();
    let collapsed = sanitized
        .split('_')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    let stem = if collapsed.is_empty() {
        match family {
            DiscFamily::Cd => "calibration_cd".to_string(),
            DiscFamily::Dvd => "calibration_dvd".to_string(),
            DiscFamily::BluRay => "calibration_bd".to_string(),
        }
    } else {
        collapsed
    };
    let ext = if family == DiscFamily::Cd { "wav" } else { "iso" };
    format!("{}_{}.{}", stem, pattern.id(), ext)
}

pub fn show(app: &mut StudioApp, ctx: &egui::Context, ui: &mut egui::Ui) {
    let pal = app.palette();
    let stage = match app.mode {
        WorkspaceMode::CalibrationWizard(s) => s,
        _ => return,
    };

    match stage {
        CalibStage::SetupAndTarget => show_step_target(app, ui, &pal),
        CalibStage::PhotoRectify => show_step_photo_rectify(app, ctx, ui, &pal),
        CalibStage::PatternTrace => show_step_pattern_trace(app, ui, &pal),
        CalibStage::SavePreset => show_step_save_preset(app, ui, &pal),
    }
}

fn show_step_target(app: &mut StudioApp, ui: &mut egui::Ui, pal: &crate::theme::ThemePalette) {
    let total_w = ui.available_width();
    if total_w >= 860.0 {
        let gap = 8.0_f32;
        let left_w = app.settings.calib_left_width.clamp(300.0, (total_w - 320.0).max(310.0));
        let right_w = (total_w - left_w - gap).max(280.0);
        let mut delta = 0.0_f32;
        split_columns_draggable(
            ui,
            [left_w, right_w],
            gap,
            pal,
            "calib_step1_cols",
            |_, dx| delta += dx,
            |col, ui| {
                if col == 0 {
                    step1_controls(app, ui, pal);
                } else {
                    step1_preview_and_burn(app, ui, pal);
                }
            },
        );
        if delta.abs() > 0.1 {
            app.settings.calib_left_width = (app.settings.calib_left_width + delta).clamp(280.0, 560.0);
            app.settings.save();
        }
    } else {
        egui::ScrollArea::vertical().show(ui, |ui| {
            step1_controls(app, ui, pal);
            ui.add_space(8.0);
            step1_preview_and_burn(app, ui, pal);
        });
    }
}

fn step1_controls(app: &mut StudioApp, ui: &mut egui::Ui, pal: &crate::theme::ThemePalette) {
    let advanced = app.settings.show_advanced;
    egui::ScrollArea::vertical().id_salt("c_step1_l").show(ui, |ui| {
        section_card(ui, pal, tr("1. Тип диска и калибровочная мишень"), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr("Название калибровки:"));
                ui.add(
                    egui::TextEdit::singleline(&mut app.new_preset_name)
                        .desired_width((ui.available_width() - 10.0).clamp(120.0, 260.0)),
                )
                .on_hover_text(tr("Имя используется для файла мишени (<Имя>_coarse/boundary/fine.iso) и итогового пресета"));
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(tr("Семейство:"));
                for fam in [DiscFamily::Dvd, DiscFamily::Cd, DiscFamily::BluRay] {
                    if ui.selectable_label(app.calib_gen_params.family == fam, fam.label()).clicked() {
                        app.calib_gen_params.family = fam;
                        if let Some(p) = app.preset_store.by_family(fam).first() {
                            app.calib_gen_params = p.apply_to(&app.calib_gen_params);
                            app.calib_params = app.calib_gen_params.clone();
                        }
                        app.calib_sectors_user_edited = false;
                        if !app.calib_dvd_compat_user_chosen {
                            app.calib_gen_params.dvd_read_compatibility =
                                disc_core::DvdReadCompatibilityMode::Off;
                            app.calib_params.dvd_read_compatibility =
                                disc_core::DvdReadCompatibilityMode::Off;
                        }
                        app.apply_media_sectors_to_calibration(false);
                        app.calib_nominal_fine_rings = disc_core::fine_ring_radii_mm(&app.calib_gen_params);
                        app.calib_target_dirty = true;
                    }
                }
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if advanced {
                    ui.label(tr("Секторов диска:"));
                    let mut total_sec = app.calib_gen_params.total_sectors;
                    if ui
                        .add(
                            egui::DragValue::new(&mut total_sec)
                                .speed(512.0)
                                .range(1_000..=30_000_000),
                        )
                        .on_hover_text(tr("Фактическое число секторов болванки; влияет на геометрию мишени"))
                        .changed()
                    {
                        app.calib_sectors_user_edited = true;
                        app.calib_gen_params.total_sectors = total_sec;
                        app.calib_gen_params.usable_sectors = if app.calib_gen_params.family == DiscFamily::Cd {
                            total_sec.saturating_sub(2).max(1)
                        } else {
                            total_sec
                        };
                        app.calib_params.total_sectors = app.calib_gen_params.total_sectors;
                        app.calib_params.usable_sectors = app.calib_gen_params.usable_sectors;
                        app.calib_target_dirty = true;
                    }
                }
                let has_media_sectors = app
                    .media_info
                    .as_ref()
                    .map(|m| m.present && m.total_sectors > 0)
                    .unwrap_or(false);
                if ui
                    .button(tr("Определить объём диска"))
                    .on_hover_text(tr("Считать фактический объём вставленного диска"))
                    .clicked()
                {
                    app.calib_sectors_user_edited = false;
                    let _ = app.apply_media_sectors_to_calibration(true);
                    app.refresh_drives();
                }
                if has_media_sectors {
                    if let Some(ref m) = app.media_info {
                        let gb = (m.capacity_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
                        let text = if advanced {
                            crate::tf!("{} секторов ({:.2} ГБ)","{} sectors ({:.2} GB)", m.total_sectors, gb)
                        } else {
                            crate::tf!("Объём определён: {:.2} ГБ","Capacity detected: {:.2} GB", gb)
                        };
                        ui.label(egui::RichText::new(text).size(11.0).color(pal.success));
                    }
                }
            });

            if advanced {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(tr("Точная скорость мишени:"));
                    if ui
                        .add(
                            egui::DragValue::new(&mut app.calib_burn_speed)
                                .speed(0.1)
                                .range(0.1..=52.0)
                                .fixed_decimals(1)
                                .suffix("x"),
                        )
                        .on_hover_text(tr("Ручная скорость записи мишени без округления"))
                        .changed()
                    {
                        app.burn_custom_speed = app.calib_burn_speed;
                        app.burn_speed_policy = SpeedPolicy::Exact(app.calib_burn_speed);
                    }
                });
            }

            if app.calib_gen_params.family == DiscFamily::Dvd {
                if advanced {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr("Защита записи DVD:"));
                        let combo_w = (ui.available_width() - 4.0).clamp(180.0, 265.0);
                        egui::ComboBox::from_id_salt("calib_dvd_compat")
                            .width(combo_w)
                            .selected_text(tr(app.calib_gen_params.dvd_read_compatibility.display_name_ru()))
                            .show_ui(ui, |ui| {
                                for mode in DvdReadCompatibilityMode::ALL {
                                    if ui
                                        .selectable_value(
                                            &mut app.calib_gen_params.dvd_read_compatibility,
                                            mode,
                                            tr(mode.display_name_ru()),
                                        )
                                        .clicked()
                                    {
                                        app.calib_params.dvd_read_compatibility = mode;
                                        app.calib_dvd_compat_user_chosen = true;
                                        app.calib_target_dirty = true;
                                    }
                                }
                            });
                    });
                }
                let is_rw = app
                    .media_info
                    .as_ref()
                    .map(|m| m.present && m.is_rewritable)
                    .unwrap_or(false);
                if is_rw
                    && matches!(
                        app.calib_gen_params.dvd_read_compatibility,
                        DvdReadCompatibilityMode::Off | DvdReadCompatibilityMode::WriteSafeLight
                    )
                {
                    let advice = if advanced {
                        crate::tf!("Совет для RW: выберите «{}», чтобы снизить риск ошибки записи мишени «Волна».","Tip for RW: choose “{}” to reduce the risk of write errors on the Boundary target.",
                            tr(DvdReadCompatibilityMode::WriteSafeStrong.display_name_ru())
                        )
                    } else {
                        tr("Если мишень «Волна» не записывается на этот RW, включите «Расширенные настройки» и выберите усиленную защиту записи DVD.").into()
                    };
                    ui.label(egui::RichText::new(advice).size(11.0).color(pal.warning));
                }
            }

            ui.add_space(6.0);
            ui.label(tr("Назначение паттернов:"));
            for pat in CalibrationPattern::ALL {
                let selected = app.calib_session.pattern == pat;
                if ui.selectable_label(selected, pattern_label_ru(pat)).clicked() {
                    app.calib_session.pattern = pat;
                    app.calib_target_dirty = true;
                    app.calib_snap_ray = pat == CalibrationPattern::Coarse;
                    app.calib_last_fit = None;
                    app.calib_show_predicted = false;
                }
                let description = if advanced {
                    tr(pat.description_ru())
                } else {
                    pattern_summary_ru(pat)
                };
                ui.label(egui::RichText::new(description).size(12.0).color(pal.text_muted));
            }
            if app.calib_session.pattern == CalibrationPattern::Boundary
                && app.calib_session.coarse_rms_mm.is_none()
            {
                ui.add_space(2.0);
                ui.label(
                    egui::RichText::new(tr("Важно: сначала пройдите «1. Грубая (Coarse)». Если прожечь «Boundary» до грубой калибровки, из-за отклонения R_in/R_out на диске вместо волны появятся частые полосы."))
                        .size(11.0)
                        .color(pal.warning),
                );
            }
            if app.calib_session.pattern == CalibrationPattern::Fine
                && app.calib_session.coarse_rms_mm.is_none()
                && app.calib_session.boundary_rms_mm.is_none()
            {
                ui.add_space(2.0);
                ui.label(
                    egui::RichText::new(tr("Совет: сначала откалибруйте «Грубую» (и при необходимости «Волну») — без этого лучи «Fine» могут сместиться."))
                        .size(11.0)
                        .color(pal.warning),
                );
            }

            let params_differ = (app.calib_gen_params.inner_radius_mm - app.calib_params.inner_radius_mm).abs() > 0.0005
                || (app.calib_gen_params.outer_radius_mm - app.calib_params.outer_radius_mm).abs() > 0.0005
                || (app.calib_gen_params.pitch_linear - app.calib_params.pitch_linear).abs() > 1e-8
                || (app.calib_gen_params.pitch_quadratic - app.calib_params.pitch_quadratic).abs() > 1e-8
                || (app.calib_gen_params.pitch_cubic - app.calib_params.pitch_cubic).abs() > 1e-8;
            if app.calib_session.coarse_rms_mm.is_some()
                || app.calib_session.boundary_rms_mm.is_some()
                || app.calib_session.fine_rms_mm.is_some()
                || params_differ
            {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if advanced {
                        ui.label(
                            egui::RichText::new(crate::tf!("Параметры генерации мишени: R_in={:.4}, R_out={:.4} мм","Target generation parameters: R_in={:.4}, R_out={:.4} mm",
                                app.calib_gen_params.inner_radius_mm, app.calib_gen_params.outer_radius_mm
                            ))
                            .size(11.0)
                            .color(pal.text_muted),
                        );
                    }
                    if params_differ
                        && ui
                            .button(tr("Применить найденные параметры"))
                            .on_hover_text(tr("Использовать результат калибровки при создании следующей мишени"))
                            .clicked()
                    {
                        app.apply_calib_params_to_target();
                    }
                });
            }

            if advanced {
                let rb_stats = app.calib_readback_stats;
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let c_col = if rb_stats.readback_contrast_pct >= 65.0 {
                        pal.success
                    } else {
                        pal.warning
                    };
                    badge(
                        ui,
                        &crate::tf!("Readback-контраст: {:.0}%","Readback contrast: {:.0}%", rb_stats.readback_contrast_pct),
                        c_col,
                    );
                    badge(
                        ui,
                        &crate::tf!("Тёмная площадь: {:.0}%","Dark area: {:.0}%", rb_stats.dark_fraction * 100.0),
                        pal.accent,
                    );
                    if app.calib_gen_params.family == DiscFamily::Dvd && rb_stats.rw_safe {
                        badge(ui, tr("Защита RW активна"), pal.success);
                    }
                });
            }
            ui.label(
                egui::RichText::new(
                    tr("Для фотографии направьте свет сбоку под углом 30–45° к диску и не используйте прямую вспышку."),
                )
                .size(11.0)
                .color(pal.text_muted),
            );

            ui.add_space(6.0);
            let default_name = calibration_target_filename(
                &app.new_preset_name,
                app.calib_gen_params.family,
                app.calib_session.pattern,
            );
            let is_cd = app.calib_gen_params.family == DiscFamily::Cd;
            if ui
                .add_enabled(app.active_job.is_none(), |ui: &mut egui::Ui| {
                    icon_button(ui, AppIcon::Save, tr("Сгенерировать образ мишени..."))
                })
                .on_hover_text(tr("Создать образ мишени (<Название>_<этап>) и парный файл сессии .calib.json"))
                .clicked()
            {
                if let Some(p) = pick_output_image(&default_name, is_cd) {
                    app.start_generation(p, true);
                }
            }
        });

        ui.add_space(8.0);
        if next_step_button(ui, pal, true, tr("Далее: Загрузить фото и выровнять перспективу"))
            .on_hover_text(tr("Перейти к фото прожжённого диска и разметке внешнего/внутреннего края"))
            .clicked()
        {
            app.mode = WorkspaceMode::CalibrationWizard(CalibStage::PhotoRectify);
        }
    });
}

fn step1_preview_and_burn(app: &mut StudioApp, ui: &mut egui::Ui, pal: &crate::theme::ThemePalette) {
    egui::ScrollArea::vertical().id_salt("c_step1_r").show(ui, |ui| {
        section_card(ui, pal, tr("Превью выбранной мишени"), |ui| {
            let side = 180.0_f32.min(ui.available_width() - 16.0);
            if let Some(ref tex) = app.calib_target_tex {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
                ui.painter().image(
                    tex.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
        });
        ui.add_space(8.0);
        crate::views::burn::show_embedded(app, ui, app.calib_gen_params.family, false);
    });
}

fn show_step_photo_rectify(
    app: &mut StudioApp,
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    pal: &crate::theme::ThemePalette,
) {
    let total_w = ui.available_width();
    if total_w < 740.0 {
        let canvas_h = (ui.available_height() * 0.54).clamp(300.0, 480.0);
        egui::ScrollArea::vertical().id_salt("c_step2_narrow").show(ui, |ui| {
            draw_step2_controls(app, ctx, ui, pal);
            ui.add_space(8.0);
            ui.allocate_ui(egui::vec2((total_w - 8.0).max(260.0), canvas_h), |ui| {
                draw_step2_canvas(app, ui, pal);
            });
        });
        return;
    }

    let gap = 8.0_f32;
    let left_w = app.settings.calib_left_width.clamp(260.0, (total_w - 300.0).max(270.0));
    let right_w = (total_w - left_w - gap).max(260.0);
    let mut delta = 0.0_f32;

    split_columns_draggable(
        ui,
        [left_w, right_w],
        gap,
        pal,
        "calib_step2_cols",
        |_, dx| delta += dx,
        |col, ui| {
            if col == 0 {
                egui::ScrollArea::vertical().id_salt("c_step2_l").show(ui, |ui| {
                    draw_step2_controls(app, ctx, ui, pal);
                });
            } else {
                draw_step2_canvas(app, ui, pal);
            }
        },
    );

    if delta.abs() > 0.1 {
        app.settings.calib_left_width = (app.settings.calib_left_width + delta).clamp(260.0, 560.0);
        app.settings.save();
    }
}

fn draw_step2_canvas(app: &mut StudioApp, ui: &mut egui::Ui, pal: &crate::theme::ThemePalette) {
    let before_snap = app.capture_calib_snapshot();
    let pointer_down = ui.input(|i| i.pointer.any_down());
    let dirty = draw_photo_contour_canvas(
        ui,
        pal,
        app.calib_photo_tex.as_ref(),
        app.calib_photo_size,
        &mut app.calib_photo_canvas,
        app.calib_ring_mode,
        &mut app.calib_session.outer_points,
        &mut app.calib_session.hole_points,
        app.calib_outer_fit,
        app.calib_hole_fit,
        app.calib_show_photo_circles,
    );
    if dirty {
        app.commit_calib_undo_gesture(pointer_down, before_snap);
        // Clear stale Pratt fits & hide overlays while moving contour dots until recomputed!
        app.calib_outer_fit = None;
        app.calib_hole_fit = None;
        app.calib_show_photo_circles = false;
    }
}

fn draw_step2_controls(
    app: &mut StudioApp,
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    pal: &crate::theme::ThemePalette,
) {
                    section_card(ui, pal, tr("2. Контур диска: сначала точки, затем расчёт"), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let _ = file_chip(
                                ui,
                                pal,
                                &app.calib_session.photo_path,
                                tr("Фото не загружено"),
                            );
                            if icon_button(ui, AppIcon::Camera, tr("Открыть фото..."))
                                .on_hover_text(tr("Загрузить фото прожжённого калибровочного диска"))
                                .clicked()
                            {
                                if let Some(p) = pick_image_file() {
                                    app.load_calibration_photo(ctx, &p);
                                }
                            }
                        });

                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tr("Физический диск:"));
                            if ui
                                .selectable_label(
                                    (app.calib_session.physical_outer_mm - 60.0).abs() < 0.5,
                                    tr("120 мм (R=60)"),
                                )
                                .clicked()
                            {
                                app.calib_session.physical_outer_mm = 60.0;
                            }
                            if ui
                                .selectable_label(
                                    (app.calib_session.physical_outer_mm - 40.0).abs() < 0.5,
                                    tr("80 мм (R=40)"),
                                )
                                .clicked()
                            {
                                app.calib_session.physical_outer_mm = 40.0;
                            }
                        });

                        ui.add_space(6.0);
                        ui.label(tr("Активный контур (стрелки: 1 px):"));
                        ui.horizontal_wrapped(|ui| {
                            for kind in [PhotoContourKind::OuterRim, PhotoContourKind::CenterHole] {
                                ui.selectable_value(&mut app.calib_ring_mode, kind, kind.label_ru());
                            }
                        });

                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            badge(
                                ui,
                                &crate::tf!("Край: {} т.","Edge: {} pts", app.calib_session.outer_points.len()),
                                PhotoContourKind::OuterRim.color(),
                            );
                            badge(
                                ui,
                                &crate::tf!("Отв.: {} т.","Hole: {} pts", app.calib_session.hole_points.len()),
                                PhotoContourKind::CenterHole.color(),
                            );
                        });

                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if icon_button(ui, AppIcon::Sparkles, tr("Авто-контур (CV)"))
                                .on_hover_text(tr("Найти внешний край и центральное отверстие компьютерным зрением"))
                                .clicked()
                            {
                                app.run_cv_auto_contours();
                            }
                            if ui
                                .button(tr("Авто 6+6 (сетка)"))
                                .on_hover_text(tr("Сбросить точки в стандартное кольцо 6+6"))
                                .clicked()
                            {
                                app.auto_suggest_photo_contours();
                            }
                            if icon_button(ui, AppIcon::Trash, tr("Очистить"))
                                .on_hover_text(tr("Очистить точки активного контура"))
                                .clicked()
                            {
                                app.push_calib_undo();
                                match app.calib_ring_mode {
                                    PhotoContourKind::OuterRim => {
                                        app.calib_session.outer_points.clear();
                                    }
                                    PhotoContourKind::CenterHole => {
                                        app.calib_session.hole_points.clear();
                                    }
                                }
                                app.calib_show_photo_circles = false;
                            }
                        });

                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if icon_button(ui, AppIcon::Target, tr("Рассчитать контуры"))
                                .on_hover_text(tr("Построить вписанные окружности после расстановки точек"))
                                .clicked()
                            {
                                app.recompute_calibration_circles();
                            }
                            ui.checkbox(&mut app.calib_show_photo_circles, tr("Показать окружности"))
                                .on_hover_text(tr("Отрисовать аппроксимирующие круги поверх точек"));
                        });

                        if app.calib_show_photo_circles {
                            if let (Some(out_f), Some(hole_f)) =
                                (&app.calib_outer_fit, &app.calib_hole_fit)
                            {
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(crate::tf!("Край: R={:.1} px (RMS {:.2}) • Отв.: R={:.1} px","Edge: R={:.1} px (RMS {:.2}) • Hole: R={:.1} px",
                                        out_f.r, out_f.rms, hole_f.r
                                    ))
                                    .size(11.5)
                                    .color(pal.success),
                                );
                            }
                        }

                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if icon_button(ui, AppIcon::FolderOpen, tr("Открыть"))
                                .on_hover_text(tr("Загрузить сохранённую сессию калибровки JSON"))
                                .clicked()
                            {
                                if let Some(p) = pick_calibration_session_open() {
                                    app.load_calibration_session_file(ctx, &p);
                                }
                            }
                            if icon_button(ui, AppIcon::Save, tr("Сохранить"))
                                .on_hover_text(tr("Сохранить текущую сессию калибровки в JSON"))
                                .clicked()
                            {
                                if let Some(p) =
                                    pick_calibration_session_save("calibration_session.json")
                                {
                                    app.save_calibration_session_file(&p);
                                }
                            }
                        });
                    });

                    ui.add_space(8.0);
                    let ready_rectify = app.calib_session.outer_points.len() >= 3
                        && app.calib_session.hole_points.len() >= 3
                        && app.calib_photo_rgba.is_some();
                    if next_step_button(
                        ui,
                        pal,
                        ready_rectify,
                        tr("Выровнять перспективу и перейти к разметке"),
                    )
                    .on_hover_text(tr("Вычислить 7-DOF гомографию и перевести диск в миллиметры"))
                    .clicked()
                    {
                        app.rectify_calibration_photo(ctx);
                    }
}

fn show_step_pattern_trace(
    app: &mut StudioApp,
    ui: &mut egui::Ui,
    pal: &crate::theme::ThemePalette,
) {
    let total_w = ui.available_width();
    if total_w < 740.0 {
        let canvas_h = (ui.available_height() * 0.54).clamp(300.0, 480.0);
        egui::ScrollArea::vertical().id_salt("c_step3_narrow").show(ui, |ui| {
            draw_step3_controls(app, ui, pal);
            ui.add_space(8.0);
            ui.allocate_ui(egui::vec2((total_w - 8.0).max(260.0), canvas_h), |ui| {
                draw_step3_canvas(app, ui, pal);
            });
        });
        return;
    }

    let gap = 8.0_f32;
    let left_w = app.settings.calib_left_width.clamp(270.0, (total_w - 300.0).max(280.0));
    let right_w = (total_w - left_w - gap).max(260.0);
    let mut delta = 0.0_f32;

    split_columns_draggable(
        ui,
        [left_w, right_w],
        gap,
        pal,
        "calib_step3_cols",
        |_, dx| delta += dx,
        |col, ui| {
            if col == 0 {
                egui::ScrollArea::vertical().id_salt("c_step3_l").show(ui, |ui| {
                    draw_step3_controls(app, ui, pal);
                });
            } else {
                draw_step3_canvas(app, ui, pal);
            }
        },
    );

    if delta.abs() > 0.1 {
        app.settings.calib_left_width = (app.settings.calib_left_width + delta).clamp(260.0, 560.0);
        app.settings.save();
    }
}

fn draw_step3_canvas(app: &mut StudioApp, ui: &mut egui::Ui, pal: &crate::theme::ThemePalette) {
    let before_snap = app.capture_calib_snapshot();
    let pointer_down = ui.input(|i| i.pointer.any_down());
    let p = app.calib_params.clone();
    let solved_r = Some((p.inner_radius_mm, p.outer_radius_mm));

    let active_id_b = app
        .calib_boundary_segments
        .get(app.calib_active_boundary_seg)
        .map(|s| s.id)
        .unwrap_or(0);
    let active_id_f = app
        .calib_fine_arms
        .get(app.calib_active_fine_arm)
        .map(|s| s.id)
        .unwrap_or(0);

    let point_errors = app
        .calib_last_fit
        .as_ref()
        .map(|fit| fit.point_errors.as_slice())
        .unwrap_or(&[]);

    let tool = match app.calib_session.pattern {
        CalibrationPattern::Coarse => RectifiedCalibTool::CoarseRay {
            snap_ray: app.calib_snap_ray,
            ray_angle_deg: &mut app.calib_ray_angle_deg,
            band_edges: &mut app.calib_session.band_edges,
            active_edge: &mut app.calib_active_band_edge,
            solved_radii_mm: solved_r,
        },
        CalibrationPattern::Boundary => RectifiedCalibTool::BoundaryCurves {
            active_seg: active_id_b,
            segments: &mut app.calib_boundary_segments,
            predicted_curves: &app.calib_predicted_curves,
            point_errors,
            show_predicted: app.calib_show_predicted,
        },
        CalibrationPattern::Fine => RectifiedCalibTool::FineCrossArms {
            active_arm: active_id_f,
            arms: &mut app.calib_fine_arms,
            predicted_curves: &app.calib_predicted_curves,
            predicted_ring_radii_mm: &app.calib_fine_predicted_rings,
            nominal_ring_radii_mm: &app.calib_nominal_fine_rings,
            point_errors,
            show_predicted: app.calib_show_predicted,
        },
    };

    let modified = draw_rectified_calibration_canvas(
        ui,
        pal,
        app.calib_rectified_tex.as_ref(),
        app.calib_rectified_radius_mm,
        app.calib_session.physical_outer_mm,
        app.calib_session.physical_hole_mm,
        &mut app.calib_rect_canvas,
        tool,
    );
    if modified {
        app.commit_calib_undo_gesture(pointer_down, before_snap);
        app.sync_curve_segments_to_session();
    }
}

fn draw_step3_controls(app: &mut StudioApp, ui: &mut egui::Ui, pal: &crate::theme::ThemePalette) {
                    section_card(ui, pal, tr("3. Разметка по типу мишени"), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for pat in CalibrationPattern::ALL {
                                if ui
                                    .selectable_label(
                                        app.calib_session.pattern == pat,
                                        pattern_label_ru(pat),
                                    )
                                    .on_hover_text(pat.description_ru())
                                    .clicked()
                                {
                                    app.calib_session.pattern = pat;
                                    app.calib_target_dirty = true;
                                    app.calib_snap_ray = pat == CalibrationPattern::Coarse;
                                    app.calib_last_fit = None;
                                    app.calib_show_predicted = false;
                                }
                            }
                        });

                        ui.separator();

                        ui.horizontal_wrapped(|ui| {
                            if icon_button(ui, AppIcon::Sparkles, tr("Авто-разметка (CV)"))
                                .on_hover_text(tr("Автоматически найти линии/границы активного паттерна на диске"))
                                .clicked()
                            {
                                app.run_cv_auto_trace();
                            }
                            if ui
                                .add_enabled(!app.calib_undo.is_empty(), |ui: &mut egui::Ui| {
                                    icon_button(ui, AppIcon::Undo, "")
                                })
                                .on_hover_text(tr("Отменить (Ctrl+Z)"))
                                .clicked()
                            {
                                app.undo_calib();
                            }
                            if ui
                                .add_enabled(!app.calib_redo.is_empty(), |ui: &mut egui::Ui| {
                                    icon_button(ui, AppIcon::Redo, "")
                                })
                                .on_hover_text(tr("Повторить (Ctrl+Y)"))
                                .clicked()
                            {
                                app.redo_calib();
                            }
                        });

                        ui.add_space(4.0);

                        match app.calib_session.pattern {
                            CalibrationPattern::Coarse => {
                                ui.checkbox(&mut app.calib_snap_ray, tr("Держать точки B1..B6 на луче"));
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(tr("Активный край:"));
                                    for e in 0..6 {
                                        let filled =
                                            app.calib_session.band_edges.iter().any(|b| b.edge == e);
                                        let label = if filled {
                                            format!("B{}*", e + 1)
                                        } else {
                                            format!("B{}", e + 1)
                                        };
                                        if ui
                                            .selectable_label(app.calib_active_band_edge == e, label)
                                            .on_hover_text(match e {
                                                0 => tr("B1: внутренняя граница крайней внутренней полосы"),
                                                1 => tr("B2: внешняя граница крайней внутренней полосы"),
                                                2 => tr("B3: внутренняя граница средней полосы"),
                                                3 => tr("B4: внешняя граница средней полосы"),
                                                4 => tr("B5: внутренняя граница крайней внешней полосы"),
                                                _ => tr("B6: внешняя граница крайней внешней полосы"),
                                            })
                                            .clicked()
                                        {
                                            app.calib_active_band_edge = e;
                                        }
                                    }
                                });
                                ui.label(crate::tf!("Отмечено краёв: {} из 6 (обязательны B1, B2, B5, B6)","Edges marked: {} of 6 (B1, B2, B5, B6 required)",
                                    app.calib_session.band_edges.len()
                                ));
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button(tr("Выровнять по лучу")).clicked() {
                                        app.align_calibration_points_to_ray();
                                    }
                                    if icon_button(ui, AppIcon::Trash, tr("Очистить B1..B6")).clicked() {
                                        app.push_calib_undo();
                                        app.calib_session.band_edges.clear();
                                        app.calib_active_band_edge = 0;
                                        app.calib_ray_angle_deg = None;
                                    }
                                });
                            }
                            CalibrationPattern::Boundary => {
                                if app.calib_boundary_segments.is_empty() {
                                    app.calib_boundary_segments.push(disc_core::solver::CurveTraceSegment {
                                        id: 0,
                                        points_mm: Vec::new(),
                                    });
                                }
                                ui.horizontal_wrapped(|ui| {
                                    for i in 0..app.calib_boundary_segments.len() {
                                        let label = crate::tf!("Волна {} ({})","Boundary {} ({})",
                                            i + 1,
                                            app.calib_boundary_segments[i].points_mm.len()
                                        );
                                        ui.selectable_value(
                                            &mut app.calib_active_boundary_seg,
                                            i,
                                            label,
                                        );
                                    }
                                });
                                ui.horizontal_wrapped(|ui| {
                                    if icon_button(ui, AppIcon::Plus, tr("Сегмент"))
                                        .on_hover_text(tr("Добавить новую кривую волны (расчётная волна скрыта до вычисления)"))
                                        .clicked()
                                    {
                                        app.push_calib_undo();
                                        let next_id = app
                                            .calib_boundary_segments
                                            .iter()
                                            .map(|s| s.id + 1)
                                            .max()
                                            .unwrap_or(0);
                                        app.calib_boundary_segments.push(
                                            disc_core::solver::CurveTraceSegment {
                                                id: next_id,
                                                points_mm: Vec::new(),
                                            },
                                        );
                                        app.calib_active_boundary_seg =
                                            app.calib_boundary_segments.len() - 1;
                                        app.calib_show_predicted = false;
                                    }
                                    if icon_button(ui, AppIcon::Trash, tr("Очистить")).clicked() {
                                        app.push_calib_undo();
                                        if let Some(s) = app
                                            .calib_boundary_segments
                                            .get_mut(app.calib_active_boundary_seg)
                                        {
                                            s.points_mm.clear();
                                        }
                                        app.calib_show_predicted = false;
                                    }
                                });
                                ui.checkbox(
                                    &mut app.calib_show_predicted,
                                    tr("Показать расчётную волну для сравнения"),
                                )
                                .on_hover_text(tr("Отображается после расчёта, чтобы не мешать разметке"));
                            }
                            CalibrationPattern::Fine => {
                                ui.label(
                                    egui::RichText::new(
                                        tr("Кольца (каждые 4 мм) + крест 0/90/180/270°: при ошибке шага лучи гнутся в спираль. Нажмите «Авто-разметка» или отметьте лучи:"),
                                    )
                                    .size(11.0)
                                    .color(pal.text_muted),
                                );
                                if !app.calib_session.fine_ring_radii_mm.is_empty() {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            egui::RichText::new(crate::tf!("Обнаружено концентрических колец (CV): {}","Concentric rings detected (CV): {}",
                                                app.calib_session.fine_ring_radii_mm.len()
                                            ))
                                            .size(11.0)
                                            .color(pal.accent),
                                        );
                                        if ui
                                            .small_button(tr("Сбросить кольца"))
                                            .on_hover_text(tr("Очистить авто-найденные кольца, если размечаете лучи креста вручную"))
                                            .clicked()
                                        {
                                            app.calib_session.fine_ring_radii_mm.clear();
                                        }
                                    });
                                }
                                if app.calib_fine_arms.is_empty() {
                                    app.calib_fine_arms.push(disc_core::solver::CurveTraceSegment {
                                        id: 0,
                                        points_mm: Vec::new(),
                                    });
                                }
                                ui.horizontal_wrapped(|ui| {
                                    for i in 0..app.calib_fine_arms.len() {
                                        let cnt = app.calib_fine_arms[i].points_mm.len();
                                        let label = crate::tf!("Кривая {} ({})","Curve {} ({})", i + 1, cnt);
                                        ui.selectable_value(&mut app.calib_active_fine_arm, i, label);
                                    }
                                });
                                ui.horizontal_wrapped(|ui| {
                                    if icon_button(ui, AppIcon::Plus, tr("Кривая"))
                                        .on_hover_text(tr("Добавить дополнительную кривую/фрагмент спирального луча"))
                                        .clicked()
                                    {
                                        app.push_calib_undo();
                                        let next_id = app
                                            .calib_fine_arms
                                            .iter()
                                            .map(|s| s.id + 1)
                                            .max()
                                            .unwrap_or(0);
                                        app.calib_fine_arms.push(
                                            disc_core::solver::CurveTraceSegment {
                                                id: next_id,
                                                points_mm: Vec::new(),
                                            },
                                        );
                                        app.calib_active_fine_arm = app.calib_fine_arms.len() - 1;
                                        app.calib_show_predicted = false;
                                    }
                                    if app.calib_fine_arms.len() > 1
                                        && icon_button(ui, AppIcon::Trash, tr("Удалить"))
                                            .on_hover_text(tr("Удалить выбранную кривую"))
                                            .clicked()
                                    {
                                        app.push_calib_undo();
                                        let rm = app.calib_active_fine_arm.min(app.calib_fine_arms.len() - 1);
                                        app.calib_fine_arms.remove(rm);
                                        app.calib_active_fine_arm =
                                            app.calib_active_fine_arm.min(app.calib_fine_arms.len() - 1);
                                        app.calib_show_predicted = false;
                                    }
                                    if app.settings.show_advanced {
                                        ui.checkbox(&mut app.calib_fit_cubic, tr("Кубический шаг c1..c3"))
                                            .on_hover_text(tr("Оценивать c1, c2, c3 по спиральному изгибу"));
                                    }
                                });
                                ui.checkbox(
                                    &mut app.calib_show_predicted,
                                    tr("Показать расчётные спирали"),
                                );
                            }
                        }

                        ui.add_space(8.0);
                        if icon_button(ui, AppIcon::Crosshair, tr("Вычислить калибровку"))
                            .on_hover_text(tr("Решить геометрию и обновить сквозные параметры диска"))
                            .clicked()
                        {
                            app.solve_calibration_stage();
                        }

                        if let Some(fit) = app.calib_last_fit.as_ref() {
                            let worst = worst_curve_segments(fit);
                            if !worst.is_empty() {
                                ui.add_space(5.0);
                                ui.label(
                                    egui::RichText::new(tr("Ошибки разметки (нажмите для выбора):"))
                                        .size(11.5)
                                        .color(pal.text_muted),
                                );
                                for (segment_id, rms, maximum, worst_point) in worst.iter().take(4) {
                                    let current_segments = match app.calib_session.pattern {
                                        CalibrationPattern::Boundary => &app.calib_boundary_segments,
                                        CalibrationPattern::Fine => &app.calib_fine_arms,
                                        CalibrationPattern::Coarse => continue,
                                    };
                                    let Some(index) = current_segments
                                        .iter()
                                        .position(|seg| seg.id == *segment_id)
                                    else {
                                        continue;
                                    };
                                    let kind = if app.calib_session.pattern == CalibrationPattern::Boundary {
                                        tr("Волна")
                                    } else {
                                        tr("Кривая")
                                    };
                                    let angle = worst_point.1.atan2(worst_point.0).to_degrees();
                                    let text = crate::tf!("{kind} {}: RMS {rms:.3}, макс {maximum:.3} мм","{kind} {}: RMS {rms:.3}, max {maximum:.3} mm",
                                        index + 1
                                    );
                                    if ui
                                        .selectable_label(false, text)
                                        .on_hover_text(crate::tf!("Худшая точка: r={:.2} мм, угол={:.1}°. ПКМ по точке — удалить.","Worst point: r={:.2} mm, angle={:.1}°. Right-click a point to delete it.",
                                            worst_point.0.hypot(worst_point.1),
                                            angle
                                        ))
                                        .clicked()
                                    {
                                        match app.calib_session.pattern {
                                            CalibrationPattern::Boundary => {
                                                app.calib_active_boundary_seg = index;
                                            }
                                            CalibrationPattern::Fine => {
                                                app.calib_active_fine_arm = index;
                                            }
                                            CalibrationPattern::Coarse => {}
                                        }
                                    }
                                }
                                ui.label(
                                    egui::RichText::new(
                                        tr("На фото: жёлтые ≥0.05 мм, красные ≥0.15 мм; худшая точка подписана."),
                                    )
                                    .size(10.5)
                                    .color(pal.text_muted),
                                );
                            }
                        }

                        let (can_apply_next, next_pat, next_btn_label, next_btn_hint) =
                            match app.calib_session.pattern {
                                CalibrationPattern::Coarse => (
                                    app.calib_session.coarse_rms_mm.is_some(),
                                    CalibrationPattern::Boundary,
                                    tr("Применить R_in/R_out и перейти к Boundary"),
                                    tr("Перенести найденные R_in/R_out в генератор мишени и вернуться к Шагу 1 для прожига Boundary"),
                                ),
                                CalibrationPattern::Boundary => (
                                    app.calib_session.boundary_rms_mm.is_some(),
                                    CalibrationPattern::Fine,
                                    tr("Применить R_in/R_out и перейти к Fine"),
                                    tr("Перенести уточнённые в Boundary радиусы в генератор мишени и вернуться к Шагу 1 для прожига Fine"),
                                ),
                                CalibrationPattern::Fine => (
                                    app.calib_session.fine_rms_mm.is_some(),
                                    CalibrationPattern::Fine,
                                    tr("Применить параметры для проверки Fine"),
                                    tr("Перенести R_in, R_out и c1..c3 в генератор мишени и вернуться к Шагу 1 для контрольного прожига Fine"),
                                ),
                            };
                        if can_apply_next {
                            ui.add_space(6.0);
                            if next_step_button(ui, pal, true, next_btn_label)
                                .on_hover_text(next_btn_hint)
                                .clicked()
                            {
                                app.apply_calib_params_to_target();
                                app.calib_session.pattern = next_pat;
                                app.calib_snap_ray = false;
                                app.calib_show_predicted = false;
                                app.mode = WorkspaceMode::CalibrationWizard(CalibStage::SetupAndTarget);
                            }
                        }

                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(&app.calib_status).size(11.5).color(pal.success));

                        // Unified 3-Stage RMS summary
                        ui.horizontal_wrapped(|ui| {
                            if let Some(r) = app.calib_session.coarse_rms_mm {
                                badge(ui, &crate::tf!("Coarse {:.3} мм","Coarse {:.3} mm", r), pal.accent);
                            }
                            if let Some(r) = app.calib_session.boundary_rms_mm {
                                badge(ui, &crate::tf!("Boundary {:.3} мм","Boundary {:.3} mm", r), pal.accent);
                            }
                            if let Some(r) = app.calib_session.fine_rms_mm {
                                badge(ui, &crate::tf!("Fine {:.3} мм","Fine {:.3} mm", r), pal.success);
                            }
                        });
                    });

                    ui.add_space(8.0);
                    let solved_any = app.calib_session.coarse_rms_mm.is_some()
                        || app.calib_session.boundary_rms_mm.is_some()
                        || app.calib_session.fine_rms_mm.is_some();
                    if next_step_button(ui, pal, solved_any, tr("Далее: Сохранить как пресет"))
                        .on_hover_text(tr("Проверить итоговые параметры и сохранить пользовательский пресет"))
                        .clicked()
                    {
                        app.mode = WorkspaceMode::CalibrationWizard(CalibStage::SavePreset);
                    }
}

fn show_step_save_preset(
    app: &mut StudioApp,
    ui: &mut egui::Ui,
    pal: &crate::theme::ThemePalette,
) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        section_card(ui, pal, tr("4. Итоговые параметры и создание пресета"), |ui| {
            let p = &app.calib_params;
            ui.horizontal_wrapped(|ui| {
                badge(ui, p.family.label(), pal.accent);
                if app.settings.show_advanced {
                    badge(ui, &crate::tf!("R_in={:.5} мм","R_in={:.5} mm", p.inner_radius_mm), pal.success);
                    badge(ui, &crate::tf!("R_out={:.5} мм","R_out={:.5} mm", p.outer_radius_mm), pal.success);
                    badge(ui, &crate::tf!("Скорость: {:.1}x","Speed: {:.1}x", app.calib_burn_speed), pal.accent);
                } else {
                    badge(ui, tr("Калибровка готова к сохранению"), pal.success);
                }
            });
            if app.settings.show_advanced {
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(crate::tf!("Bit={:.2} нм | V={:.1} мм/с | c1={:.7} | c2={:.7} | c3={:.7}","Bit={:.2} nm | V={:.1} mm/s | c1={:.7} | c2={:.7} | c3={:.7}",
                        p.channel_bit_nm,
                        p.linear_velocity_mm_s,
                        p.pitch_linear,
                        p.pitch_quadratic,
                        p.pitch_cubic
                    ))
                    .monospace()
                    .size(12.0),
                );
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(tr("Название пресета:"));
                ui.add(egui::TextEdit::singleline(&mut app.new_preset_name).desired_width(280.0));
            });
            ui.horizontal(|ui| {
                ui.label(tr("Заметка / марка диска:"));
                ui.add(egui::TextEdit::singleline(&mut app.new_preset_desc).desired_width(280.0));
            });

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if icon_button(ui, AppIcon::Save, tr("Сохранить пресет"))
                    .on_hover_text(tr("Сохранить пресет и калиброванную скорость в user_presets.json"))
                    .clicked()
                {
                    app.save_calibration_as_preset();
                }
            });
            ui.add_space(6.0);
            if next_step_button(ui, pal, true, tr("Сохранить и создать проект с этим пресетом"))
                .on_hover_text(tr("Сохранить пресет и сразу перейти к дизайну диска"))
                .clicked()
            {
                if let Some(id) = app.save_calibration_as_preset() {
                    let name = app.new_preset_name.clone();
                    app.start_project_with_preset(&id, &name);
                }
            }
        });
    });
}
