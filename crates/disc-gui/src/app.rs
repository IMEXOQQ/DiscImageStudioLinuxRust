use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};

use disc_burn::{
    analyze_burn_speed_profile, benchmark_burn_backends, format_rw_disc,
    parse_burn_telemetry_line, probe_media_info, run_physical_speed_probe, scan_optical_drives,
    stop_drive_spindle, unmount_device, BackendBenchmarkEntry, BurnExecutor, BurnOptions,
    BurnTelemetrySample, BurnTool, MediaInfo, OpticalDrive, PhysicalProbeMode,
    PhysicalSpeedProbeOptions, SpeedAnalysisReport, SpeedPolicy,
};
use disc_core::bluray::generate_bluray_layers_iso;
use disc_core::cd::{
    generate_cd_calibration_disc, generate_cd_layers_disc, render_cd_track_readback,
};
use disc_core::dvd::{
    generate_dvd_calibration_iso, generate_dvd_layers_iso, render_dvd_iso_readback,
    GenerationOptions,
};
use disc_core::logging;
use disc_core::preview::{
    render_calibration_preview, render_design_layers_preview, DesignViewMode,
};
use disc_core::solver::{
    auto_detect_disc_contours, auto_trace_pattern_curves, fit_boundary_curves_with_prior,
    fit_circle_pratt, fit_fine_curves_and_rings_with_prior, predict_calibration_curves,
    predict_fine_ring_radii, read_coarse_angle_sweep, rectify_disc_photo,
    solve_radii_from_coarse_bands, suggest_photo_contours, BandEdgePoint, CalibrationSession,
    CircleFit, CurveFitResult, CurveTraceSegment, PhotoRectification,
};
use disc_core::{
    compute_calibration_readback_stats, fine_ring_radii_mm, render_text_full, render_text_tight,
    CalibrationPattern,
    CalibrationReadbackStats, DiscFamily, DiscParameters, DiscPreset, ImageLayer, ImageTransform,
    LoadedLayer, PresetStore, ProjectDocument, RecentProjectsStore, TextStyle,
};

use crate::canvas::{
    DesignCanvasState, LayerDrawItem, PhotoCanvasState, PhotoContourKind,
};
use crate::i18n::{set_language, tr};
use crate::icons::{icon_button, paint_icon, AppIcon};
use crate::theme::{apply_theme, badge, setup_fonts, AppSettings, ThemePalette};
use crate::views;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectStage {
    Design,
    Generate,
    Burn,
}

impl ProjectStage {
    pub const ALL: [ProjectStage; 3] = [
        ProjectStage::Design,
        ProjectStage::Generate,
        ProjectStage::Burn,
    ];

    pub fn label_ru(self) -> &'static str {
        match self {
            ProjectStage::Design => tr("1. Дизайн"),
            ProjectStage::Generate => tr("2. Генерация"),
            ProjectStage::Burn => tr("3. Запись"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalibStage {
    SetupAndTarget,
    PhotoRectify,
    PatternTrace,
    SavePreset,
}

impl CalibStage {
    pub const ALL: [CalibStage; 4] = [
        CalibStage::SetupAndTarget,
        CalibStage::PhotoRectify,
        CalibStage::PatternTrace,
        CalibStage::SavePreset,
    ];

    pub fn label_ru(self) -> &'static str {
        match self {
            CalibStage::SetupAndTarget => tr("1. Мишень"),
            CalibStage::PhotoRectify => tr("2. Перспектива"),
            CalibStage::PatternTrace => tr("3. Разметка"),
            CalibStage::SavePreset => tr("4. Пресет"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceMode {
    Launcher,
    Project(ProjectStage),
    CalibrationWizard(CalibStage),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignSubPane {
    Editor,
    Layers,
    PreRender,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaintTool {
    #[default]
    Off,
    Brush,
    Eraser,
    Line,
    Ring,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveJob {
    Generating,
    Burning,
    Formatting,
    SpeedProbe,
    Readback,
    ProbingDrive,
}

pub enum WorkerEvent {
    GenProgress { percent: f32, status: String },
    GenDone(Result<String, String>),
    BurnProgress { percent: u32, line: String },
    BurnDone(Result<String, String>),
    FormatDone(Result<String, String>),
    SpeedProbeDone(Result<Vec<BackendBenchmarkEntry>, String>),
    DriveStopped(Result<String, String>),
    ReadbackDone(Result<(Vec<u8>, usize), String>),
    DriveProbed {
        drives: Vec<OpticalDrive>,
        media: Option<MediaInfo>,
    },
}

pub struct LayerCacheEntry {
    pub rgba: Arc<(Vec<u8>, usize, usize)>,
    pub preview_tex: Option<TextureHandle>,
    pub invert_cached: bool,
    pub is_text: bool,
    pub text_base_scale: Option<f64>,
    pub content_bounds: Option<(u32, u32, u32, u32)>,
    pub light_text_cached: bool,
}

impl LayerCacheEntry {
    fn new(rgba: Vec<u8>, width: usize, height: usize) -> Self {
        Self {
            rgba: Arc::new((rgba, width, height)),
            preview_tex: None,
            invert_cached: false,
            is_text: false,
            text_base_scale: None,
            content_bounds: None,
            light_text_cached: false,
        }
    }
}

#[derive(Clone)]
pub struct DesignUndoSnapshot {
    pub layers: Vec<ImageLayer>,
    pub parameters: DiscParameters,
    pub selected_layer_id: Option<String>,
}

#[derive(Clone)]
pub struct CalibUndoSnapshot {
    pub outer_points: Vec<(f64, f64)>,
    pub hole_points: Vec<(f64, f64)>,
    pub band_edges: Vec<BandEdgePoint>,
    pub boundary_segments: Vec<CurveTraceSegment>,
    pub fine_arms: Vec<CurveTraceSegment>,
}

struct PreviewJob {
    seq: u64,
    layers: Vec<(ImageLayer, Arc<(Vec<u8>, usize, usize)>)>,
    params: DiscParameters,
    dim: usize,
    mode: DesignViewMode,
    show_guides: bool,
}

struct PreviewOutput {
    seq: u64,
    dim: usize,
    rgba: Vec<u8>,
    error: Option<String>,
}

pub struct StudioApp {
    pub settings: AppSettings,
    pub mode: WorkspaceMode,
    pub design_subpane: DesignSubPane,
    pub has_active_project: bool,
    pub has_active_calibration: bool,
    pub show_settings_modal: bool,
    pub show_presets_modal: bool,
    pub show_new_project_modal: bool,
    pub show_new_calib_modal: bool,
    pub show_logs_modal: bool,
    pub show_preview_modal: bool,

    // Project & Presets
    pub project: ProjectDocument,
    pub project_path: Option<PathBuf>,
    pub recents: RecentProjectsStore,
    pub preset_store: PresetStore,
    pub launcher_family: DiscFamily,
    pub launcher_preset_id: String,
    pub launcher_project_name: String,

    // Undo/Redo stacks
    pub design_undo: Vec<DesignUndoSnapshot>,
    pub design_redo: Vec<DesignUndoSnapshot>,
    pub calib_undo: Vec<CalibUndoSnapshot>,
    pub calib_redo: Vec<CalibUndoSnapshot>,
    pub in_continuous_edit: bool,

    // Multi-layer image cache + GPU canvas + async CPU pre-render
    pub layer_cache: HashMap<String, LayerCacheEntry>,
    pub selected_layer_id: Option<String>,
    next_layer_seq: u64,
    pub design_tex: Option<TextureHandle>,
    pub design_tex_dim: usize,
    pub design_canvas: DesignCanvasState,
    pub radial_copy_count: usize,
    pub paint_tool: PaintTool,
    pub paint_radius_mm: f64,
    pub paint_dark: bool,
    paint_last_point: Option<(f64, f64)>,
    paint_start: Option<(f64, f64)>,
    paint_undo_started: bool,
    pub preview_dirty: bool,
    pub preview_rendering: bool,
    pub preview_seq: u64,
    pub last_preview_edit: Instant,
    pub view_mode: DesignViewMode,
    preview_slot: Arc<(Mutex<Option<PreviewJob>>, Condvar)>,
    preview_rx: mpsc::Receiver<PreviewOutput>,
    was_transform_interacting: bool,

    // Generation & Readback
    pub max_test_sectors: u32,
    pub gen_percent: f32,
    pub gen_status: String,
    pub readback_path: String,
    pub readback_tex: Option<TextureHandle>,
    pub readback_status: String,
    pub readback_deinterleave: bool,

    // Dedicated Calibration Wizard state
    pub calib_gen_params: DiscParameters,
    pub calib_params: DiscParameters,
    pub calib_session: CalibrationSession,
    pub calib_photo_rgba: Option<(Vec<u8>, usize, usize)>,
    pub calib_photo_tex: Option<TextureHandle>,
    pub calib_photo_size: (usize, usize),
    pub calib_rect_rgba: Option<(Vec<u8>, usize)>,
    pub calib_rectified_tex: Option<TextureHandle>,
    pub calib_rectified_radius_mm: f64,
    pub calib_target_tex: Option<TextureHandle>,
    pub calib_target_dirty: bool,
    pub calib_readback_stats: CalibrationReadbackStats,
    pub calib_dvd_compat_user_chosen: bool,
    pub calib_sectors_user_edited: bool,
    pub calib_ring_mode: PhotoContourKind,
    pub calib_show_photo_circles: bool,
    pub calib_show_predicted: bool,
    pub calib_snap_ray: bool,
    pub calib_ray_angle_deg: Option<f64>,
    pub calib_active_band_edge: usize,
    pub calib_photo_canvas: PhotoCanvasState,
    pub calib_rect_canvas: PhotoCanvasState,
    pub calib_outer_fit: Option<CircleFit>,
    pub calib_hole_fit: Option<CircleFit>,
    pub calib_rect: Option<PhotoRectification>,
    pub calib_boundary_segments: Vec<CurveTraceSegment>,
    pub calib_active_boundary_seg: usize,
    pub calib_fine_arms: Vec<CurveTraceSegment>,
    pub calib_active_fine_arm: usize,
    pub calib_predicted_curves: Vec<Vec<(f64, f64)>>,
    pub calib_fine_predicted_rings: Vec<f64>,
    pub calib_nominal_fine_rings: Vec<f64>,
    pub calib_last_fit: Option<CurveFitResult>,
    pub calib_last_rotation_rad: f64,
    pub calib_fit_cubic: bool,
    pub calib_status: String,
    pub new_preset_name: String,
    pub new_preset_desc: String,
    pub last_saved_preset_id: Option<String>,
    pub calib_burn_speed: f64,

    // Burning & Drives
    pub drives: Vec<OpticalDrive>,
    pub selected_drive_idx: usize,
    pub media_info: Option<MediaInfo>,
    pub burn_file_path: String,
    pub burn_speed_policy: SpeedPolicy,
    pub burn_custom_speed: f64,
    pub burn_fifo_mb: u32,
    pub burn_tool: BurnTool,
    pub allow_rw_overwrite: bool,
    pub force_dvd_compat: bool,
    pub cdrskin_verbose: bool,
    pub auto_eject: bool,
    pub dry_run: bool,
    pub confirm_burn: bool,
    pub burn_percent: u32,
    pub burn_logs: Vec<String>,
    pub burn_telemetry: Vec<BurnTelemetrySample>,
    pub speed_analysis: Option<SpeedAnalysisReport>,
    pub bench_results: Vec<BackendBenchmarkEntry>,
    pub probe_mode: PhysicalProbeMode,
    pub burn_error_dialog: Option<String>,

    // Background worker & status toast
    pub active_job: Option<ActiveJob>,
    pub cancel_flag: Option<Arc<AtomicBool>>,
    tx: mpsc::Sender<WorkerEvent>,
    rx: mpsc::Receiver<WorkerEvent>,
    pub toast: Option<(String, Color32, Instant)>,
}

pub fn timestamped_name(prefix: &str) -> String {
    format!("{} {}", prefix, Local::now().format("%Y-%m-%d %H-%M"))
}

fn unique_display_name<I, S>(base: &str, used_names: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let base = base.trim();
    let used: Vec<String> = used_names
        .into_iter()
        .map(|name| name.as_ref().trim().to_lowercase())
        .collect();
    if !used.contains(&base.to_lowercase()) {
        return base.to_string();
    }
    for index in 2.. {
        let candidate = format!("{base} ({index})");
        if !used.contains(&candidate.to_lowercase()) {
            return candidate;
        }
    }
    unreachable!()
}

fn send_desktop_notification(summary: &str, body: &str) {
    let sum = summary.to_string();
    let msg = body.to_string();
    thread::spawn(move || {
        let _ = Command::new("notify-send")
            .args(["-a", "DiscImageStudio", &sum, &msg])
            .output();
    });
}

impl StudioApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::new_with_ctx(cc.egui_ctx.clone(), true)
    }

    pub fn new_with_ctx(egui_ctx: egui::Context, probe_drives_on_start: bool) -> Self {
        let settings = AppSettings::load();
        set_language(settings.language);
        setup_fonts(&egui_ctx);
        apply_theme(&egui_ctx, settings.theme);

        let (tx, rx) = mpsc::channel();
        let preset_store = PresetStore::load_default();
        let recents = RecentProjectsStore::load_default();
        #[cfg(not(test))]
        let calib_session = CalibrationSession::load(&CalibrationSession::autosave_path())
            .unwrap_or_default();
        #[cfg(test)]
        let calib_session = CalibrationSession::default();

        // Persistent latest-wins async Burn Pre-render worker
        let preview_slot = Arc::new((Mutex::new(None::<PreviewJob>), Condvar::new()));
        let (preview_done_tx, preview_rx) = mpsc::channel::<PreviewOutput>();
        {
            let slot = preview_slot.clone();
            let ui_ctx = egui_ctx.clone();
            thread::spawn(move || {
                let (lock, cvar) = &*slot;
                loop {
                    let job = {
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        while guard.is_none() {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        guard.take()
                    };
                    let Some(job) = job else {
                        continue;
                    };
                    let loaded: Vec<LoadedLayer<'_>> = job
                        .layers
                        .iter()
                        .map(|(spec, arc)| LoadedLayer {
                            spec,
                            rgba: arc.0.as_slice(),
                            width: arc.1,
                            height: arc.2,
                        })
                        .collect();
                    let out = match render_design_layers_preview(
                        &loaded,
                        &job.params,
                        job.dim,
                        job.mode,
                        job.show_guides,
                    ) {
                        Ok(rgba) => PreviewOutput {
                            seq: job.seq,
                            dim: job.dim,
                            rgba,
                            error: None,
                        },
                        Err(e) => PreviewOutput {
                            seq: job.seq,
                            dim: job.dim,
                            rgba: Vec::new(),
                            error: Some(e.to_string()),
                        },
                    };
                    let _ = preview_done_tx.send(out);
                    ui_ctx.request_repaint();
                }
            });
        }

        let default_preset_id = preset_store
            .by_family(DiscFamily::Dvd)
            .first()
            .map(|p| p.id.clone())
            .unwrap_or_else(|| "dvd-5-120mm".into());

        let mut default_project = ProjectDocument::new(&timestamped_name("DVD"), DiscFamily::Dvd);
        if let Some(p) = preset_store.by_id(&default_preset_id) {
            default_project.parameters = p.apply_to(&default_project.parameters);
            default_project.preset_id = p.id.clone();
        }
        let calib_gen_params = calib_session.parameters.clone();
        let calib_params = calib_session
            .accepted_parameters()
            .cloned()
            .unwrap_or_else(|| calib_gen_params.clone());
        let calib_snap_ray = calib_session.pattern == CalibrationPattern::Coarse;

        let mut boundary_segs: Vec<CurveTraceSegment> = Vec::new();
        let mut fine_arms: Vec<CurveTraceSegment> = Vec::new();

        for seg in &calib_session.curve_segments {
            if calib_session.pattern == CalibrationPattern::Fine {
                fine_arms.push(seg.clone());
            } else {
                boundary_segs.push(seg.clone());
            }
        }
        if boundary_segs.is_empty() {
            boundary_segs.push(CurveTraceSegment {
                id: 0,
                points_mm: Vec::new(),
            });
        }
        if fine_arms.is_empty() {
            for id in 0..4 {
                fine_arms.push(CurveTraceSegment {
                    id,
                    points_mm: Vec::new(),
                });
            }
        }

        let calib_nominal_fine_rings = fine_ring_radii_mm(&calib_gen_params);
        let calib_readback_stats =
            compute_calibration_readback_stats(calib_session.pattern, &calib_gen_params);

        let mut app = Self {
            burn_tool: settings.default_burn_tool,
            burn_speed_policy: settings.speed_policy,
            burn_fifo_mb: settings.burn_fifo_mb,
            auto_eject: settings.auto_eject,
            settings,
            mode: WorkspaceMode::Launcher,
            design_subpane: DesignSubPane::Editor,
            has_active_project: false,
            has_active_calibration: false,
            show_settings_modal: false,
            show_presets_modal: false,
            show_new_project_modal: false,
            show_new_calib_modal: false,
            show_logs_modal: false,
            show_preview_modal: false,
            project: default_project,
            project_path: None,
            recents,
            preset_store,
            launcher_family: DiscFamily::Dvd,
            launcher_preset_id: default_preset_id,
            launcher_project_name: timestamped_name("DVD"),
            design_undo: Vec::new(),
            design_redo: Vec::new(),
            calib_undo: Vec::new(),
            calib_redo: Vec::new(),
            in_continuous_edit: false,
            layer_cache: HashMap::new(),
            selected_layer_id: None,
            next_layer_seq: 1,
            design_tex: None,
            design_tex_dim: 0,
            design_canvas: DesignCanvasState::default(),
            radial_copy_count: 4,
            paint_tool: PaintTool::Off,
            paint_radius_mm: 1.0,
            paint_dark: true,
            paint_last_point: None,
            paint_start: None,
            paint_undo_started: false,
            preview_dirty: true,
            preview_rendering: false,
            preview_seq: 0,
            last_preview_edit: Instant::now(),
            view_mode: DesignViewMode::Burn,
            preview_slot,
            preview_rx,
            was_transform_interacting: false,
            max_test_sectors: 0,
            gen_percent: 0.0,
            gen_status: tr("Готов к сборке образа").into(),
            readback_path: String::new(),
            readback_tex: None,
            readback_status: tr("Выберите сгенерированный .iso или .wav").into(),
            readback_deinterleave: true,
            calib_gen_params,
            calib_params,
            calib_session,
            calib_photo_rgba: None,
            calib_photo_tex: None,
            calib_photo_size: (0, 0),
            calib_rect_rgba: None,
            calib_rectified_tex: None,
            calib_rectified_radius_mm: 62.0,
            calib_target_tex: None,
            calib_target_dirty: true,
            calib_readback_stats,
            calib_dvd_compat_user_chosen: false,
            calib_sectors_user_edited: false,
            calib_ring_mode: PhotoContourKind::OuterRim,
            calib_show_photo_circles: false,
            calib_show_predicted: false,
            calib_snap_ray,
            calib_ray_angle_deg: None,
            calib_active_band_edge: 0,
            calib_photo_canvas: PhotoCanvasState::default(),
            calib_rect_canvas: PhotoCanvasState::default(),
            calib_outer_fit: None,
            calib_hole_fit: None,
            calib_rect: None,
            calib_boundary_segments: boundary_segs,
            calib_active_boundary_seg: 0,
            calib_fine_arms: fine_arms,
            calib_active_fine_arm: 0,
            calib_predicted_curves: Vec::new(),
            calib_fine_predicted_rings: Vec::new(),
            calib_nominal_fine_rings,
            calib_last_fit: None,
            calib_last_rotation_rad: 0.0,
            calib_fit_cubic: true,
            calib_status: tr("Шаг 1: выберите или запишите мишень.").into(),
            new_preset_name: timestamped_name(tr("Пресет DVD")),
            new_preset_desc: String::new(),
            last_saved_preset_id: None,
            calib_burn_speed: 4.0,
            drives: Vec::new(),
            selected_drive_idx: 0,
            media_info: None,
            burn_file_path: String::new(),
            burn_custom_speed: 4.0,
            allow_rw_overwrite: false,
            force_dvd_compat: false,
            cdrskin_verbose: false,
            dry_run: false,
            confirm_burn: false,
            burn_percent: 0,
            burn_logs: Vec::new(),
            burn_telemetry: Vec::new(),
            speed_analysis: None,
            bench_results: Vec::new(),
            probe_mode: PhysicalProbeMode::SimulateDummy,
            burn_error_dialog: None,
            active_job: None,
            cancel_flag: None,
            tx,
            rx,
            toast: None,
        };
        if probe_drives_on_start {
            app.refresh_drives();
        }
        app
    }

    pub fn palette(&self) -> ThemePalette {
        ThemePalette::for_preset(self.settings.theme)
    }

    pub fn apply_and_save_settings(&mut self, ctx: &egui::Context) {
        set_language(self.settings.language);
        apply_theme(ctx, self.settings.theme);
        self.auto_eject = self.settings.auto_eject;
        self.mark_preview_dirty();
        self.settings.save();
    }

    pub fn mark_preview_dirty(&mut self) {
        self.preview_dirty = true;
        self.last_preview_edit = Instant::now();
    }

    pub fn notify(&mut self, msg: impl Into<String>, color: Color32) {
        let s = msg.into();
        logging::log_info("ui", &s);
        self.toast = Some((s, color, Instant::now()));
    }

    pub fn active_preset_name(&self) -> String {
        self.preset_store
            .by_id(&self.project.preset_id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| tr("Пользовательский").into())
    }

    // -------------------------------------------------------------------------
    // Undo / Redo Stacks & Micro-Nudging
    // -------------------------------------------------------------------------

    pub fn capture_design_snapshot(&self) -> DesignUndoSnapshot {
        DesignUndoSnapshot {
            layers: self.project.layers.clone(),
            parameters: self.project.parameters.clone(),
            selected_layer_id: self.selected_layer_id.clone(),
        }
    }

    pub fn commit_design_undo_gesture(&mut self, pointer_down: bool, snap: DesignUndoSnapshot) {
        if !pointer_down || !self.in_continuous_edit {
            self.design_undo.push(snap);
            if self.design_undo.len() > 40 {
                self.design_undo.remove(0);
            }
            self.design_redo.clear();
            if pointer_down {
                self.in_continuous_edit = true;
            }
        }
    }

    pub fn push_design_undo(&mut self) {
        let snap = self.capture_design_snapshot();
        self.commit_design_undo_gesture(false, snap);
    }

    pub fn undo_design(&mut self) {
        let pal = self.palette();
        if let Some(prev) = self.design_undo.pop() {
            self.design_redo.push(DesignUndoSnapshot {
                layers: self.project.layers.clone(),
                parameters: self.project.parameters.clone(),
                selected_layer_id: self.selected_layer_id.clone(),
            });
            self.project.layers = prev.layers;
            self.project.parameters = prev.parameters;
            self.selected_layer_id = prev.selected_layer_id;
            self.mark_preview_dirty();
            self.notify(tr("Отмена действия (Undo)"), pal.text_muted);
        }
    }

    pub fn redo_design(&mut self) {
        let pal = self.palette();
        if let Some(nxt) = self.design_redo.pop() {
            self.design_undo.push(DesignUndoSnapshot {
                layers: self.project.layers.clone(),
                parameters: self.project.parameters.clone(),
                selected_layer_id: self.selected_layer_id.clone(),
            });
            self.project.layers = nxt.layers;
            self.project.parameters = nxt.parameters;
            self.selected_layer_id = nxt.selected_layer_id;
            self.mark_preview_dirty();
            self.notify(tr("Повтор действия (Redo)"), pal.text_muted);
        }
    }

    pub fn capture_calib_snapshot(&self) -> CalibUndoSnapshot {
        CalibUndoSnapshot {
            outer_points: self.calib_session.outer_points.clone(),
            hole_points: self.calib_session.hole_points.clone(),
            band_edges: self.calib_session.band_edges.clone(),
            boundary_segments: self.calib_boundary_segments.clone(),
            fine_arms: self.calib_fine_arms.clone(),
        }
    }

    pub fn commit_calib_undo_gesture(&mut self, pointer_down: bool, snap: CalibUndoSnapshot) {
        if !pointer_down || !self.in_continuous_edit {
            self.calib_undo.push(snap);
            if self.calib_undo.len() > 40 {
                self.calib_undo.remove(0);
            }
            self.calib_redo.clear();
            if pointer_down {
                self.in_continuous_edit = true;
            }
        }
    }

    pub fn push_calib_undo(&mut self) {
        let snap = self.capture_calib_snapshot();
        self.commit_calib_undo_gesture(false, snap);
    }

    pub fn undo_calib(&mut self) {
        let pal = self.palette();
        if let Some(prev) = self.calib_undo.pop() {
            self.calib_redo.push(CalibUndoSnapshot {
                outer_points: self.calib_session.outer_points.clone(),
                hole_points: self.calib_session.hole_points.clone(),
                band_edges: self.calib_session.band_edges.clone(),
                boundary_segments: self.calib_boundary_segments.clone(),
                fine_arms: self.calib_fine_arms.clone(),
            });
            self.calib_session.outer_points = prev.outer_points;
            self.calib_session.hole_points = prev.hole_points;
            self.calib_session.band_edges = prev.band_edges;
            self.calib_boundary_segments = prev.boundary_segments;
            self.calib_fine_arms = prev.fine_arms;
            self.calib_show_photo_circles = false;
            self.notify(tr("Калибровка: отмена (Undo)"), pal.text_muted);
        }
    }

    pub fn redo_calib(&mut self) {
        let pal = self.palette();
        if let Some(nxt) = self.calib_redo.pop() {
            self.calib_undo.push(CalibUndoSnapshot {
                outer_points: self.calib_session.outer_points.clone(),
                hole_points: self.calib_session.hole_points.clone(),
                band_edges: self.calib_session.band_edges.clone(),
                boundary_segments: self.calib_boundary_segments.clone(),
                fine_arms: self.calib_fine_arms.clone(),
            });
            self.calib_session.outer_points = nxt.outer_points;
            self.calib_session.hole_points = nxt.hole_points;
            self.calib_session.band_edges = nxt.band_edges;
            self.calib_boundary_segments = nxt.boundary_segments;
            self.calib_fine_arms = nxt.fine_arms;
            self.notify(tr("Калибровка: повтор (Redo)"), pal.text_muted);
        }
    }

    // -------------------------------------------------------------------------
    // Project Creation, Modal Forms, Preset Application & Wizard Entry
    // -------------------------------------------------------------------------

    pub fn open_new_project_modal(&mut self) {
        self.launcher_project_name = timestamped_name(self.launcher_family.label());
        self.show_new_project_modal = true;
    }

    pub fn open_new_calib_modal(&mut self) {
        self.new_preset_name = timestamped_name(&crate::tf!("Калибр. {}","Calibration {}", self.calib_gen_params.family.label()));
        self.show_new_calib_modal = true;
    }

    pub fn select_launcher_family(&mut self, family: DiscFamily) {
        self.launcher_family = family;
        if let Some(first) = self.preset_store.by_family(family).first() {
            self.launcher_preset_id = first.id.clone();
        }
        self.launcher_project_name = timestamped_name(family.label());
    }

    pub fn start_project_with_preset(&mut self, preset_id: &str, project_name: &str) {
        let pal = self.palette();
        let base_name = if project_name.trim().is_empty() {
            timestamped_name(self.launcher_family.label())
        } else {
            project_name.trim().to_string()
        };
        let name = unique_display_name(
            &base_name,
            self.recents
                .entries()
                .iter()
                .map(|entry| entry.name.clone())
                .chain(
                    self.has_active_project
                        .then(|| self.project.name.clone()),
                ),
        );
        self.launcher_project_name = name.clone();
        let preset_opt = self.preset_store.by_id(preset_id).cloned();
        let family = preset_opt
            .as_ref()
            .map(|p| p.family)
            .unwrap_or(self.launcher_family);

        self.project = ProjectDocument::new(&name, family);
        if let Some(ref p) = preset_opt {
            self.project.parameters = p.apply_to(&self.project.parameters);
            self.project.preset_id = p.id.clone();
            self.apply_preset_burn_hints(p);
        }
        self.project_path = None;
        self.layer_cache.clear();
        self.selected_layer_id = None;
        self.design_undo.clear();
        self.design_redo.clear();
        self.design_tex = None;
        self.has_active_project = true;
        self.show_new_project_modal = false;
        self.mark_preview_dirty();
        self.mode = WorkspaceMode::Project(ProjectStage::Design);
        self.notify(crate::tf!("Открыт проект «{}»","Opened project “{}”", name), pal.success);
    }

    pub fn apply_preset_burn_hints(&mut self, preset: &DiscPreset) {
        if let Some(spd) = preset.calibrated_speed {
            self.burn_custom_speed = spd;
            self.calib_burn_speed = spd;
            if preset.pass_speed_flag == Some(false) {
                self.burn_speed_policy = SpeedPolicy::DriveNativeNoFlag;
            } else if spd < 1.0 {
                self.burn_speed_policy = SpeedPolicy::Exact(spd);
            } else {
                self.burn_speed_policy = SpeedPolicy::Custom(spd);
            }
        }
        if let Some(ref tool_str) = preset.preferred_burn_tool {
            self.burn_tool = match tool_str.as_str() {
                "growisofs" => BurnTool::Growisofs,
                "cdrskin" => BurnTool::Cdrskin,
                "xorriso" => BurnTool::Xorriso,
                _ => BurnTool::Auto,
            };
        }
        if let Some(fifo) = preset.burn_fifo_mb {
            self.burn_fifo_mb = fifo.clamp(16, 256);
        }
    }

    pub fn save_burn_hints_to_current_preset(&mut self) -> bool {
        let pal = self.palette();
        let pid = self.project.preset_id.clone();
        let Some(mut preset) = self.preset_store.by_id(&pid).cloned() else {
            self.notify(tr("Активный пресет не найден"), pal.warning);
            return false;
        };
        let speed_val = match self.burn_speed_policy {
            SpeedPolicy::Custom(v) | SpeedPolicy::Exact(v) if v.is_finite() && v > 0.0 => Some(v),
            _ => Some(self.burn_custom_speed.max(0.1)),
        };
        preset.calibrated_speed = speed_val;
        preset.preferred_burn_tool = Some(match self.burn_tool {
            BurnTool::Auto => "auto".into(),
            BurnTool::Growisofs => "growisofs".into(),
            BurnTool::Cdrskin => "cdrskin".into(),
            BurnTool::Xorriso => "xorriso".into(),
        });
        preset.burn_fifo_mb = Some(self.burn_fifo_mb);
        preset.pass_speed_flag = Some(!matches!(
            self.burn_speed_policy,
            SpeedPolicy::DriveNativeNoFlag
        ));
        if let Some(ref media) = self.media_info {
            if let Some(ref mid) = media.media_id {
                if !preset.media_id_hints.iter().any(|h| h == mid) {
                    preset.media_id_hints.push(mid.clone());
                }
            }
        }
        match self.preset_store.save_user_preset(preset) {
            Ok(()) => {
                self.notify(tr("Настройки записи сохранены в пресет"), pal.success);
                true
            }
            Err(e) => {
                self.notify(e.to_string(), pal.danger);
                false
            }
        }
    }

    pub fn apply_burn_benchmark_entry(&mut self, entry: &BackendBenchmarkEntry) {
        self.burn_tool = entry.tool;
        self.burn_speed_policy = entry.speed_policy;
        self.burn_fifo_mb = entry.fifo_mb;
        if let SpeedPolicy::Custom(speed) | SpeedPolicy::Exact(speed) = entry.speed_policy {
            self.burn_custom_speed = speed;
            self.calib_burn_speed = speed;
        }
    }

    pub fn apply_speed_analysis_recommendation(&mut self) -> bool {
        let Some(report) = self.speed_analysis.as_ref().filter(|report| report.throttled) else {
            return false;
        };
        self.burn_tool = report.recommended_tool;
        self.burn_speed_policy = report.recommended_policy;
        self.burn_fifo_mb = 64;
        if let SpeedPolicy::Custom(speed) | SpeedPolicy::Exact(speed) = report.recommended_policy {
            self.burn_custom_speed = speed;
            self.calib_burn_speed = speed;
        }
        true
    }

    pub fn auto_select_burn_configuration(&mut self, family: DiscFamily) -> bool {
        let pal = self.palette();
        let bg_suspended = self
            .media_info
            .as_ref()
            .and_then(|media| media.bg_format_status.as_deref())
            .map(|status| status.eq_ignore_ascii_case("suspended"))
            .unwrap_or(false);
        if bg_suspended {
            self.notify(
                tr("Сначала нажмите «Подготовить RW» — после этого автоподбор сможет выбрать скорость"),
                pal.warning,
            );
            return false;
        }

        let applied = if self.apply_speed_analysis_recommendation() {
            true
        } else {
            self.run_speed_backend_benchmark(family);
            self.bench_results
                .iter()
                .find(|entry| entry.recommended)
                .cloned()
                .map(|entry| {
                    self.apply_burn_benchmark_entry(&entry);
                })
                .is_some()
        };
        if !applied {
            self.notify(
                tr("Не удалось подобрать настройки автоматически. Проверьте диск и установленные инструменты записи"),
                pal.warning,
            );
            return false;
        }

        let saved = self.save_burn_hints_to_current_preset();
        self.notify(
            if saved {
                tr("Настройки записи подобраны и сохранены в пресет")
            } else {
                tr("Настройки записи подобраны, но пресет сохранить не удалось")
            },
            if saved { pal.success } else { pal.warning },
        );
        saved
    }

    /// Reads `total_sectors` from the inserted optical medium (if probed and > 0) into calibration parameters.
    pub fn apply_media_sectors_to_calibration(&mut self, force: bool) -> bool {
        let Some(ref m) = self.media_info else {
            return false;
        };
        if !m.present || m.total_sectors == 0 {
            return false;
        }
        let up = m.media_type.to_ascii_uppercase();
        let media_fam = if up.contains("CD") {
            DiscFamily::Cd
        } else if up.contains("BD") {
            DiscFamily::BluRay
        } else {
            DiscFamily::Dvd
        };
        if !force && media_fam != self.calib_gen_params.family {
            return false;
        }
        let total = m.total_sectors.min(u32::MAX as u64) as u32;
        if total == 0 {
            return false;
        }
        if force && media_fam != self.calib_gen_params.family {
            self.calib_gen_params.family = media_fam;
            if let Some(p) = self.preset_store.by_family(media_fam).first() {
                self.calib_gen_params = p.apply_to(&self.calib_gen_params);
            }
            self.calib_params = self.calib_gen_params.clone();
        }
        let usable = if media_fam == DiscFamily::Cd {
            total.saturating_sub(2).max(1)
        } else {
            total
        };
        self.calib_gen_params.total_sectors = total;
        self.calib_gen_params.usable_sectors = usable;
        self.calib_params.total_sectors = total;
        self.calib_params.usable_sectors = usable;
        self.calib_nominal_fine_rings = fine_ring_radii_mm(&self.calib_gen_params);
        self.calib_target_dirty = true;
        true
    }

    pub fn enter_calibration_wizard(&mut self, base_preset_id: Option<&str>) {
        let from_modal = self.show_new_calib_modal;
        if let Some(id) = base_preset_id {
            if let Some(p) = self.preset_store.by_id(id).cloned() {
                self.calib_gen_params = p.apply_to(&self.calib_gen_params);
                self.calib_params = self.calib_gen_params.clone();
                self.apply_preset_burn_hints(&p);
                if !from_modal || self.new_preset_name.trim().is_empty() {
                    self.new_preset_name = timestamped_name(&crate::tf!("{} (Калибр.)","{} (Calibration)", p.family.label()));
                }
            }
        } else if !from_modal || self.new_preset_name.trim().is_empty() {
            self.new_preset_name = timestamped_name(&crate::tf!("Калибр. {}","Calibration {}", self.calib_gen_params.family.label()));
        }
        self.calib_dvd_compat_user_chosen = false;
        self.calib_sectors_user_edited = false;
        // C# parity (CalibrationTarget.EffectiveDvdReadCompatibilityMode): calibration targets
        // default to Off. Read-compatibility byte substitutions speckle solid pattern features
        // (cross arms, guards, half-disc) and destroy the optical contrast calibration relies on.
        self.calib_gen_params.dvd_read_compatibility = disc_core::DvdReadCompatibilityMode::Off;
        self.calib_params.dvd_read_compatibility = disc_core::DvdReadCompatibilityMode::Off;
        self.apply_media_sectors_to_calibration(false);
        self.calib_nominal_fine_rings = fine_ring_radii_mm(&self.calib_gen_params);
        self.calib_target_dirty = true;
        self.calib_snap_ray = self.calib_session.pattern == CalibrationPattern::Coarse;
        self.last_saved_preset_id = None;
        self.has_active_calibration = true;
        self.show_new_calib_modal = false;
        self.mode = WorkspaceMode::CalibrationWizard(CalibStage::SetupAndTarget);
    }

    pub fn apply_preset_to_project(&mut self, preset_id: &str) {
        let pal = self.palette();
        if let Some(p) = self.preset_store.by_id(preset_id).cloned() {
            self.push_design_undo();
            self.project.parameters = p.apply_to(&self.project.parameters);
            self.project.preset_id = p.id.clone();
            self.apply_preset_burn_hints(&p);
            self.mark_preview_dirty();
            self.notify(crate::tf!("Применён пресет: {}","Preset applied: {}", p.name), pal.success);
        }
    }

    // -------------------------------------------------------------------------
    // Multi-Layer PNG/JPG Design Engine
    // -------------------------------------------------------------------------

    fn next_layer_id(&mut self) -> String {
        let id = format!("layer-{}", self.next_layer_seq);
        self.next_layer_seq += 1;
        id
    }

    pub fn cache_image_path(&mut self, path: &Path) -> Result<(usize, usize), String> {
        let key = path.to_string_lossy().to_string();
        if let Some(entry) = self.layer_cache.get(&key) {
            return Ok((entry.rgba.1, entry.rgba.2));
        }
        let bytes = std::fs::read(path)
            .map_err(|e| crate::tf!("Ошибка открытия изображения: {}","Could not open image: {}", e))?;
        let img = image::load_from_memory(&bytes)
            .map_err(|e| crate::tf!("Ошибка открытия изображения: {}","Could not open image: {}", e))?;
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let entry = LayerCacheEntry::new(rgba.into_raw(), w as usize, h as usize);
        self.layer_cache.insert(key, entry);
        Ok((w as usize, h as usize))
    }

    pub fn add_layer_from_path(&mut self, path: &Path) {
        match self.cache_image_path(path) {
            Ok((w, h)) => {
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(tr("Слой"))
                    .to_string();
                self.push_new_layer(name, path.to_string_lossy().to_string(), w, h);
            }
            Err(e) => {
                let pal = self.palette();
                self.notify(e, pal.danger);
            }
        }
    }

    pub fn add_layer_from_bytes(&mut self, name: &str, bytes: &[u8]) {
        let pal = self.palette();
        match image::load_from_memory(bytes) {
            Ok(img) => {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                let key = format!("memory://{}", name);
                self.layer_cache.insert(
                    key.clone(),
                    LayerCacheEntry::new(rgba.into_raw(), w as usize, h as usize),
                );
                self.push_new_layer(name.to_string(), key, w as usize, h as usize);
            }
            Err(e) => self.notify(
                crate::tf!("Ошибка открытия изображения: {}","Could not open image: {}", e),
                pal.danger,
            ),
        }
    }

    fn push_new_layer(&mut self, name: String, image_path: String, w: usize, h: usize) {
        let pal = self.palette();
        self.push_design_undo();
        let id = self.next_layer_id();
        self.project.layers.push(ImageLayer {
            id: id.clone(),
            name,
            image_path: image_path.clone(),
            text: None,
            visible: true,
            opacity: 1.0,
            transform: ImageTransform::default(),
            brightness: 0.0,
            contrast: 1.0,
            dither_strength_override: None,
            dither_algorithm_override: None,
        });
        self.project.image_path = image_path;
        self.selected_layer_id = Some(id);
        self.mark_preview_dirty();
        self.notify(crate::tf!("Добавлен слой ({}×{})","Layer added ({}×{})", w, h), pal.success);
    }

    pub fn add_text_layer(&mut self) {
        let id = self.next_layer_id();
        let style = TextStyle::default();
        let name = style
            .text
            .chars()
            .take(24)
            .collect::<String>();
        let layer = ImageLayer {
            id: id.clone(),
            name,
            image_path: format!("text://{}", id),
            text: Some(style),
            visible: true,
            opacity: 1.0,
            transform: ImageTransform::default(),
            brightness: 0.0,
            contrast: 1.0,
            dither_strength_override: None,
            dither_algorithm_override: None,
        };
        self.push_design_undo();
        self.project.layers.push(layer);
        self.selected_layer_id = Some(id);
        self.refresh_text_layer(self.project.layers.len() - 1);
        self.mark_preview_dirty();
    }

    pub fn refresh_text_layer(&mut self, idx: usize) {
        let Some(layer) = self.project.layers.get(idx) else {
            return;
        };
        let Some(style) = layer.text.clone() else {
            return;
        };
        let image_path = layer.image_path.clone();
        let current_scale = layer.transform.scale;
        let old_base = self
            .layer_cache
            .get(&image_path)
            .and_then(|entry| entry.text_base_scale);
        let rendered = if style.layout == disc_core::TextLayout::Arc {
            render_text_full(&style, 1024)
        } else {
            render_text_tight(&style, 1024)
        };
        match rendered {
            Ok(raster) => {
                let base_scale = if style.text.trim().is_empty() {
                    old_base.unwrap_or(current_scale)
                } else {
                    raster.base_scale(self.project.parameters.outer_radius_mm)
                };
                let user_scale = old_base
                    .filter(|old| old.is_finite() && *old > 0.001)
                    .map(|old| current_scale / old)
                    .unwrap_or(current_scale);
                self.project.layers[idx].transform.scale = base_scale * user_scale;
                let (w, h) = raster.image.dimensions();
                let content_bounds = raster.content_bounds;
                let mut entry = LayerCacheEntry::new(raster.image.into_raw(), w as usize, h as usize);
                entry.is_text = true;
                entry.text_base_scale = Some(base_scale);
                entry.content_bounds = content_bounds;
                self.layer_cache.insert(image_path, entry);
            }
            Err(e) => {
                let pal = self.palette();
                self.notify(e, pal.warning);
            }
        }
    }

    fn layer_pixel_from_disc(
        layer: &ImageLayer,
        entry: &LayerCacheEntry,
        x_mm: f64,
        y_mm: f64,
        outer_r_mm: f64,
    ) -> Option<(f64, f64)> {
        let transform = layer.transform;
        let scale = if transform.scale > 0.001 { transform.scale } else { 1.0 };
        let dx = x_mm - transform.offset_x_mm;
        let dy = y_mm - transform.offset_y_mm;
        let angle = -transform.rotation_deg.to_radians();
        let rx = dx * angle.cos() - dy * angle.sin();
        let ry = dx * angle.sin() + dy * angle.cos();
        let norm_x = rx / (outer_r_mm * scale);
        let norm_y = ry / (outer_r_mm * scale);
        let (width, height) = (entry.rgba.1, entry.rgba.2);
        let (u, v) = if transform.keep_aspect {
            let max_dim = width.max(height) as f64;
            let cx = (width as f64 - 1.0) * 0.5;
            let cy = (height as f64 - 1.0) * 0.5;
            let half_span = (max_dim - 1.0).max(1.0) * 0.5;
            (cx + norm_x * half_span, cy + norm_y * half_span)
        } else {
            (
                (norm_x + 1.0) * 0.5 * (width as f64 - 1.0),
                (norm_y + 1.0) * 0.5 * (height as f64 - 1.0),
            )
        };
        let u = if transform.flip_x { width as f64 - 1.0 - u } else { u };
        let v = if transform.flip_y { height as f64 - 1.0 - v } else { v };
        if u < 0.0 || v < 0.0 || u > width as f64 - 1.0 || v > height as f64 - 1.0 {
            None
        } else {
            Some((u, v))
        }
    }

    fn paint_rgba_line(
        rgba: &mut [u8],
        width: usize,
        height: usize,
        start: (f64, f64),
        end: (f64, f64),
        radius: f64,
        dark: bool,
        erase: bool,
    ) {
        if width == 0 || height == 0 {
            return;
        }
        let radius = radius.max(0.35);
        let min_x = (start.0.min(end.0) - radius).floor().max(0.0) as usize;
        let max_x = (start.0.max(end.0) + radius).ceil().min(width as f64 - 1.0) as usize;
        let min_y = (start.1.min(end.1) - radius).floor().max(0.0) as usize;
        let max_y = (start.1.max(end.1) + radius).ceil().min(height as f64 - 1.0) as usize;
        let vx = end.0 - start.0;
        let vy = end.1 - start.1;
        let len_sq = vx * vx + vy * vy;
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let px = x as f64 + 0.5;
                let py = y as f64 + 0.5;
                let t = if len_sq > 1e-9 {
                    (((px - start.0) * vx + (py - start.1) * vy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = start.0 + vx * t;
                let cy = start.1 + vy * t;
                if (px - cx).powi(2) + (py - cy).powi(2) <= radius * radius {
                    let idx = (y * width + x) * 4;
                    let value = if dark { 0 } else { 255 };
                    rgba[idx] = value;
                    rgba[idx + 1] = value;
                    rgba[idx + 2] = value;
                    rgba[idx + 3] = if erase { 0 } else { 255 };
                }
            }
        }
    }

    fn paint_rgba_ring(
        rgba: &mut [u8],
        width: usize,
        height: usize,
        center: (f64, f64),
        radius: f64,
        thickness: f64,
        dark: bool,
    ) {
        let radius = radius.max(0.0);
        let thickness = thickness.max(0.35);
        for y in 0..height {
            for x in 0..width {
                let distance = ((x as f64 + 0.5 - center.0).powi(2) + (y as f64 + 0.5 - center.1).powi(2)).sqrt();
                if (distance - radius).abs() <= thickness {
                    let idx = (y * width + x) * 4;
                    let value = if dark { 0 } else { 255 };
                    rgba[idx] = value;
                    rgba[idx + 1] = value;
                    rgba[idx + 2] = value;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }

    fn paint_stroke(&mut self, start: (f64, f64), end: (f64, f64), ring: bool) {
        let Some(layer) = self.selected_layer_index().map(|idx| self.project.layers[idx].clone()) else {
            return;
        };
        let outer_r_mm = self.project.parameters.outer_radius_mm;
        let radius_mm = self.paint_radius_mm;
        let dark = self.paint_dark;
        let erase = matches!(self.paint_tool, PaintTool::Eraser);
        let Some(entry) = self.layer_cache.get_mut(&layer.image_path) else {
            return;
        };
        let (width, height) = (entry.rgba.1, entry.rgba.2);
        let scale = if layer.transform.scale > 0.001 { layer.transform.scale } else { 1.0 };
        let radius_px = radius_mm / (outer_r_mm * scale) * width.max(height) as f64 * 0.5;
        let Some(start_px) = Self::layer_pixel_from_disc(&layer, entry, start.0, start.1, outer_r_mm) else {
            return;
        };
        let Some(end_px) = Self::layer_pixel_from_disc(&layer, entry, end.0, end.1, outer_r_mm) else {
            return;
        };
        let rgba = Arc::make_mut(&mut entry.rgba);
        if ring {
            let radius = ((end_px.0 - start_px.0).powi(2) + (end_px.1 - start_px.1).powi(2)).sqrt();
            Self::paint_rgba_ring(&mut rgba.0, width, height, start_px, radius, radius_px, dark);
        } else {
            Self::paint_rgba_line(&mut rgba.0, width, height, start_px, end_px, radius_px, dark, erase);
        }
        entry.preview_tex = None;
        self.mark_preview_dirty();
    }

    pub fn handle_paint_input(
        &mut self,
        pointer_pos: egui::Pos2,
        disc_center: egui::Pos2,
        px_per_mm: f32,
        primary_pressed: bool,
        primary_down: bool,
    ) {
        if self.paint_tool == PaintTool::Off {
            return;
        }
        let local = (
            (pointer_pos.x - disc_center.x) as f64 / px_per_mm as f64,
            (pointer_pos.y - disc_center.y) as f64 / px_per_mm as f64,
        );
        match self.paint_tool {
            PaintTool::Brush | PaintTool::Eraser => {
                if primary_down {
                    if !self.paint_undo_started {
                        self.push_design_undo();
                        self.paint_undo_started = true;
                    }
                    let start = self.paint_last_point.unwrap_or(local);
                    self.paint_stroke(start, local, false);
                    self.paint_last_point = Some(local);
                } else {
                    self.paint_last_point = None;
                    self.paint_start = None;
                    self.paint_undo_started = false;
                }
            }
            PaintTool::Line | PaintTool::Ring => {
                if primary_pressed {
                    if !self.paint_undo_started {
                        self.push_design_undo();
                        self.paint_undo_started = true;
                    }
                    self.paint_start = Some(local);
                }
                if !primary_down {
                    if let Some(start) = self.paint_start.take() {
                        self.paint_stroke(start, local, self.paint_tool == PaintTool::Ring);
                    }
                    self.paint_undo_started = false;
                }
            }
            PaintTool::Off => {}
        }
    }

    fn clone_layer_with_new_id(&mut self, source: &ImageLayer) -> ImageLayer {
        let id = self.next_layer_id();
        let mut cloned = source.clone();
        cloned.id = id.clone();
        if cloned.text.is_some() {
            cloned.image_path = format!("text://{}", id);
        }
        cloned
    }

    pub fn duplicate_selected_layer(&mut self) {
        let Some(source) = self.selected_layer_index().map(|idx| self.project.layers[idx].clone()) else {
            return;
        };
        self.push_design_undo();
        let cloned = self.clone_layer_with_new_id(&source);
        self.selected_layer_id = Some(cloned.id.clone());
        self.project.layers.push(cloned);
        self.mark_preview_dirty();
    }

    pub fn mirror_selected_layer(&mut self, flip_x: bool) {
        let Some(source) = self.selected_layer_index().map(|idx| self.project.layers[idx].clone()) else {
            return;
        };
        self.push_design_undo();
        let mut cloned = self.clone_layer_with_new_id(&source);
        if flip_x {
            cloned.transform.flip_x = !cloned.transform.flip_x;
        } else {
            cloned.transform.flip_y = !cloned.transform.flip_y;
        }
        self.selected_layer_id = Some(cloned.id.clone());
        self.project.layers.push(cloned);
        self.mark_preview_dirty();
    }

    pub fn radial_copy_selected_layer(&mut self, count: usize) {
        let Some(source) = self.selected_layer_index().map(|idx| self.project.layers[idx].clone()) else {
            return;
        };
        let count = count.clamp(2, 64);
        self.push_design_undo();
        let step = 360.0 / count as f64;
        let mut selected = None;
        for index in 1..count {
            let mut cloned = self.clone_layer_with_new_id(&source);
            cloned.transform.rotation_deg = source.transform.rotation_deg + step * index as f64;
            selected = Some(cloned.id.clone());
            self.project.layers.push(cloned);
        }
        self.selected_layer_id = selected;
        self.mark_preview_dirty();
    }

    pub fn selected_layer_index(&self) -> Option<usize> {
        let sel = self.selected_layer_id.as_ref()?;
        self.project.layers.iter().position(|l| &l.id == sel)
    }

    pub fn remove_layer(&mut self, idx: usize) {
        if idx < self.project.layers.len() {
            self.push_design_undo();
            let removed = self.project.layers.remove(idx);
            if self.selected_layer_id.as_deref() == Some(&removed.id) {
                self.selected_layer_id = self
                    .project
                    .layers
                    .get(idx.min(self.project.layers.len().saturating_sub(1)))
                    .map(|l| l.id.clone());
            }
            self.mark_preview_dirty();
        }
    }

    pub fn move_layer_up(&mut self, idx: usize) {
        if idx + 1 < self.project.layers.len() {
            self.push_design_undo();
            self.project.layers.swap(idx, idx + 1);
            self.mark_preview_dirty();
        }
    }

    pub fn move_layer_down(&mut self, idx: usize) {
        if idx > 0 && idx < self.project.layers.len() {
            self.push_design_undo();
            self.project.layers.swap(idx, idx - 1);
            self.mark_preview_dirty();
        }
    }

    pub fn move_layer_to(&mut self, from_idx: usize, to_idx: usize) {
        if from_idx == to_idx
            || from_idx >= self.project.layers.len()
            || to_idx >= self.project.layers.len()
        {
            return;
        }
        self.push_design_undo();
        let moved = self.project.layers.remove(from_idx);
        self.selected_layer_id = Some(moved.id.clone());
        self.project.layers.insert(to_idx, moved);
        self.mark_preview_dirty();
    }

    pub fn promote_legacy_image_if_needed(&mut self) {
        if self.project.layers.is_empty() && !self.project.image_path.trim().is_empty() {
            let p = PathBuf::from(&self.project.image_path);
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(tr("Слой 1"))
                .to_string();
            let id = self.next_layer_id();
            self.project.layers.push(ImageLayer {
                id: id.clone(),
                name,
                image_path: self.project.image_path.clone(),
                text: None,
                visible: true,
                opacity: 1.0,
                transform: self.project.parameters.transform.clone(),
                brightness: 0.0,
                contrast: 1.0,
                dither_strength_override: None,
                dither_algorithm_override: None,
            });
            self.selected_layer_id = Some(id);
        }
    }

    pub fn sync_layer_textures(&mut self, ctx: &egui::Context) {
        let mut to_load = Vec::new();
        for layer in &self.project.layers {
            if !layer.image_path.is_empty() && !self.layer_cache.contains_key(&layer.image_path) {
                to_load.push(PathBuf::from(&layer.image_path));
            }
        }
        for p in to_load {
            if p.exists() {
                let _ = self.cache_image_path(&p);
            }
        }
        let to_render_text: Vec<usize> = self
            .project
            .layers
            .iter()
            .enumerate()
            .filter(|(_, layer)| layer.text.is_some() && !self.layer_cache.contains_key(&layer.image_path))
            .map(|(idx, _)| idx)
            .collect();
        for idx in to_render_text {
            self.refresh_text_layer(idx);
        }

        let mut desired_invert: HashMap<String, bool> = HashMap::new();
        for layer in &self.project.layers {
            desired_invert.insert(layer.image_path.clone(), layer.transform.invert_colors);
        }

        let background = self.palette().canvas_bg;
        let canvas_dark = (background.r() as u32 * 299
            + background.g() as u32 * 587
            + background.b() as u32 * 114)
            < 128_000;
        for (path_key, entry) in &mut self.layer_cache {
            let inv = *desired_invert.get(path_key).unwrap_or(&false);
            let light_text = entry.is_text && (canvas_dark != inv);
            if entry.preview_tex.is_some()
                && entry.invert_cached == inv
                && entry.light_text_cached == light_text
            {
                continue;
            }
            let (raw, w, h) = (&entry.rgba.0, entry.rgba.1, entry.rgba.2);
            let max_tex_side = 1440usize;
            let (tw, th, src_pixels): (usize, usize, Vec<u8>) = if w > max_tex_side || h > max_tex_side
            {
                let img = image::RgbaImage::from_raw(w as u32, h as u32, raw.clone())
                    .expect("valid rgba");
                let aspect = w as f64 / h.max(1) as f64;
                let (nw, nh) = if w >= h {
                    (max_tex_side, ((max_tex_side as f64 / aspect).round() as usize).max(1))
                } else {
                    (((max_tex_side as f64 * aspect).round() as usize).max(1), max_tex_side)
                };
                let resized = image::imageops::resize(
                    &img,
                    nw as u32,
                    nh as u32,
                    image::imageops::FilterType::Triangle,
                );
                (nw, nh, resized.into_raw())
            } else {
                (w, h, raw.clone())
            };

            let mut pixels = src_pixels;
            if entry.is_text {
                let value = if light_text { 255 } else { 0 };
                for px in pixels.chunks_exact_mut(4) {
                    px[0] = value;
                    px[1] = value;
                    px[2] = value;
                }
            } else if inv {
                for px in pixels.chunks_exact_mut(4) {
                    px[0] = 255 - px[0];
                    px[1] = 255 - px[1];
                    px[2] = 255 - px[2];
                }
            }
            let color_img = ColorImage::from_rgba_unmultiplied([tw, th], &pixels);
            entry.preview_tex = Some(ctx.load_texture(
                format!("layer_gpu_{}", path_key),
                color_img,
                TextureOptions::LINEAR,
            ));
            entry.invert_cached = inv;
            entry.light_text_cached = light_text;
        }
    }

    pub fn build_layer_draw_items<'a>(
        layers: &'a [ImageLayer],
        layer_cache: &'a HashMap<String, LayerCacheEntry>,
    ) -> Vec<LayerDrawItem<'a>> {
        layers
            .iter()
            .map(|layer| {
                if let Some(entry) = layer_cache.get(&layer.image_path) {
                    LayerDrawItem {
                        tex: entry.preview_tex.as_ref(),
                        img_size: (entry.rgba.1, entry.rgba.2),
                        frame_bounds: entry.content_bounds,
                        layer,
                    }
                } else {
                    LayerDrawItem {
                        tex: None,
                        img_size: (1, 1),
                        frame_bounds: None,
                        layer,
                    }
                }
            })
            .collect()
    }

    pub fn pump_design_preview(&mut self, ctx: &egui::Context) {
        while let Ok(out) = self.preview_rx.try_recv() {
            if out.seq >= self.preview_seq {
                self.preview_rendering = false;
            }
            if let Some(err) = out.error {
                let pal = self.palette();
                self.notify(crate::tf!("Превью: {}","Preview: {}", err), pal.warning);
                continue;
            }
            if out.seq >= self.preview_seq.saturating_sub(1) && !out.rgba.is_empty() {
                let color_img = ColorImage::from_rgba_unmultiplied([out.dim, out.dim], &out.rgba);
                self.design_tex = Some(ctx.load_texture(
                    "design_prerender",
                    color_img,
                    TextureOptions::LINEAR,
                ));
                self.design_tex_dim = out.dim;
            }
        }

        let interacting = self.design_canvas.is_interacting;
        if self.was_transform_interacting && !interacting {
            self.mark_preview_dirty();
        }
        self.was_transform_interacting = interacting;

        if !self.preview_dirty {
            return;
        }
        let debounce = if interacting {
            Duration::from_millis(160)
        } else {
            Duration::from_millis(35)
        };
        if self.last_preview_edit.elapsed() < debounce {
            ctx.request_repaint_after(Duration::from_millis(25));
            return;
        }

        self.preview_dirty = false;
        self.preview_seq += 1;
        self.preview_rendering = true;
        let dim = if interacting { 340 } else { 520 };
        let layers_payload: Vec<(ImageLayer, Arc<(Vec<u8>, usize, usize)>)> = self
            .project
            .layers
            .iter()
            .filter_map(|layer| {
                self.layer_cache
                    .get(&layer.image_path)
                    .map(|e| (layer.clone(), e.rgba.clone()))
            })
            .collect();

        let job = PreviewJob {
            seq: self.preview_seq,
            layers: layers_payload,
            params: self.project.parameters.clone(),
            dim,
            mode: self.view_mode,
            show_guides: self.settings.show_guides,
        };
        let (lock, cvar) = &*self.preview_slot;
        if let Ok(mut guard) = lock.lock() {
            *guard = Some(job);
            cvar.notify_one();
        }
    }

    pub fn open_project_file(&mut self, path: &Path) {
        let pal = self.palette();
        match ProjectDocument::load(path) {
            Ok(doc) => {
                self.project = doc;
                self.project_path = Some(path.to_path_buf());
                self.layer_cache.clear();
                self.design_undo.clear();
                self.design_redo.clear();
                self.promote_legacy_image_if_needed();
                self.selected_layer_id = self.project.layers.first().map(|l| l.id.clone());
                let _ = self
                    .recents
                    .add(path, &self.project.name, self.project.parameters.family);
                if !self.project.output_path.is_empty() {
                    self.burn_file_path = self.project.output_path.clone();
                }
                if let Some(p) = self.preset_store.by_id(&self.project.preset_id).cloned() {
                    self.apply_preset_burn_hints(&p);
                }
                self.has_active_project = true;
                self.mark_preview_dirty();
                self.mode = WorkspaceMode::Project(ProjectStage::Design);
                self.notify(tr("Проект загружен"), pal.success);
            }
            Err(e) => self.notify(crate::tf!("Ошибка открытия проекта: {}","Could not open project: {}", e), pal.danger),
        }
    }

    pub fn save_project_file(&mut self, path: &Path) {
        let pal = self.palette();
        match self.project.save(path) {
            Ok(()) => {
                self.project_path = Some(path.to_path_buf());
                let _ = self
                    .recents
                    .add(path, &self.project.name, self.project.parameters.family);
                self.notify(tr("Проект сохранён"), pal.success);
            }
            Err(e) => self.notify(crate::tf!("Ошибка сохранения проекта: {}","Could not save project: {}", e), pal.danger),
        }
    }

    // -------------------------------------------------------------------------
    // Calibration Wizard Helpers (Perspective on Demand + Flexible Fine + CV Auto)
    // -------------------------------------------------------------------------

    pub fn refresh_calibration_target_preview(&mut self, ctx: &egui::Context) {
        if !self.calib_target_dirty {
            return;
        }
        self.calib_target_dirty = false;
        self.calib_readback_stats =
            compute_calibration_readback_stats(self.calib_session.pattern, &self.calib_gen_params);
        let dim = 420;
        if let Ok(rgba) = render_calibration_preview(
            self.calib_session.pattern,
            &self.calib_gen_params,
            dim,
            false,
        ) {
            let img = ColorImage::from_rgba_unmultiplied([dim, dim], &rgba);
            self.calib_target_tex = Some(ctx.load_texture(
                "calib_target_preview",
                img,
                TextureOptions::LINEAR,
            ));
        }
    }

    pub fn load_calibration_photo(&mut self, ctx: &egui::Context, path: &Path) {
        let pal = self.palette();
        match image::open(path) {
            Ok(img) => {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                // egui textures are capped (2048 px in software contexts): downscale the
                // display texture only; full-resolution raw is kept for rectification math.
                let max_side = 2048u32;
                let color_img = if w.max(h) > max_side {
                    let scale = max_side as f64 / w.max(h) as f64;
                    let tw = ((w as f64 * scale).round() as u32).max(1);
                    let th = ((h as f64 * scale).round() as u32).max(1);
                    let resized =
                        image::imageops::resize(&rgba, tw, th, image::imageops::FilterType::Triangle);
                    ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &resized)
                } else {
                    ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba)
                };
                let raw = rgba.into_raw();
                self.calib_photo_size = (w as usize, h as usize);
                self.calib_photo_tex = Some(ctx.load_texture(
                    "calib_photo_tex",
                    color_img,
                    TextureOptions::LINEAR,
                ));
                self.calib_photo_rgba = Some((raw, w as usize, h as usize));
                self.calib_session.photo_path = path.to_string_lossy().to_string();
                self.calib_photo_canvas = PhotoCanvasState::default();
                if self.calib_session.outer_points.is_empty()
                    && self.calib_session.hole_points.is_empty()
                {
                    let (outer, hole) = suggest_photo_contours(w as usize, h as usize, 6);
                    self.calib_session.outer_points = outer;
                    self.calib_session.hole_points = hole;
                }
                self.calib_show_photo_circles = false;
                self.calib_outer_fit = None;
                self.calib_hole_fit = None;
                self.calib_rectified_tex = None;
                self.calib_rect_rgba = None;
                self.calib_session.fine_ring_radii_mm.clear();
                self.calib_fine_predicted_rings.clear();
                self.calib_status = crate::tf!("Фото {}×{}: расставьте точки по краю и отверстию, затем нажмите «Рассчитать контуры».","Photo {}×{}: place points on the edge and center hole, then click “Calculate outlines”.",
                    w, h
                );
                self.notify(crate::tf!("Фото {}×{} загружено","Photo {}×{} loaded", w, h), pal.success);
            }
            Err(e) => self.notify(crate::tf!("Ошибка фото: {}","Photo error: {}", e), pal.danger),
        }
    }

    pub fn auto_suggest_photo_contours(&mut self) {
        let (w, h) = self.calib_photo_size;
        if w > 0 && h > 0 {
            self.push_calib_undo();
            let (outer, hole) = suggest_photo_contours(w, h, 6);
            self.calib_session.outer_points = outer;
            self.calib_session.hole_points = hole;
            self.calib_show_photo_circles = false;
        }
    }

    pub fn run_cv_auto_contours(&mut self) {
        let pal = self.palette();
        let Some((ref raw, w, h)) = self.calib_photo_rgba else {
            self.notify(tr("Сначала загрузите фото диска"), pal.warning);
            return;
        };
        match auto_detect_disc_contours(
            raw,
            w,
            h,
            self.calib_session.physical_outer_mm,
            self.calib_session.physical_hole_mm,
        ) {
            Ok((outer, hole)) => {
                self.push_calib_undo();
                self.calib_session.outer_points = outer;
                self.calib_session.hole_points = hole;
                self.recompute_calibration_circles();
                self.calib_show_photo_circles = true;
                self.notify(tr("Контуры диска определены (CV)"), pal.success);
            }
            Err(e) => self.notify(e.to_string(), pal.danger),
        }
    }

    pub fn recompute_calibration_circles(&mut self) {
        self.calib_outer_fit = fit_circle_pratt(&self.calib_session.outer_points).ok();
        self.calib_hole_fit = fit_circle_pratt(&self.calib_session.hole_points).ok();
        self.calib_show_photo_circles = self.calib_outer_fit.is_some() || self.calib_hole_fit.is_some();
    }

    pub fn rectify_calibration_photo(&mut self, ctx: &egui::Context) {
        let pal = self.palette();
        if self.calib_photo_rgba.is_none() {
            self.notify(tr("Сначала выберите фотографию диска"), pal.warning);
            return;
        }
        self.recompute_calibration_circles();
        let Some((ref src_raw, w, h)) = self.calib_photo_rgba else {
            return;
        };
        match rectify_disc_photo(
            &self.calib_session.outer_points,
            &self.calib_session.hole_points,
            self.calib_session.physical_outer_mm,
            self.calib_session.physical_hole_mm,
        ) {
            Ok(rect) => {
                let canvas_r = (self.calib_session.physical_outer_mm + 3.0).max(44.0);
                let out_dim = 720usize;
                match rect.rectify_rgba(src_raw, w, h, canvas_r, out_dim) {
                    Ok(rect_rgba) => {
                        let color_img =
                            ColorImage::from_rgba_unmultiplied([out_dim, out_dim], &rect_rgba);
                        self.calib_rectified_tex = Some(ctx.load_texture(
                            "calib_rectified_tex",
                            color_img,
                            TextureOptions::LINEAR,
                        ));
                        self.calib_rect_rgba = Some((rect_rgba, out_dim));
                        self.calib_rectified_radius_mm = canvas_r;
                        self.calib_rect = Some(rect);
                        self.calib_rect_canvas = PhotoCanvasState::default();
                        self.calib_show_predicted = false;
                        self.mode = WorkspaceMode::CalibrationWizard(CalibStage::PatternTrace);
                        self.calib_status = tr("Перспектива выровнена. Разметьте точки мишени.").into();
                        self.notify(tr("Перспектива диска выровнена"), pal.success);
                    }
                    Err(e) => self.notify(e.to_string(), pal.danger),
                }
            }
            Err(e) => {
                self.calib_status = crate::tf!("Недостаточно точек контура: {}","Not enough outline points: {}", e);
                self.notify(e.to_string(), pal.warning);
            }
        }
    }

    pub fn align_calibration_points_to_ray(&mut self) {
        if self.calib_session.band_edges.is_empty() {
            return;
        }
        self.push_calib_undo();
        let anchor = self
            .calib_ray_angle_deg
            .unwrap_or_else(|| {
                let b = &self.calib_session.band_edges[0];
                b.y_mm.atan2(b.x_mm).to_degrees()
            })
            .to_radians();
        let dir = (anchor.cos(), anchor.sin());
        for pt in &mut self.calib_session.band_edges {
            let r = pt.radius_mm();
            pt.x_mm = r * dir.0;
            pt.y_mm = r * dir.1;
        }
        self.calib_ray_angle_deg = Some(anchor.to_degrees());
    }

    pub fn sync_curve_segments_to_session(&mut self) {
        self.calib_session.curve_segments = match self.calib_session.pattern {
            CalibrationPattern::Boundary => self.calib_boundary_segments.clone(),
            CalibrationPattern::Fine => self.calib_fine_arms.clone(),
            CalibrationPattern::Coarse => Vec::new(),
        };
    }

    pub fn run_cv_auto_trace(&mut self) {
        let pal = self.palette();
        let Some((ref rect_rgba, dim)) = self.calib_rect_rgba else {
            self.notify(tr("Сначала выровняйте перспективу диска (Шаг 2)"), pal.warning);
            return;
        };
        let pattern = self.calib_session.pattern;
        match auto_trace_pattern_curves(
            rect_rgba,
            dim,
            self.calib_rectified_radius_mm,
            &self.calib_params,
            pattern,
        ) {
            Ok(res) => {
                self.push_calib_undo();
                match pattern {
                    CalibrationPattern::Coarse => {
                        self.calib_session.band_edges = res
                            .band_points_mm
                            .iter()
                            .enumerate()
                            .map(|(i, &(x, y))| BandEdgePoint { edge: i, x_mm: x, y_mm: y })
                            .collect();
                        self.calib_active_band_edge = 0;
                        self.calib_ray_angle_deg = self
                            .calib_session
                            .band_edges
                            .first()
                            .map(|b| b.y_mm.atan2(b.x_mm).to_degrees());
                    }
                    CalibrationPattern::Boundary => {
                        self.calib_boundary_segments = res.curve_segments;
                        self.calib_active_boundary_seg = 0;
                        self.calib_show_predicted = false;
                    }
                    CalibrationPattern::Fine => {
                        self.calib_fine_arms = res.curve_segments;
                        self.calib_session.fine_ring_radii_mm = res.ring_radii_mm;
                        self.calib_active_fine_arm = 0;
                        self.calib_show_predicted = false;
                    }
                }
                let note = if crate::i18n::language() == crate::i18n::Language::English {
                    tr("Автоматическая разметка завершена").into()
                } else {
                    res.note
                };
                self.calib_status = note.clone();
                self.notify(note, pal.success);
            }
            Err(e) => self.notify(e.to_string(), pal.danger),
        }
    }

    /// Applies solved calibration parameters (`R_in`, `R_out`, `c1..c3`, sectors) to the next target generator.
    pub fn apply_calib_params_to_target(&mut self) {
        let pal = self.palette();
        // A regenerated target invalidates downstream measurements, but the current stage
        // stays marked as solved for the RMS summary and for the wizard's back-navigation.
        match self.calib_session.pattern {
            CalibrationPattern::Coarse => {
                self.calib_session.boundary_rms_mm = None;
                self.calib_session.fine_rms_mm = None;
            }
            CalibrationPattern::Boundary => self.calib_session.fine_rms_mm = None,
            CalibrationPattern::Fine => {}
        }
        self.calib_gen_params.inner_radius_mm = self.calib_params.inner_radius_mm;
        self.calib_gen_params.outer_radius_mm = self.calib_params.outer_radius_mm;
        self.calib_gen_params.pitch_linear = self.calib_params.pitch_linear;
        self.calib_gen_params.pitch_quadratic = self.calib_params.pitch_quadratic;
        self.calib_gen_params.pitch_cubic = self.calib_params.pitch_cubic;
        self.calib_gen_params.total_sectors = self.calib_params.total_sectors;
        self.calib_gen_params.usable_sectors = self.calib_params.usable_sectors;
        self.calib_last_fit = None;
        self.calib_nominal_fine_rings = fine_ring_radii_mm(&self.calib_gen_params);
        self.calib_readback_stats =
            compute_calibration_readback_stats(self.calib_session.pattern, &self.calib_gen_params);
        self.calib_show_predicted = false;
        self.calib_target_dirty = true;
        self.notify(
            crate::tf!("Параметры R_in={:.4}, R_out={:.4} мм (и шаг c1..c3) применены для следующей мишени","Parameters R_in={:.4}, R_out={:.4} mm and pitch c1..c3 applied to the next target",
                self.calib_gen_params.inner_radius_mm, self.calib_gen_params.outer_radius_mm
            ),
            pal.success,
        );
    }

    fn invalidate_current_calibration_stage(&mut self) {
        match self.calib_session.pattern {
            CalibrationPattern::Coarse => self.calib_session.coarse_rms_mm = None,
            CalibrationPattern::Boundary => self.calib_session.boundary_rms_mm = None,
            CalibrationPattern::Fine => self.calib_session.fine_rms_mm = None,
        }
    }

    pub fn solve_calibration_stage(&mut self) {
        let pal = self.palette();
        self.sync_curve_segments_to_session();
        // A previous successful solve belongs to the previous measurements. Invalidate this
        // stage before recomputing so an error or an ambiguous fit cannot leave a stale
        // "apply and continue" unlock behind.
        self.invalidate_current_calibration_stage();
        let _ = self
            .calib_session
            .save(&CalibrationSession::autosave_path());

        match self.calib_session.pattern {
            CalibrationPattern::Coarse => {
                if self.calib_session.band_edges.len() < 4 {
                    self.notify(
                        tr("Отметьте минимум 4 края B1..B6 (обязательно оба края полос B1 и B3)"),
                        pal.warning,
                    );
                    return;
                }
                let edges: Vec<(usize, f64)> = self
                    .calib_session
                    .band_edges
                    .iter()
                    .map(|b| (b.edge, b.radius_mm()))
                    .collect();
                let mut radii: Vec<f64> = edges.iter().map(|&(_, rv)| rv).collect();
                radii.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                match solve_radii_from_coarse_bands(&edges, &self.calib_gen_params) {
                    Ok(res) => {
                        let sweep_res = if radii.len() >= 6 {
                            if let Some((ref rect_rgba, rect_dim)) = self.calib_rect_rgba {
                                if rect_dim >= 64 {
                                    read_coarse_angle_sweep(
                                        rect_rgba,
                                        rect_dim,
                                        self.calib_rectified_radius_mm,
                                        &self.calib_gen_params,
                                        &radii,
                                        self.calib_ray_angle_deg,
                                    )
                                    .ok()
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        };

                        if let Some(sweep) = sweep_res {
                            self.calib_params.inner_radius_mm = sweep.inner_radius_mm;
                            self.calib_params.outer_radius_mm = sweep.outer_radius_mm;
                            self.calib_session.coarse_rms_mm = Some(sweep.rms_error_mm);
                            self.calib_session.rms_mm = sweep.rms_error_mm;
                            self.calib_last_fit = None;
                            self.calib_status = crate::tf!("Coarse + AngleSweep: R_in={:.4} мм, R_out={:.4} мм (секторов: {}, разброс {:.3} мм, дрейф [{:.2}°, {:.2}°, {:.2}°])","Coarse + AngleSweep: R_in={:.4} mm, R_out={:.4} mm (sectors: {}, spread {:.3} mm, drift [{:.2}°, {:.2}°, {:.2}°])",
                                sweep.inner_radius_mm,
                                sweep.outer_radius_mm,
                                sweep.sector_readings,
                                sweep.rms_error_mm,
                                sweep.degrees_per_turn_offset[0],
                                sweep.degrees_per_turn_offset[1],
                                sweep.degrees_per_turn_offset[2],
                            );
                            self.notify(tr("Coarse + AngleSweep радиусы точно вычислены"), pal.success);
                        } else {
                            self.calib_params.inner_radius_mm = res.inner_radius_mm;
                            self.calib_params.outer_radius_mm = res.outer_radius_mm;
                            self.calib_session.coarse_rms_mm = Some(res.rms_error_mm);
                            self.calib_session.rms_mm = res.rms_error_mm;
                            self.calib_last_fit = None;
                            self.calib_status = crate::tf!("Coarse по краям B1..B6: R_in={:.4} мм, R_out={:.4} мм (RMS={:.4} мм)","Coarse from B1..B6 edges: R_in={:.4} mm, R_out={:.4} mm (RMS={:.4} mm)",
                                res.inner_radius_mm, res.outer_radius_mm, res.rms_error_mm
                            );
                            self.notify(tr("Coarse-радиусы по краям вычислены"), pal.success);
                        }
                    }
                    Err(e) => self.notify(e.to_string(), pal.danger),
                }
            }
            CalibrationPattern::Boundary => {
                // Core (like C# MinimumPointsPerSegment) requires >= 3 distinct points per segment.
                let segs: Vec<CurveTraceSegment> = self
                    .calib_boundary_segments
                    .iter()
                    .filter(|s| s.points_mm.len() >= 3)
                    .cloned()
                    .collect();
                if segs.is_empty() {
                    self.notify(tr("Постройте хотя бы одну кривую (мин. 3 точки на фрагмент)"), pal.warning);
                    return;
                }
                // C# CalibrationBoundaryFitter parity: the small winding search box requires Coarse.
                if self.calib_session.coarse_rms_mm.is_none() {
                    self.notify(
                        tr("Для Boundary сначала выполните Coarse — поиск витков ограничен окном ±0.01 мм"),
                        pal.warning,
                    );
                    return;
                }
                let prior = self.calib_params.clone();
                // C# CalibrationViewModel parity: WavyBoundary default search box is ±0.01 mm
                // (0.05 is only the hard cap; wider boxes trip the winding-linearization guard
                // on full-capacity DVDs and hard-fail the stage).
                match fit_boundary_curves_with_prior(&segs, &self.calib_gen_params, Some(&prior), 0.01) {
                    Ok(fit) => {
                        self.calib_last_rotation_rad = fit.rotation_rad;
                        self.calib_predicted_curves = predict_calibration_curves(
                            &self.calib_gen_params,
                            &fit.updated_params,
                            CalibrationPattern::Boundary,
                            fit.rotation_rad,
                        );
                        self.calib_show_predicted = true;
                        // C# parity: warnings mean the winding is unconfirmed — the result is
                        // diagnostic only and must not be applied or unlock the Fine prior.
                        if fit.succeeded {
                            let mut merged = self.calib_params.clone();
                            merged.inner_radius_mm = fit.updated_params.inner_radius_mm;
                            merged.outer_radius_mm = fit.updated_params.outer_radius_mm;
                            self.calib_params = merged;
                            self.calib_session.boundary_rms_mm = Some(fit.rms_error_mm);
                            self.calib_session.rms_mm = fit.rms_error_mm;
                        }
                        let warn_suffix = if fit.warnings.is_empty() {
                            String::new()
                        } else {
                            crate::tf!(" | Предупреждение: {}"," | Warning: {}", fit.warnings.join("; "))
                        };
                        self.calib_status = crate::tf!("Boundary: R_in={:.5}, R_out={:.5} мм, угол={:.2}°, RMS={:.4} мм{}{}","Boundary: R_in={:.5}, R_out={:.5} mm, angle={:.2}°, RMS={:.4} mm{}{}",
                            fit.updated_params.inner_radius_mm,
                            fit.updated_params.outer_radius_mm,
                            fit.rotation_rad.to_degrees(),
                            fit.rms_error_mm,
                            if fit.succeeded { "" } else { tr(" [НЕ ПРИМЕНЕНО]") },
                            warn_suffix,
                        );
                        let succeeded = fit.succeeded;
                        self.calib_last_fit = Some(fit);
                        if succeeded {
                            self.notify(tr("Волновая граница откалибрована"), pal.success);
                        } else {
                            self.notify(
                                tr("Boundary: витки не подтверждены — результат НЕ применён. Проверьте предупреждения в статусе."),
                                pal.warning,
                            );
                        }
                    }
                    Err(e) => self.notify(e.to_string(), pal.danger),
                }
            }
            CalibrationPattern::Fine => {
                let valid_segs: Vec<CurveTraceSegment> = self
                    .calib_fine_arms
                    .iter()
                    .filter(|a| a.points_mm.len() >= 2)
                    .cloned()
                    .collect();
                if valid_segs.is_empty() && self.calib_session.fine_ring_radii_mm.len() < 4 {
                    self.notify(tr("Отметьте минимум одну кривую (>= 2 точек) или выполните Авто-разметку"), pal.warning);
                    return;
                }
                let prior = self.calib_params.clone();
                let (prior_opt, range) = if self.calib_session.boundary_rms_mm.is_some() {
                    (Some(&prior), 0.05)
                } else if self.calib_session.coarse_rms_mm.is_some() {
                    (Some(&prior), 0.15)
                } else {
                    (None, 0.60)
                };
                match fit_fine_curves_and_rings_with_prior(
                    &valid_segs,
                    &self.calib_session.fine_ring_radii_mm,
                    &self.calib_gen_params,
                    prior_opt,
                    range,
                    self.calib_fit_cubic,
                ) {
                    Ok(fit) => {
                        if fit.succeeded {
                            self.calib_params = fit.updated_params.clone();
                        }
                        self.calib_last_rotation_rad = fit.rotation_rad;
                        self.calib_predicted_curves = predict_calibration_curves(
                            &self.calib_gen_params,
                            &fit.updated_params,
                            CalibrationPattern::Fine,
                            fit.rotation_rad,
                        );
                        self.calib_fine_predicted_rings = predict_fine_ring_radii(
                            &self.calib_gen_params,
                            &fit.updated_params,
                        );
                        self.calib_show_predicted = true;
                        if fit.succeeded {
                            self.calib_session.fine_rms_mm = Some(fit.rms_error_mm);
                            self.calib_session.rms_mm = fit.rms_error_mm;
                        }
                        let warn_suffix = if fit.warnings.is_empty() {
                            String::new()
                        } else {
                            crate::tf!(" | Предупреждение: {}"," | Warning: {}", fit.warnings.join("; "))
                        };
                        self.calib_status = crate::tf!("Fine: R_in={:.5}, c1={:.6}, c2={:.6}, c3={:.6}, RMS={:.4} мм{}{}","Fine: R_in={:.5}, c1={:.6}, c2={:.6}, c3={:.6}, RMS={:.4} mm{}{}",
                            fit.updated_params.inner_radius_mm,
                            fit.updated_params.pitch_linear,
                            fit.updated_params.pitch_quadratic,
                            fit.updated_params.pitch_cubic,
                            fit.rms_error_mm,
                            if fit.succeeded { "" } else { tr(" [НЕ ПРИМЕНЕНО]") },
                            warn_suffix,
                        );
                        let has_warnings = !fit.warnings.is_empty();
                        let succeeded = fit.succeeded;
                        self.calib_last_fit = Some(fit);
                        if !succeeded {
                            self.notify(
                                tr("Fine: витки не подтверждены — результат НЕ применён. Проверьте предупреждения в статусе."),
                                pal.warning,
                            );
                        } else if has_warnings {
                            self.notify(tr("Точный расчёт выполнен (есть предупреждения — проверьте статус)"), pal.warning);
                        } else {
                            self.notify(tr("Точный шаг c1..c3 откалиброван"), pal.success);
                        }
                    }
                    Err(e) => self.notify(e.to_string(), pal.danger),
                }
            }
        }
        let stage_succeeded = match self.calib_session.pattern {
            CalibrationPattern::Coarse => self.calib_session.coarse_rms_mm.is_some(),
            CalibrationPattern::Boundary => self.calib_session.boundary_rms_mm.is_some(),
            CalibrationPattern::Fine => self.calib_session.fine_rms_mm.is_some(),
        };
        if stage_succeeded {
            self.calib_session.accept_parameters(self.calib_params.clone());
        }
        let _ = self
            .calib_session
            .save(&CalibrationSession::autosave_path());
    }

    pub fn load_calibration_session_file(&mut self, ctx: &egui::Context, path: &Path) {
        let pal = self.palette();
        match CalibrationSession::load(path) {
            Ok(sess) => {
                let photo = PathBuf::from(&sess.photo_path);
                let restored_accepted = sess.accepted_parameters().is_some();
                self.calib_session = sess;
                self.calib_gen_params = self.calib_session.parameters.clone();
                self.calib_params = self
                    .calib_session
                    .accepted_parameters()
                    .cloned()
                    .unwrap_or_else(|| self.calib_gen_params.clone());
                self.calib_nominal_fine_rings = fine_ring_radii_mm(&self.calib_gen_params);
                self.calib_target_dirty = true;
                self.calib_snap_ray = self.calib_session.pattern == CalibrationPattern::Coarse;
                if photo.exists() {
                    let kept_outer = self.calib_session.outer_points.clone();
                    let kept_hole = self.calib_session.hole_points.clone();
                    let kept_rings = self.calib_session.fine_ring_radii_mm.clone();
                    self.load_calibration_photo(ctx, &photo);
                    if !kept_outer.is_empty() {
                        self.calib_session.outer_points = kept_outer;
                    }
                    if !kept_hole.is_empty() {
                        self.calib_session.hole_points = kept_hole;
                    }
                    if !kept_rings.is_empty() {
                        self.calib_session.fine_ring_radii_mm = kept_rings;
                    }
                }
                self.calib_boundary_segments.clear();
                self.calib_fine_arms.clear();
                for seg in &self.calib_session.curve_segments {
                    if self.calib_session.pattern == CalibrationPattern::Fine {
                        self.calib_fine_arms.push(seg.clone());
                    } else {
                        self.calib_boundary_segments.push(seg.clone());
                    }
                }
                if self.calib_boundary_segments.is_empty() {
                    self.calib_boundary_segments.push(CurveTraceSegment {
                        id: 0,
                        points_mm: Vec::new(),
                    });
                }
                if self.calib_fine_arms.is_empty() {
                    for id in 0..4 {
                        self.calib_fine_arms.push(CurveTraceSegment {
                            id,
                            points_mm: Vec::new(),
                        });
                    }
                }
                self.calib_show_photo_circles = false;
                self.calib_show_predicted = false;
                self.has_active_calibration = true;
                self.notify(
                    if restored_accepted {
                        tr("Сессия и рассчитанные параметры калибровки загружены")
                    } else {
                        tr("Сессия калибровки загружена")
                    },
                    pal.success,
                );
            }
            Err(e) => self.notify(e.to_string(), pal.danger),
        }
    }

    pub fn save_calibration_session_file(&mut self, path: &Path) {
        let pal = self.palette();
        self.sync_curve_segments_to_session();
        self.calib_session.parameters = self.calib_gen_params.clone();
        match self.calib_session.save(path) {
            Ok(()) => self.notify(tr("Сессия калибровки сохранена"), pal.success),
            Err(e) => self.notify(e.to_string(), pal.danger),
        }
    }

    pub fn save_calibration_as_preset(&mut self) -> Option<String> {
        let pal = self.palette();
        let base_name = if self.new_preset_name.trim().is_empty() {
            timestamped_name(&crate::tf!("Пресет {}","Preset {}", self.calib_params.family.label()))
        } else {
            self.new_preset_name.trim().to_string()
        };
        let name = unique_display_name(
            &base_name,
            self.preset_store.all().iter().map(|p| p.name.clone()),
        );
        self.new_preset_name = name.clone();
        let id = self.preset_store.unique_id_for_name(&name);
        let desc = if self.new_preset_desc.trim().is_empty() {
            crate::tf!("R={:.3}..{:.3} мм | c1={:.6}, c2={:.6}, c3={:.6} | {:.1}x","R={:.3}..{:.3} mm | c1={:.6}, c2={:.6}, c3={:.6} | {:.1}x",
                self.calib_params.inner_radius_mm,
                self.calib_params.outer_radius_mm,
                self.calib_params.pitch_linear,
                self.calib_params.pitch_quadratic,
                self.calib_params.pitch_cubic,
                self.calib_burn_speed,
            )
        } else {
            self.new_preset_desc.trim().to_string()
        };
        let mut preset = DiscPreset::from_params(id.clone(), &name, desc, &self.calib_params);
        preset.calibrated_speed = Some(self.calib_burn_speed);
        preset.preferred_burn_tool = Some(match self.burn_tool {
            BurnTool::Auto => "auto".into(),
            BurnTool::Growisofs => "growisofs".into(),
            BurnTool::Cdrskin => "cdrskin".into(),
            BurnTool::Xorriso => "xorriso".into(),
        });
        preset.burn_fifo_mb = Some(self.burn_fifo_mb);
        preset.pass_speed_flag = Some(!matches!(
            self.burn_speed_policy,
            SpeedPolicy::DriveNativeNoFlag
        ));
        if let Some(ref media) = self.media_info {
            if let Some(ref mid) = media.media_id {
                preset.media_id_hints.push(mid.clone());
            }
        }
        match self.preset_store.save_user_preset(preset) {
            Ok(()) => {
                // Keep target generation parameters in sync with the saved calibration preset
                self.calib_gen_params.inner_radius_mm = self.calib_params.inner_radius_mm;
                self.calib_gen_params.outer_radius_mm = self.calib_params.outer_radius_mm;
                self.calib_gen_params.pitch_linear = self.calib_params.pitch_linear;
                self.calib_gen_params.pitch_quadratic = self.calib_params.pitch_quadratic;
                self.calib_gen_params.pitch_cubic = self.calib_params.pitch_cubic;
                self.calib_nominal_fine_rings = fine_ring_radii_mm(&self.calib_gen_params);
                self.calib_readback_stats = compute_calibration_readback_stats(
                    self.calib_session.pattern,
                    &self.calib_gen_params,
                );
                self.calib_target_dirty = true;
                self.last_saved_preset_id = Some(id.clone());
                self.launcher_family = self.calib_params.family;
                self.launcher_preset_id = id.clone();
                self.notify(crate::tf!("Пресет «{}» сохранён","Preset “{}” saved", name), pal.success);
                Some(id)
            }
            Err(e) => {
                self.notify(e.to_string(), pal.danger);
                None
            }
        }
    }

    // -------------------------------------------------------------------------
    // Generation, Readback, Burn & Speed Diagnostics
    // -------------------------------------------------------------------------

    pub fn start_generation(&mut self, out_path: PathBuf, is_calibration: bool) {
        let pal = self.palette();
        if self.active_job.is_some() {
            self.notify(tr("Дождитесь завершения текущей задачи"), pal.warning);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(cancel.clone());
        self.active_job = Some(ActiveJob::Generating);
        self.gen_percent = 0.0;
        self.gen_status = tr("Запуск генерации...").into();
        logging::log_info("gen", &format!("Start generation -> {}", out_path.display()));

        let mut params = if is_calibration {
            self.calib_gen_params.clone()
        } else {
            self.project.parameters.clone()
        };
        if self.max_test_sectors > 0 {
            params.usable_sectors = self.max_test_sectors.min(params.total_sectors);
        }
        let data_dir = if !is_calibration && !self.project.data_directory.trim().is_empty() {
            Some(PathBuf::from(self.project.data_directory.trim()))
        } else {
            None
        };
        let opts = GenerationOptions {
            max_sectors: if self.max_test_sectors > 0 {
                Some(self.max_test_sectors)
            } else {
                None
            },
            data_directory: data_dir,
            volume_label: self.project.volume_label.clone(),
            files_at_outer_ring: self.project.files_at_outer_ring,
            ..Default::default()
        };

        let layers_payload: Vec<(ImageLayer, Arc<(Vec<u8>, usize, usize)>)> = if !is_calibration {
            self.project
                .layers
                .iter()
                .filter_map(|layer| {
                    self.layer_cache
                        .get(&layer.image_path)
                        .map(|e| (layer.clone(), e.rgba.clone()))
                })
                .collect()
        } else {
            Vec::new()
        };

        let pattern = self.calib_session.pattern;
        let write_cue = self.project.write_cue;
        let interleave = self.project.cd_interleave;
        let tx = self.tx.clone();
        let out_str = out_path.to_string_lossy().to_string();

        if is_calibration {
            self.calib_session.parameters = params.clone();
            self.sync_curve_segments_to_session();
            let sess_path = out_path.with_extension("calib.json");
            let _ = self.calib_session.save(&sess_path);
        } else {
            self.project.output_path = out_str.clone();
        }
        self.burn_file_path = if params.family == DiscFamily::Cd && write_cue {
            out_path.with_extension("cue").to_string_lossy().to_string()
        } else {
            out_str.clone()
        };
        self.readback_path = out_str;

        thread::spawn(move || {
            let loaded: Vec<LoadedLayer<'_>> = layers_payload
                .iter()
                .map(|(spec, arc)| LoadedLayer {
                    spec,
                    rgba: arc.0.as_slice(),
                    width: arc.1,
                    height: arc.2,
                })
                .collect();

            let mut last_sent = Instant::now();
            let mut progress_cb = |p: &disc_core::dvd::GenerationProgress| {
                if last_sent.elapsed() >= Duration::from_millis(80) || p.percent >= 99.9 {
                    last_sent = Instant::now();
                    let _ = tx.send(WorkerEvent::GenProgress {
                        percent: p.percent as f32,
                        status: crate::tf!("{} ({}/{} сект., {:.1} МБ/с)","{} ({}/{} sectors, {:.1} MB/s)",
                            p.stage, p.current_sectors, p.total_sectors, p.speed_mb_s
                        ),
                    });
                }
            };

            let res: Result<String, String> = match (params.family, is_calibration) {
                (DiscFamily::Dvd, true) => generate_dvd_calibration_iso(
                    &out_path,
                    pattern,
                    &params,
                    &opts,
                    &cancel,
                    &mut progress_cb,
                )
                .map(|sc| {
                    crate::tf!("Калибровочный DVD готов: {} ({} сект.)","Calibration DVD ready: {} ({} sectors)",
                        out_path.display(),
                        sc.fill_sectors
                    )
                })
                .map_err(|e| e.to_string()),
                (DiscFamily::Dvd, false) => generate_dvd_layers_iso(
                    &out_path,
                    &loaded,
                    &params,
                    &opts,
                    &cancel,
                    &mut progress_cb,
                )
                .map(|sc| {
                    crate::tf!("DVD ISO готов: {} (LBA {}..{})","DVD ISO ready: {} (LBA {}..{})",
                        out_path.display(),
                        sc.start_lba,
                        sc.start_lba + sc.fill_sectors
                    )
                })
                .map_err(|e| e.to_string()),
                (DiscFamily::Cd, true) => {
                    let cue = if write_cue {
                        Some(out_path.with_extension("cue"))
                    } else {
                        None
                    };
                    generate_cd_calibration_disc(
                        &out_path,
                        cue.as_deref(),
                        pattern,
                        &params,
                        interleave,
                        &cancel,
                        &mut progress_cb,
                    )
                    .map(|_| crate::tf!("Калибровочный CD готов: {}","Calibration CD ready: {}", out_path.display()))
                    .map_err(|e| e.to_string())
                }
                (DiscFamily::Cd, false) => {
                    let cue = if write_cue {
                        Some(out_path.with_extension("cue"))
                    } else {
                        None
                    };
                    generate_cd_layers_disc(
                        &out_path,
                        cue.as_deref(),
                        &loaded,
                        &params,
                        interleave,
                        &cancel,
                        &mut progress_cb,
                    )
                    .map(|_| crate::tf!("CD аудио-трек готов: {}","CD audio track ready: {}", out_path.display()))
                    .map_err(|e| e.to_string())
                }
                (DiscFamily::BluRay, true) => {
                    let dim = 2048usize;
                    match render_calibration_preview(pattern, &params, dim, false) {
                        Ok(rgba) => {
                            let spec = ImageLayer {
                                id: "calib-bd".into(),
                                name: "BD Target".into(),
                                image_path: String::new(),
                                text: None,
                                visible: true,
                                opacity: 1.0,
                                transform: ImageTransform::default(),
                                brightness: 0.0,
                                contrast: 1.0,
                                dither_strength_override: Some(0.0),
                                dither_algorithm_override: None,
                            };
                            let bd_layers = vec![LoadedLayer {
                                spec: &spec,
                                rgba: &rgba,
                                width: dim,
                                height: dim,
                            }];
                            generate_bluray_layers_iso(
                                &out_path,
                                &bd_layers,
                                &params,
                                &opts,
                                &cancel,
                                &mut progress_cb,
                            )
                            .map(|_| crate::tf!("Калибровочный BD ISO готов: {}","Calibration BD ISO ready: {}", out_path.display()))
                            .map_err(|e| e.to_string())
                        }
                        Err(e) => Err(e.to_string()),
                    }
                }
                (DiscFamily::BluRay, false) => generate_bluray_layers_iso(
                    &out_path,
                    &loaded,
                    &params,
                    &opts,
                    &cancel,
                    &mut progress_cb,
                )
                .map(|_| crate::tf!("Blu-ray ISO готов: {}","Blu-ray ISO ready: {}", out_path.display()))
                .map_err(|e| e.to_string()),
            };

            let _ = tx.send(WorkerEvent::GenDone(res));
        });
    }

    pub fn start_readback(&mut self) {
        let pal = self.palette();
        if self.active_job.is_some() {
            return;
        }
        let path = PathBuf::from(self.readback_path.trim());
        if !path.exists() {
            self.notify(tr("Файл для проверки не найден"), pal.warning);
            return;
        }
        self.active_job = Some(ActiveJob::Readback);
        self.readback_status = tr("Декодирование секторов...").into();
        let params = self.project.parameters.clone();
        let deint = self.readback_deinterleave;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let dim = 520usize;
            let res = if path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("wav") || e.eq_ignore_ascii_case("raw"))
                .unwrap_or(false)
            {
                render_cd_track_readback(&path, &params, dim, 64, deint)
                    .map(|rgba| (rgba, dim))
                    .map_err(|e| e.to_string())
            } else {
                render_dvd_iso_readback(&path, None, dim, 16)
                    .map(|rgba| (rgba, dim))
                    .map_err(|e| e.to_string())
            };
            let _ = tx.send(WorkerEvent::ReadbackDone(res));
        });
    }

    pub fn refresh_drives(&mut self) {
        if self.active_job.is_some() {
            return;
        }
        self.active_job = Some(ActiveJob::ProbingDrive);
        let selected_idx = self.selected_drive_idx;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let drives = scan_optical_drives();
            let media = drives
                .get(selected_idx)
                .or_else(|| drives.first())
                .map(|d| probe_media_info(&d.device_path));
            let _ = tx.send(WorkerEvent::DriveProbed { drives, media });
        });
    }

    pub fn unmount_selected_drive(&mut self) {
        let pal = self.palette();
        if let Some(d) = self.drives.get(self.selected_drive_idx).cloned() {
            match unmount_device(&d.device_path) {
                Ok(()) => {
                    self.notify(tr("Диск отмонтирован"), pal.success);
                    self.refresh_drives();
                }
                Err(e) => self.notify(e, pal.danger),
            }
        }
    }

    pub fn current_burn_options(&self, family: DiscFamily) -> BurnOptions {
        let dev = self
            .drives
            .get(self.selected_drive_idx)
            .map(|d| d.device_path.to_string_lossy().to_string())
            .unwrap_or_else(|| "/dev/sr0".into());
        BurnOptions {
            device: dev,
            family,
            speed: None,
            speed_policy: self.burn_speed_policy,
            tool: self.burn_tool,
            fifo_mb: self.burn_fifo_mb,
            allow_rewritable_overwrite: self.allow_rw_overwrite,
            force_dvd_compat: self.force_dvd_compat,
            cdrskin_verbose: self.cdrskin_verbose,
            eject_after: self.auto_eject,
            dry_run: self.dry_run,
        }
    }

    pub fn run_speed_backend_benchmark(&mut self, family: DiscFamily) {
        let dev = self
            .drives
            .get(self.selected_drive_idx)
            .map(|d| d.device_path.to_string_lossy().to_string())
            .unwrap_or_else(|| "/dev/sr0".into());
        let target_speed = match self.burn_speed_policy {
            SpeedPolicy::Custom(s) | SpeedPolicy::Exact(s) => s,
            _ => self.burn_custom_speed,
        };
        let path = Path::new(if self.burn_file_path.is_empty() {
            "image.iso"
        } else {
            &self.burn_file_path
        });
        self.bench_results = benchmark_burn_backends(
            path,
            &dev,
            family,
            self.media_info.as_ref(),
            target_speed,
            self.allow_rw_overwrite,
        );
    }

    pub fn stop_selected_drive_spindle(&mut self) {
        let dev = self
            .drives
            .get(self.selected_drive_idx)
            .map(|d| d.device_path.clone())
            .unwrap_or_else(|| PathBuf::from("/dev/sr0"));
        let tx = self.tx.clone();
        thread::spawn(move || {
            let res = stop_drive_spindle(&dev).map(|()| {
                crate::tf!("Шпиндель привода {} остановлен (CDROMSTOP).","Drive spindle {} stopped (CDROMSTOP).", dev.display())
            });
            let _ = tx.send(WorkerEvent::DriveStopped(res));
        });
    }

    pub fn start_physical_speed_probe(&mut self, family: DiscFamily) {
        let pal = self.palette();
        if self.active_job.is_some() {
            self.notify(tr("Дождитесь завершения текущей задачи"), pal.warning);
            return;
        }
        let dev = self
            .drives
            .get(self.selected_drive_idx)
            .map(|d| d.device_path.to_string_lossy().to_string())
            .unwrap_or_else(|| "/dev/sr0".into());
        let target_speed = match self.burn_speed_policy {
            SpeedPolicy::Custom(s) | SpeedPolicy::Exact(s) if s.is_finite() && s > 0.0 => s,
            _ => self.burn_custom_speed.max(0.1),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(cancel.clone());
        self.active_job = Some(ActiveJob::SpeedProbe);
        self.burn_percent = 0;
        self.burn_logs.clear();
        self.burn_telemetry.clear();
        self.speed_analysis = None;
        self.burn_error_dialog = None;

        let opts = PhysicalSpeedProbeOptions {
            device: dev.clone(),
            family,
            mode: self.probe_mode,
            target_speed,
            fifo_mb: self.burn_fifo_mb,
            sample_mb: 24,
            max_seconds_per_backend: 16,
            allow_rewritable_overwrite: self.allow_rw_overwrite,
        };
        logging::log_info(
            "speed-probe",
            &format!("Start physical speed probe ({:?}, {}x) -> {}", opts.mode, target_speed, dev),
        );
        let tx = self.tx.clone();
        thread::spawn(move || {
            let res = run_physical_speed_probe(&opts, &cancel, |p| {
                let _ = tx.send(WorkerEvent::BurnProgress {
                    percent: p.percent,
                    line: p.log_line.clone(),
                });
            })
            .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::SpeedProbeDone(res));
        });
    }

    pub fn start_burn(&mut self, family: DiscFamily) {
        if self.active_job.is_some() {
            return;
        }
        let img_path = PathBuf::from(self.burn_file_path.trim());
        let opts = self.current_burn_options(family);

        let exec = BurnExecutor::new();
        let cancel = exec.cancel_handle();
        self.cancel_flag = Some(cancel);
        self.active_job = Some(ActiveJob::Burning);
        self.burn_percent = 0;
        self.burn_logs.clear();
        self.burn_telemetry.clear();
        self.speed_analysis = None;
        self.burn_error_dialog = None;
        logging::log_info("burn", &format!("Start burn {} -> {}", img_path.display(), opts.device));

        let tx = self.tx.clone();
        thread::spawn(move || {
            let res = exec
                .execute(&img_path, &opts, |p| {
                    let _ = tx.send(WorkerEvent::BurnProgress {
                        percent: p.percent,
                        line: p.log_line.clone(),
                    });
                })
                .map(|_| tr("Запись на диск успешно завершена!").to_string())
                .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::BurnDone(res));
        });
    }

    pub fn start_format_rw(&mut self, full: bool) {
        if self.active_job.is_some() {
            return;
        }
        let dev = self
            .drives
            .get(self.selected_drive_idx)
            .map(|d| d.device_path.to_string_lossy().to_string())
            .unwrap_or_else(|| "/dev/sr0".into());

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(cancel.clone());
        self.active_job = Some(ActiveJob::Formatting);
        self.burn_percent = 0;
        self.burn_logs.clear();
        self.burn_telemetry.clear();
        self.speed_analysis = None;
        self.burn_error_dialog = None;
        logging::log_info("burn", &format!("Start format RW (full={}) -> {}", full, dev));
        let tx = self.tx.clone();

        thread::spawn(move || {
            let res = format_rw_disc(&dev, full, &cancel, |p| {
                let _ = tx.send(WorkerEvent::BurnProgress {
                    percent: p.percent,
                    line: p.log_line.clone(),
                });
            })
            .map(|()| {
                if full {
                    tr("Полное форматирование RW завершено").to_string()
                } else {
                    tr("Быстрое форматирование (de-icing) завершено").to_string()
                }
            })
            .map_err(|e| e.to_string());
            let _ = tx.send(WorkerEvent::FormatDone(res));
        });
    }

    pub fn cancel_active_job(&mut self) {
        let pal = self.palette();
        if let Some(ref flag) = self.cancel_flag {
            flag.store(true, Ordering::SeqCst);
            self.notify(tr("Запрос отмены отправлен..."), pal.warning);
        }
    }

    fn poll_worker(&mut self, ctx: &egui::Context) {
        let pal = self.palette();
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                WorkerEvent::GenProgress { percent, status } => {
                    self.gen_percent = percent;
                    self.gen_status = status;
                }
                WorkerEvent::GenDone(res) => {
                    self.active_job = None;
                    self.cancel_flag = None;
                    match res {
                        Ok(msg) => {
                            self.gen_percent = 100.0;
                            self.gen_status = msg.clone();
                            send_desktop_notification(tr("Образ диска готов"), &msg);
                            self.notify(msg, pal.success);
                        }
                        Err(err) => {
                            self.gen_status = crate::tf!("Ошибка: {}","Error: {}", err);
                            logging::log_error("gen", &err);
                            self.notify(err, pal.danger);
                        }
                    }
                }
                WorkerEvent::BurnProgress { percent, line } => {
                    self.burn_percent = percent;
                    logging::log_debug("burn", &line);
                    if !matches!(self.active_job, Some(ActiveJob::SpeedProbe)) {
                        if let Some(sample) = parse_burn_telemetry_line(&line) {
                            self.burn_telemetry.push(sample);
                            let req_spd = match self.burn_speed_policy {
                                SpeedPolicy::Custom(s) | SpeedPolicy::Exact(s) => Some(s),
                                SpeedPolicy::OptimalForArt => Some(4.0),
                                _ => None,
                            };
                            self.speed_analysis = Some(analyze_burn_speed_profile(
                                req_spd,
                                &self.burn_telemetry,
                                self.media_info.as_ref(),
                                self.burn_tool,
                            ));
                        }
                    }
                    self.burn_logs.push(line);
                    if self.burn_logs.len() > 800 {
                        self.burn_logs.drain(..200);
                    }
                }
                WorkerEvent::BurnDone(res) | WorkerEvent::FormatDone(res) => {
                    self.active_job = None;
                    self.cancel_flag = None;
                    match res {
                        Ok(msg) => {
                            self.burn_percent = 100;
                            self.burn_logs.push(msg.clone());
                            send_desktop_notification(tr("Оптический привод"), &msg);
                            self.notify(msg, pal.success);
                            self.refresh_drives();
                        }
                        Err(err) => {
                            if is_cancelled_err(&err) {
                                self.burn_logs.push(tr("ОПЕРАЦИЯ ПРЕРВАНА: привод остановлен.").into());
                                self.notify(tr("Операция прервана — привод остановлен"), pal.warning);
                                self.refresh_drives();
                            } else {
                                self.burn_logs.push(crate::tf!("ОШИБКА: {}","ERROR: {}", err));
                                logging::log_error("burn", &err);
                                send_desktop_notification(tr("Ошибка записи диска"), &err);
                                self.burn_error_dialog = Some(err);
                                self.notify(tr("Ошибка оптической операции"), pal.danger);
                            }
                        }
                    }
                }
                WorkerEvent::SpeedProbeDone(res) => {
                    self.active_job = None;
                    self.cancel_flag = None;
                    match res {
                        Ok(entries) => {
                            self.burn_percent = 100;
                            let best = entries.iter().find(|entry| entry.recommended).cloned();
                            self.bench_results = entries;
                            let best_summary = if let Some(entry) = best {
                                self.apply_burn_benchmark_entry(&entry);
                                entry
                                    .measured_speed_x
                                    .map(|speed| {
                                        crate::tf!("Скорость {:.2}x выбрана автоматически; настройки применены","Speed {:.2}x selected automatically; settings applied",
                                            speed
                                        )
                                    })
                                    .unwrap_or_else(|| tr("Рекомендованные настройки записи применены").into())
                            } else {
                                tr("Тест завершён, но подходящую конфигурацию выбрать не удалось").into()
                            };
                            self.notify(best_summary, pal.success);
                            self.refresh_drives();
                        }
                        Err(err) => {
                            if is_cancelled_err(&err) {
                                self.burn_logs.push(tr("Тест скорости прерван — привод остановлен.").into());
                                self.notify(tr("Тест скорости прерван — привод остановлен"), pal.warning);
                                self.refresh_drives();
                            } else {
                                self.burn_logs.push(crate::tf!("ОШИБКА ТЕСТА СКОРОСТИ: {}","SPEED TEST ERROR: {}", err));
                                self.notify(err, pal.danger);
                            }
                        }
                    }
                }
                WorkerEvent::DriveStopped(res) => match res {
                    Ok(msg) => {
                        self.burn_logs.push(msg);
                        self.notify(tr("Шпиндель привода остановлен"), pal.success);
                    }
                    Err(e) => self.notify(e, pal.warning),
                },
                WorkerEvent::ReadbackDone(res) => {
                    self.active_job = None;
                    match res {
                        Ok((rgba, dim)) => {
                            let img = ColorImage::from_rgba_unmultiplied([dim, dim], &rgba);
                            self.readback_tex = Some(ctx.load_texture(
                                "readback_preview",
                                img,
                                TextureOptions::LINEAR,
                            ));
                            self.readback_status = format!("Readback {}×{}", dim, dim);
                            self.notify(tr("Readback симуляция готова"), pal.success);
                        }
                        Err(err) => {
                            self.readback_status = crate::tf!("Ошибка: {}","Error: {}", err);
                            self.notify(err, pal.danger);
                        }
                    }
                }
                WorkerEvent::DriveProbed { drives, media } => {
                    self.active_job = None;
                    self.drives = drives;
                    if self.selected_drive_idx >= self.drives.len() {
                        self.selected_drive_idx = 0;
                    }
                    self.media_info = media;
                    if let Some(ref m) = self.media_info {
                        if m.present && m.is_rewritable && !m.is_blank {
                            self.allow_rw_overwrite = true;
                        }
                    }
                    if !self.calib_sectors_user_edited {
                        self.apply_media_sectors_to_calibration(false);
                    }
                }
            }
        }
    }

    fn handle_shortcuts_and_dnd(&mut self, ctx: &egui::Context) {
        // 1. Drag & Drop files into application window
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            let fallback_name = if file.name.is_empty() {
                file.path
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .and_then(|name| name.to_str())
                    .unwrap_or(tr("Слой"))
                    .to_string()
            } else {
                file.name.clone()
            };
            let mut handled = false;

            if let Some(path) = file.path.as_ref() {
                let path_str = path.to_string_lossy().to_lowercase();
                if path_str.ends_with(".calib.json") {
                    self.load_calibration_session_file(ctx, path);
                    self.mode = WorkspaceMode::CalibrationWizard(CalibStage::PatternTrace);
                    handled = true;
                } else if path_str.ends_with(".discproj.json") || path_str.ends_with(".json") {
                    if matches!(self.mode, WorkspaceMode::CalibrationWizard(_)) {
                        self.load_calibration_session_file(ctx, path);
                    } else {
                        self.open_project_file(path);
                    }
                    handled = true;
                } else if path.is_file() {
                    match self.mode {
                        WorkspaceMode::CalibrationWizard(_) => {
                            self.load_calibration_photo(ctx, path);
                            self.mode = WorkspaceMode::CalibrationWizard(CalibStage::PhotoRectify);
                        }
                        WorkspaceMode::Project(_) => self.add_layer_from_path(path),
                        WorkspaceMode::Launcher => {
                            let id = self.launcher_preset_id.clone();
                            let name = timestamped_name(self.launcher_family.label());
                            self.start_project_with_preset(&id, &name);
                            self.add_layer_from_path(path);
                        }
                    }
                    handled = true;
                }
            }

            if handled {
                continue;
            }
            if let Some(bytes) = file.bytes.as_ref() {
                match self.mode {
                    WorkspaceMode::Project(_) => self.add_layer_from_bytes(&fallback_name, bytes),
                    WorkspaceMode::Launcher => {
                        let id = self.launcher_preset_id.clone();
                        let name = timestamped_name(self.launcher_family.label());
                        self.start_project_with_preset(&id, &name);
                        self.add_layer_from_bytes(&fallback_name, bytes);
                    }
                    WorkspaceMode::CalibrationWizard(_) => {}
                }
            } else {
                let pal = self.palette();
                self.notify(
                    crate::tf!("Не удалось получить доступ к перетащенному файлу: {}","Could not access the dropped file: {}", fallback_name),
                    pal.warning,
                );
            }
        }

        // 2. Undo / Redo & Arrow Key Micro-Nudging
        if ctx.wants_keyboard_input() {
            return;
        }
        let (undo_k, redo_k, arrow_dx, arrow_dy, shift) = ctx.input(|i| {
            let mod_ctrl = i.modifiers.ctrl || i.modifiers.command;
            let shift = i.modifiers.shift;
            let undo = mod_ctrl && !shift && i.key_pressed(egui::Key::Z);
            let redo = (mod_ctrl && i.key_pressed(egui::Key::Y))
                || (mod_ctrl && shift && i.key_pressed(egui::Key::Z));
            let mut dx = 0.0_f64;
            let mut dy = 0.0_f64;
            if i.key_pressed(egui::Key::ArrowLeft) {
                dx -= 1.0;
            }
            if i.key_pressed(egui::Key::ArrowRight) {
                dx += 1.0;
            }
            if i.key_pressed(egui::Key::ArrowUp) {
                dy -= 1.0;
            }
            if i.key_pressed(egui::Key::ArrowDown) {
                dy += 1.0;
            }
            (undo, redo, dx, dy, shift)
        });

        if undo_k {
            match self.mode {
                WorkspaceMode::Project(_) => self.undo_design(),
                WorkspaceMode::CalibrationWizard(_) => self.undo_calib(),
                WorkspaceMode::Launcher => {}
            }
        } else if redo_k {
            match self.mode {
                WorkspaceMode::Project(_) => self.redo_design(),
                WorkspaceMode::CalibrationWizard(_) => self.redo_calib(),
                WorkspaceMode::Launcher => {}
            }
        } else if arrow_dx != 0.0 || arrow_dy != 0.0 {
            let mult = if shift { 5.0 } else { 1.0 };
            match self.mode {
                WorkspaceMode::Project(ProjectStage::Design) => {
                    if let Some(idx) = self.selected_layer_index() {
                        self.push_design_undo();
                        self.project.layers[idx].transform.offset_x_mm += arrow_dx * 0.25 * mult;
                        self.project.layers[idx].transform.offset_y_mm += arrow_dy * 0.25 * mult;
                        self.mark_preview_dirty();
                    }
                }
                WorkspaceMode::CalibrationWizard(CalibStage::PhotoRectify) => {
                    if let Some((g, idx)) = self.calib_photo_canvas.selected_idx {
                        self.push_calib_undo();
                        let list = if g == 0 {
                            &mut self.calib_session.outer_points
                        } else {
                            &mut self.calib_session.hole_points
                        };
                        if let Some(pt) = list.get_mut(idx) {
                            pt.0 += arrow_dx * mult;
                            pt.1 += arrow_dy * mult;
                            self.calib_show_photo_circles = false;
                        }
                    }
                }
                WorkspaceMode::CalibrationWizard(CalibStage::PatternTrace) => {
                    if let Some((si, pi)) = self.calib_rect_canvas.selected_idx {
                        self.push_calib_undo();
                        match self.calib_session.pattern {
                            CalibrationPattern::Coarse => {
                                if let Some(pt) = self.calib_session.band_edges.get_mut(pi) {
                                    pt.x_mm += arrow_dx * 0.05 * mult;
                                    pt.y_mm += arrow_dy * 0.05 * mult;
                                }
                            }
                            CalibrationPattern::Boundary => {
                                if let Some(seg) = self.calib_boundary_segments.get_mut(si) {
                                    if let Some(pt) = seg.points_mm.get_mut(pi) {
                                        pt.0 += arrow_dx * 0.05 * mult;
                                        pt.1 += arrow_dy * 0.05 * mult;
                                    }
                                }
                            }
                            CalibrationPattern::Fine => {
                                if let Some(seg) = self.calib_fine_arms.get_mut(si) {
                                    if let Some(pt) = seg.points_mm.get_mut(pi) {
                                        pt.0 += arrow_dx * 0.05 * mult;
                                        pt.1 += arrow_dy * 0.05 * mult;
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub fn ui_frame(&mut self, ctx: &egui::Context) {
        set_language(self.settings.language);
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(crate::tf!(
            "DiscImageStudio Rust {} — LabelFlash / DiscT@2 & Калибровка",
            "DiscImageStudio Rust {} — LabelFlash / DiscT@2 & Calibration",
            env!("CARGO_PKG_VERSION")
        )));
        if !ctx.input(|i| i.pointer.any_down()) {
            self.in_continuous_edit = false;
        }
        self.poll_worker(ctx);
        self.handle_shortcuts_and_dnd(ctx);

        if matches!(self.mode, WorkspaceMode::Project(_)) {
            self.sync_layer_textures(ctx);
            self.pump_design_preview(ctx);
        } else if matches!(self.mode, WorkspaceMode::CalibrationWizard(_)) {
            self.refresh_calibration_target_preview(ctx);
        }

        if self.active_job.is_some() || self.preview_rendering {
            ctx.request_repaint_after(Duration::from_millis(45));
        }

        let pal = self.palette();

        // Top Session Tabs & Navigation Bar (wraps gracefully on narrow screens < 980px!)
        let is_narrow_hdr = ctx.available_rect().width() < 980.0;
        let top_panel = egui::TopBottomPanel::top("header_bar");
        let top_panel = if is_narrow_hdr {
            top_panel.min_height(42.0)
        } else {
            top_panel.exact_height(44.0)
        };
        top_panel.show(ctx, |ui| {
            let draw_hdr_contents = |ui: &mut egui::Ui, app: &mut StudioApp| {
                    let (logo_r, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    paint_icon(ui.painter(), logo_r, AppIcon::Disc, pal.accent);
                    ui.label(
                        egui::RichText::new("DiscImageStudio")
                            .size(15.0)
                            .strong()
                            .color(pal.accent),
                    );
                    ui.separator();

                    let in_launcher = matches!(app.mode, WorkspaceMode::Launcher);
                    if ui
                        .selectable_label(in_launcher, tr("Главная"))
                        .on_hover_text(tr("Стартовый экран: создать проект, калибровку или выбрать недавний"))
                        .clicked()
                    {
                        app.mode = WorkspaceMode::Launcher;
                    }

                    if app.has_active_project {
                        let in_proj = matches!(app.mode, WorkspaceMode::Project(_));
                        let proj_label = crate::tf!("Проект: {}","Project: {}", app.project.name);
                        if ui
                            .selectable_label(in_proj, proj_label)
                            .on_hover_text(tr("Вернуться в открытый проект"))
                            .clicked()
                        {
                            app.mode = WorkspaceMode::Project(ProjectStage::Design);
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text(tr("Закрыть вкладку проекта"))
                            .clicked()
                        {
                            app.has_active_project = false;
                            if in_proj {
                                app.mode = WorkspaceMode::Launcher;
                            }
                        }
                    }

                    if app.has_active_calibration {
                        let in_cal = matches!(app.mode, WorkspaceMode::CalibrationWizard(_));
                        if ui
                            .selectable_label(in_cal, tr("Калибровка"))
                            .on_hover_text(tr("Вернуться в мастер калибровки"))
                            .clicked()
                        {
                            app.mode = WorkspaceMode::CalibrationWizard(CalibStage::PhotoRectify);
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text(tr("Закрыть вкладку калибровки"))
                            .clicked()
                        {
                            app.has_active_calibration = false;
                            if in_cal {
                                app.mode = WorkspaceMode::Launcher;
                            }
                        }
                    }

                    match app.mode {
                        WorkspaceMode::Project(stage) => {
                            ui.separator();
                            for st in ProjectStage::ALL {
                                if ui.selectable_label(stage == st, st.label_ru()).clicked() {
                                    app.mode = WorkspaceMode::Project(st);
                                }
                            }
                        }
                        WorkspaceMode::CalibrationWizard(stage) => {
                            ui.separator();
                            for st in CalibStage::ALL {
                                if ui.selectable_label(stage == st, st.label_ru()).clicked() {
                                    app.mode = WorkspaceMode::CalibrationWizard(st);
                                }
                            }
                        }
                        WorkspaceMode::Launcher => {}
                    }

                    let draw_right = |ui: &mut egui::Ui, app: &mut StudioApp| {
                        if icon_button(ui, AppIcon::Settings, tr("Настройки"))
                            .on_hover_text(tr("Темы оформления, параметры холста, авто-выброс и журнал логов"))
                            .clicked()
                        {
                            app.show_settings_modal = !app.show_settings_modal;
                        }
                        if icon_button(ui, AppIcon::Presets, tr("Пресеты"))
                            .on_hover_text(tr("Просмотр всех пресетов и их параметров"))
                            .clicked()
                        {
                            app.show_presets_modal = !app.show_presets_modal;
                        }
                        if matches!(app.mode, WorkspaceMode::Project(_)) {
                            if icon_button(ui, AppIcon::Save, "")
                                .on_hover_text(tr("Сохранить проект (.discproj.json)"))
                                .clicked()
                            {
                                if let Some(p) = app.project_path.clone() {
                                    app.save_project_file(&p);
                                } else if let Some(p) =
                                    crate::dialogs::pick_project_save("project.discproj.json")
                                {
                                    app.save_project_file(&p);
                                }
                            }
                            if icon_button(ui, AppIcon::FolderOpen, "")
                                .on_hover_text(tr("Открыть проект (.discproj.json)"))
                                .clicked()
                            {
                                if let Some(p) = crate::dialogs::pick_project_open() {
                                    app.open_project_file(&p);
                                }
                            }
                        }

                        if let Some(ref job) = app.active_job {
                            let label = match job {
                                ActiveJob::Generating => crate::tf!("Генерация {:.0}%","Generating {:.0}%", app.gen_percent),
                                ActiveJob::Burning => crate::tf!("Запись {}%","Writing {}%", app.burn_percent),
                                ActiveJob::Formatting => crate::tf!("Формат RW {}%","RW format {}%", app.burn_percent),
                                ActiveJob::SpeedProbe => crate::tf!("Тест скорости {}%","Speed test {}%", app.burn_percent),
                                ActiveJob::Readback => "Readback...".into(),
                                ActiveJob::ProbingDrive => tr("Опрос привода...").into(),
                            };
                            if app.cancel_flag.is_some()
                                && icon_button(ui, AppIcon::Close, "")
                                    .on_hover_text(tr("Отменить текущую операцию"))
                                    .clicked()
                            {
                                app.cancel_active_job();
                            }
                            badge(ui, &label, pal.warning);
                        }
                    };

                    if is_narrow_hdr {
                        draw_right(ui, app);
                    } else {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            draw_right(ui, app);
                        });
                    }
            };

            if is_narrow_hdr {
                ui.horizontal_wrapped(|ui| draw_hdr_contents(ui, self));
            } else {
                ui.horizontal_centered(|ui| draw_hdr_contents(ui, self));
            }
        });

        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(25.0)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let info_text = match self.mode {
                        WorkspaceMode::Launcher => crate::tf!("Тема: {} • Пресетов: {}","Theme: {} • Presets: {}",
                            self.settings.theme.label_ru(),
                            self.preset_store.all().len()
                        ),
                        WorkspaceMode::Project(_) if self.settings.show_advanced => crate::tf!("{} ({}) • Пресет: {} • R={:.3}..{:.3} мм","{} ({}) • Preset: {} • R={:.3}..{:.3} mm",
                            self.project.name,
                            self.project.parameters.family.label(),
                            self.active_preset_name(),
                            self.project.parameters.inner_radius_mm,
                            self.project.parameters.outer_radius_mm,
                        ),
                        WorkspaceMode::Project(_) => crate::tf!("{} ({}) • Пресет: {}","{} ({}) • Preset: {}",
                            self.project.name,
                            self.project.parameters.family.label(),
                            self.active_preset_name(),
                        ),
                        WorkspaceMode::CalibrationWizard(_) if self.settings.show_advanced => crate::tf!("Калибровка: {} • R={:.4}..{:.4} мм • c1={:.6}","Calibration: {} • R={:.4}..{:.4} mm • c1={:.6}",
                            self.calib_params.family.label(),
                            self.calib_params.inner_radius_mm,
                            self.calib_params.outer_radius_mm,
                            self.calib_params.pitch_linear,
                        ),
                        WorkspaceMode::CalibrationWizard(_) => {
                            crate::tf!("Калибровка: {}","Calibration: {}", self.calib_params.family.label())
                        }
                    };
                    let active_toast = self
                        .toast
                        .as_ref()
                        .filter(|(_, _, ts)| ts.elapsed() < Duration::from_secs(6))
                        .map(|(msg, col, _)| (msg.clone(), *col));
                    let total_width = ui.available_width();
                    let toast_width = active_toast
                        .as_ref()
                        .map(|_| (total_width * 0.45).clamp(180.0, 480.0))
                        .unwrap_or(0.0);
                    let info_width = (total_width - toast_width - 12.0).max(100.0);
                    ui.add_sized(
                        [info_width, 20.0],
                        egui::Label::new(
                            egui::RichText::new(&info_text).size(11.5).color(pal.text_muted),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&info_text);

                    if let Some((msg, col)) = active_toast {
                        ui.add_sized(
                            [toast_width, 20.0],
                            egui::Label::new(egui::RichText::new(&msg).size(11.5).strong().color(col))
                                .truncate(),
                        )
                        .on_hover_text(&msg);
                    }
                });
            });

        egui::CentralPanel::default().show(ctx, |ui| match self.mode {
            WorkspaceMode::Launcher => views::home::show(self, ui),
            WorkspaceMode::Project(ProjectStage::Design) => views::design::show(self, ui),
            WorkspaceMode::Project(ProjectStage::Generate) => views::preview::show(self, ui),
            WorkspaceMode::Project(ProjectStage::Burn) => {
                views::burn::show(self, ui, self.project.parameters.family)
            }
            WorkspaceMode::CalibrationWizard(_) => views::calibration::show(self, ctx, ui),
        });

        if !ctx.input(|input| input.raw.hovered_files.is_empty()) {
            let screen = ctx.content_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("file_drop_border"),
            ));
            painter.rect_stroke(
                screen.shrink(5.0),
                8.0,
                egui::Stroke::new(3.0_f32, pal.accent),
                egui::StrokeKind::Inside,
            );
            egui::Area::new(egui::Id::new("file_drop_hint"))
                .order(egui::Order::Foreground)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .interactable(false)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        let text = if matches!(self.mode, WorkspaceMode::CalibrationWizard(_)) {
                            tr("Отпустите фотографию или файл калибровки")
                        } else {
                            tr("Отпустите файлы, чтобы добавить слои или открыть проект")
                        };
                        ui.label(egui::RichText::new(text).size(16.0).strong());
                    });
                });
        }

        if self.show_new_project_modal {
            views::home::show_new_project_modal(self, ctx);
        }
        if self.show_new_calib_modal {
            views::home::show_new_calib_modal(self, ctx);
        }
        if self.show_settings_modal {
            views::settings::show_window(self, ctx);
        }
        if self.show_logs_modal {
            views::settings::show_logs_window(self, ctx);
        }
        if self.show_preview_modal {
            views::design::show_preview_window(self, ctx);
        }
        if self.show_presets_modal {
            views::presets::show_window(self, ctx);
        }

        if let Some(err_text) = self.burn_error_dialog.clone() {
            egui::Window::new(tr("Ошибка оптического привода"))
                .collapsible(false)
                .resizable(true)
                .default_width(540.0)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                        ui.label(egui::RichText::new(&err_text).color(pal.danger));
                    });
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if icon_button(ui, AppIcon::Copy, tr("Скопировать отчёт"))
                            .on_hover_text(tr("Скопировать ошибку и последние строки лога в буфер обмена"))
                            .clicked()
                        {
                            let tail = logging::read_recent_logs(40).join("\n");
                            ctx.copy_text(format!("{}\n\n--- LOG ---\n{}", err_text, tail));
                            self.notify(tr("Отчёт об ошибке скопирован"), pal.success);
                        }
                        if icon_button(ui, AppIcon::Terminal, tr("Журнал логов"))
                            .on_hover_text(tr("Открыть системный журнал приложения"))
                            .clicked()
                        {
                            self.show_logs_modal = true;
                        }
                        if ui.button(tr("Закрыть")).clicked() {
                            self.burn_error_dialog = None;
                        }
                    });
                });
        }
    }
}

impl eframe::App for StudioApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ui_frame(ctx);
    }
}

fn is_cancelled_err(err: &str) -> bool {
    let cancel_msg = disc_core::DiscError::Cancelled.to_string();
    err == cancel_msg
        || err.to_ascii_lowercase().contains("cancelled by user")
        || err.contains("отменена пользователем")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemePreset;

    fn run_frame(ctx: &egui::Context, app: &mut StudioApp, w: f32, h: f32) -> egui::FullOutput {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w, h),
            )),
            ..Default::default()
        };
        ctx.run(raw, |ctx| app.ui_frame(ctx))
    }

    #[test]
    fn test_headless_ui_modes_modals_tabs_and_undo() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx.clone(), false);

        // 1. Minimalist Launcher + New Project Modal + New Calib Modal
        let _ = run_frame(&ctx, &mut app, 1240.0, 780.0);
        app.open_new_project_modal();
        let _ = run_frame(&ctx, &mut app, 1240.0, 780.0);
        app.show_new_project_modal = false;
        app.open_new_calib_modal();
        let _ = run_frame(&ctx, &mut app, 1240.0, 780.0);
        app.show_new_calib_modal = false;

        // 2. Start Project -> switch back to Launcher -> return cleanly via active session tab
        app.start_project_with_preset("dvd-5-120mm", tr("Тест 2026-11-27"));
        assert!(app.has_active_project);
        app.mode = WorkspaceMode::Launcher;
        let _ = run_frame(&ctx, &mut app, 1240.0, 780.0);
        app.mode = WorkspaceMode::Project(ProjectStage::Design);

        let rgba = vec![255u8, 0, 0, 128, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 0];
        app.layer_cache.insert(
            "mem://layer1.png".into(),
            LayerCacheEntry::new(rgba.clone(), 2, 2),
        );
        app.push_design_undo();
        app.project.layers.push(ImageLayer {
            id: "l1".into(),
            name: "Layer1.png".into(),
            image_path: "mem://layer1.png".into(),
            text: None,
            visible: true,
            opacity: 1.0,
            transform: ImageTransform::default(),
            brightness: 0.0,
            contrast: 1.0,
            dither_strength_override: None,
            dither_algorithm_override: None,
        });
        app.selected_layer_id = Some("l1".into());
        assert_eq!(app.project.layers.len(), 1);
        app.undo_design();
        assert_eq!(app.project.layers.len(), 0);
        app.redo_design();
        assert_eq!(app.project.layers.len(), 1);

        for (w, h) in [(1240.0, 780.0), (880.0, 700.0), (640.0, 560.0)] {
            let _ = run_frame(&ctx, &mut app, w, h);
        }

        // 3. Modals (Settings, Presets, Logs) & Burn/Generate stages
        app.show_settings_modal = true;
        app.show_presets_modal = true;
        app.show_logs_modal = true;
        app.settings.theme = ThemePreset::Nord;
        let _ = run_frame(&ctx, &mut app, 1240.0, 780.0);
        app.show_settings_modal = false;
        app.show_presets_modal = false;
        app.show_logs_modal = false;

        app.mode = WorkspaceMode::Project(ProjectStage::Generate);
        let _ = run_frame(&ctx, &mut app, 1100.0, 760.0);
        app.mode = WorkspaceMode::Project(ProjectStage::Burn);
        app.run_speed_backend_benchmark(DiscFamily::Dvd);
        let _ = run_frame(&ctx, &mut app, 1100.0, 760.0);

        // 4. Calibration Wizard across all 4 steps, narrow/wide widths, and 3 patterns
        app.enter_calibration_wizard(Some("dvd-5-120mm"));
        assert!(app.has_active_calibration);
        let _ = run_frame(&ctx, &mut app, 1200.0, 780.0);
        app.mode = WorkspaceMode::CalibrationWizard(CalibStage::PhotoRectify);
        let _ = run_frame(&ctx, &mut app, 1200.0, 780.0);
        let _ = run_frame(&ctx, &mut app, 640.0, 620.0);
        for pat in CalibrationPattern::ALL {
            app.calib_session.pattern = pat;
            app.mode = WorkspaceMode::CalibrationWizard(CalibStage::PatternTrace);
            let _ = run_frame(&ctx, &mut app, 1200.0, 780.0);
            let _ = run_frame(&ctx, &mut app, 640.0, 620.0);
        }
        app.mode = WorkspaceMode::CalibrationWizard(CalibStage::SavePreset);
        let _ = run_frame(&ctx, &mut app, 1200.0, 780.0);

        app.settings.show_advanced = true;
        app.cdrskin_verbose = true;
        app.mode = WorkspaceMode::Project(ProjectStage::Generate);
        let _ = run_frame(&ctx, &mut app, 1100.0, 760.0);
        app.mode = WorkspaceMode::Project(ProjectStage::Burn);
        let _ = run_frame(&ctx, &mut app, 1100.0, 760.0);
        assert!(app.current_burn_options(DiscFamily::Dvd).cdrskin_verbose);
        app.show_settings_modal = true;
        app.show_presets_modal = true;
        let _ = run_frame(&ctx, &mut app, 1240.0, 780.0);
        app.show_settings_modal = false;
        app.show_presets_modal = false;
        app.mode = WorkspaceMode::CalibrationWizard(CalibStage::SetupAndTarget);
        let _ = run_frame(&ctx, &mut app, 1200.0, 780.0);
        app.calib_session.pattern = CalibrationPattern::Fine;
        app.mode = WorkspaceMode::CalibrationWizard(CalibStage::PatternTrace);
        let _ = run_frame(&ctx, &mut app, 1200.0, 780.0);
        app.mode = WorkspaceMode::CalibrationWizard(CalibStage::SavePreset);
        let _ = run_frame(&ctx, &mut app, 1200.0, 780.0);

        // Verify valid ToneProfile bounds pass validate()
        assert!(app.project.parameters.validate().is_ok());
    }

    #[test]
    fn test_dropped_png_bytes_add_and_select_layer() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx.clone(), false);
        app.mode = WorkspaceMode::Project(ProjectStage::Design);
        app.has_active_project = true;
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let raw = egui::RawInput {
            dropped_files: vec![egui::DroppedFile {
                name: "dropped.png".into(),
                bytes: Some(Arc::from(bytes.into_boxed_slice())),
                ..Default::default()
            }],
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| app.ui_frame(ctx));
        assert_eq!(app.project.layers.len(), 1);
        assert_eq!(app.selected_layer_index(), Some(0));
        assert_eq!(app.project.layers[0].name, "dropped.png");
        assert!(app.layer_cache.contains_key("memory://dropped.png"));
    }

    #[test]
    fn test_dropped_path_without_extension_adds_layer() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx.clone(), false);
        app.mode = WorkspaceMode::Project(ProjectStage::Design);
        app.has_active_project = true;
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(3, 2, image::Rgba([0, 80, 255, 255]))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "disc-image-studio-drop-{}-{}",
            std::process::id(),
            unique
        ));
        std::fs::write(&path, bytes).unwrap();
        let raw = egui::RawInput {
            dropped_files: vec![egui::DroppedFile {
                path: Some(path.clone()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| app.ui_frame(ctx));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(app.project.layers.len(), 1);
        assert_eq!(app.selected_layer_index(), Some(0));
        assert_eq!(app.layer_cache.get(&path.to_string_lossy().to_string()).unwrap().rgba.1, 3);
    }

    #[test]
    fn test_layer_drag_reorder_updates_stack_and_undo() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx, false);
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        for name in ["a.png", "b.png", "c.png"] {
            app.add_layer_from_bytes(name, &bytes);
        }
        let original: Vec<String> = app.project.layers.iter().map(|layer| layer.id.clone()).collect();
        app.move_layer_to(0, 2);
        let reordered: Vec<String> = app.project.layers.iter().map(|layer| layer.id.clone()).collect();
        assert_eq!(reordered, vec![original[1].clone(), original[2].clone(), original[0].clone()]);
        assert_eq!(app.selected_layer_id.as_deref(), Some(original[0].as_str()));

        app.undo_design();
        assert_eq!(app.project.layers.iter().map(|layer| layer.id.clone()).collect::<Vec<_>>(), original);
        app.redo_design();
        assert_eq!(app.project.layers.iter().map(|layer| layer.id.clone()).collect::<Vec<_>>(), reordered);
    }

    #[test]
    fn test_layer_operations_and_radial_text() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx, false);
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        app.add_layer_from_bytes("base.png", &bytes);
        app.duplicate_selected_layer();
        assert_eq!(app.project.layers.len(), 2);
        assert_ne!(app.project.layers[0].id, app.project.layers[1].id);

        app.radial_copy_selected_layer(4);
        assert_eq!(app.project.layers.len(), 5);
        let rotations: Vec<f64> = app
            .project
            .layers
            .iter()
            .skip(2)
            .map(|layer| layer.transform.rotation_deg)
            .collect();
        assert_eq!(rotations, vec![90.0, 180.0, 270.0]);

        app.mirror_selected_layer(true);
        assert_eq!(app.project.layers.len(), 6);
        assert!(app.project.layers[5].transform.flip_x);

        app.add_text_layer();
        assert_eq!(app.project.layers.len(), 7);
        let text_layer = app.project.layers.last().unwrap();
        let style = text_layer.text.as_ref().unwrap();
        assert_eq!(style.layout, disc_core::TextLayout::Straight);
        assert!(text_layer.image_path.starts_with("text://"));
        assert!(app.layer_cache.contains_key(&text_layer.image_path));
    }

    #[test]
    fn test_text_scale_and_theme_contrast_are_preserved() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx.clone(), false);
        app.add_text_layer();
        let base = app.layer_cache.values().next().unwrap().text_base_scale.unwrap();
        assert!(base < 1.0);
        assert!(app.layer_cache.values().next().unwrap().rgba.1 < 1024);

        app.project.layers[0].transform.scale = base * 1.5;
        app.refresh_text_layer(0);
        assert!((app.project.layers[0].transform.scale - base * 1.5).abs() < 1e-9);

        app.settings.theme = ThemePreset::BreezeDark;
        app.sync_layer_textures(&ctx);
        let entry = app.layer_cache.values().next().unwrap();
        assert!(entry.light_text_cached);
        assert!(entry.rgba.0.chunks_exact(4).filter(|px| px[3] > 0).all(|px| px[..3] == [0, 0, 0]));

        app.settings.theme = ThemePreset::BreezeLight;
        app.sync_layer_textures(&ctx);
        assert!(!app.layer_cache.values().next().unwrap().light_text_cached);
    }

    #[test]
    fn test_arc_text_keeps_disc_centered_raster_with_compact_frame() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx, false);
        app.add_text_layer();
        app.project.layers[0].text.as_mut().unwrap().layout = disc_core::TextLayout::Arc;
        app.refresh_text_layer(0);
        let entry = app.layer_cache.values().next().unwrap();
        assert_eq!((entry.rgba.1, entry.rgba.2), (1024, 1024));
        let bounds = entry.content_bounds.unwrap();

        let items = StudioApp::build_layer_draw_items(&app.project.layers, &app.layer_cache);
        assert_eq!(items[0].frame_bounds, Some(bounds));
    }

    #[test]
    fn test_paint_tools_modify_selected_raster() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx, false);
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        app.add_layer_from_bytes("paint.png", &bytes);
        app.paint_tool = PaintTool::Brush;
        app.paint_radius_mm = 100.0;
        app.handle_paint_input(egui::pos2(0.0, 0.0), egui::pos2(0.0, 0.0), 1.0, true, true);
        let entry = app.layer_cache.get("memory://paint.png").unwrap();
        assert!(entry.rgba.0.chunks_exact(4).all(|px| px == [0, 0, 0, 255]), "{:?}", entry.rgba.0);

        app.paint_tool = PaintTool::Eraser;
        app.handle_paint_input(egui::pos2(0.0, 0.0), egui::pos2(0.0, 0.0), 1.0, true, true);
        let entry = app.layer_cache.get("memory://paint.png").unwrap();
        assert!(entry.rgba.0.chunks_exact(4).all(|px| px[3] == 0));

        app.paint_tool = PaintTool::Ring;
        app.handle_paint_input(egui::pos2(0.0, 0.0), egui::pos2(0.0, 0.0), 1.0, true, false);
        app.handle_paint_input(egui::pos2(10.0, 0.0), egui::pos2(0.0, 0.0), 1.0, false, false);
        let entry = app.layer_cache.get("memory://paint.png").unwrap();
        assert!(entry.rgba.0.chunks_exact(4).any(|px| px == [0, 0, 0, 255]));
    }

    #[test]
    fn test_promote_legacy_single_image_project_into_layer() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx, false);
        app.project.layers.clear();
        app.project.image_path = "/tmp/cover.png".into();
        app.project.parameters.transform.scale = 1.4;
        app.promote_legacy_image_if_needed();
        assert_eq!(app.project.layers.len(), 1);
        assert_eq!(app.project.layers[0].name, "cover.png");
        assert!((app.project.layers[0].transform.scale - 1.4).abs() < 1e-6);
    }

    #[test]
    fn test_worker_cancellation_does_not_open_error_dialog() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx.clone(), false);
        let cancelled = disc_core::DiscError::Cancelled.to_string();

        app.tx.send(WorkerEvent::BurnDone(Err(cancelled.clone()))).unwrap();
        app.poll_worker(&ctx);
        assert!(app.burn_error_dialog.is_none());

        app.tx.send(WorkerEvent::FormatDone(Err(cancelled.clone()))).unwrap();
        app.poll_worker(&ctx);
        assert!(app.burn_error_dialog.is_none());

        app.tx.send(WorkerEvent::SpeedProbeDone(Err(cancelled))).unwrap();
        app.poll_worker(&ctx);
        assert!(app.burn_error_dialog.is_none());
    }

    #[test]
    fn test_preset_sub1x_roundtrip_preserves_exact_speed() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx.clone(), false);
        let mut preset = disc_core::DiscPreset::from_params(
            "test-sub1x",
            "Sub1x DVD",
            "0.7x calibrated",
            &disc_core::DiscParameters::default_dvd(),
        );
        preset.calibrated_speed = Some(0.7);
        preset.preferred_burn_tool = Some("growisofs".into());
        preset.pass_speed_flag = Some(true);

        app.apply_preset_burn_hints(&preset);
        assert_eq!(app.burn_speed_policy, SpeedPolicy::Exact(0.7));
        assert!((app.burn_custom_speed - 0.7).abs() < 1e-6);
        assert!((app.calib_burn_speed - 0.7).abs() < 1e-6);
        assert_eq!(app.burn_tool, BurnTool::Growisofs);

        // Save back through user preset store in temp path isn't needed for verifying policy mapping in save_burn_hints:
        app.project.preset_id = "dvd-5-120mm".into();
        let spd = match app.burn_speed_policy {
            SpeedPolicy::Exact(v) => v,
            _ => panic!("Expected Exact(0.7)"),
        };
        assert!((spd - 0.7).abs() < 1e-6);

        // Telemetry @0.7x when user explicitly chose Exact(0.7) must NOT flag throttled=true
        app.active_job = Some(ActiveJob::Burning);
        app.tx
            .send(WorkerEvent::BurnProgress {
                percent: 10,
                line: "  8126464/4700372992 ( 0.2%) @0.7x, remaining 10:00 RBU 100.0% UBU 99.0%".into(),
            })
            .unwrap();
        app.poll_worker(&ctx);
        let rep = app.speed_analysis.as_ref().expect("speed analysis populated");
        assert!(!rep.throttled, "Exact(0.7) running at @0.7x must not report throttled");
    }

    #[test]
    fn test_rw_drive_probe_switches_dvd_calibration_to_write_safe_strong() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx.clone(), false);
        assert_eq!(app.calib_gen_params.family, DiscFamily::Dvd);
        assert_eq!(
            app.calib_gen_params.dvd_read_compatibility,
            disc_core::DvdReadCompatibilityMode::WriteSafeLight
        );

        let rw_media = disc_burn::MediaInfo {
            present: true,
            is_rewritable: true,
            is_blank: false,
            media_type: "DVD+RW".into(),
            ..Default::default()
        };

        // 1. Non-RW disc must NOT switch away from WriteSafeLight
        let rom_media = disc_burn::MediaInfo {
            present: true,
            is_rewritable: false,
            is_blank: true,
            media_type: "DVD+R".into(),
            ..Default::default()
        };
        app.tx
            .send(WorkerEvent::DriveProbed {
                drives: Vec::new(),
                media: Some(rom_media),
            })
            .unwrap();
        app.poll_worker(&ctx);
        assert_eq!(
            app.calib_gen_params.dvd_read_compatibility,
            disc_core::DvdReadCompatibilityMode::WriteSafeLight
        );

        // 2. RW disc probe must NOT upgrade compatibility: byte substitutions destroy the
        // optical calibration pattern (C# keeps the target recipe, default Off).
        app.tx
            .send(WorkerEvent::DriveProbed {
                drives: Vec::new(),
                media: Some(rw_media.clone()),
            })
            .unwrap();
        app.poll_worker(&ctx);
        assert!(app.allow_rw_overwrite);
        assert_eq!(
            app.calib_gen_params.dvd_read_compatibility,
            disc_core::DvdReadCompatibilityMode::WriteSafeLight
        );
        assert_eq!(
            app.calib_params.dvd_read_compatibility,
            disc_core::DvdReadCompatibilityMode::WriteSafeLight
        );

        // 3. enter_calibration_wizard resets the recipe to Off (C# default) even with RW in drive
        app.calib_gen_params.dvd_read_compatibility = disc_core::DvdReadCompatibilityMode::Off;
        app.calib_params.dvd_read_compatibility = disc_core::DvdReadCompatibilityMode::Off;
        app.enter_calibration_wizard(None);
        assert_eq!(
            app.calib_gen_params.dvd_read_compatibility,
            disc_core::DvdReadCompatibilityMode::Off
        );

        // 4. User-chosen modes are preserved on DriveProbed
        app.calib_gen_params.dvd_read_compatibility =
            disc_core::DvdReadCompatibilityMode::WriteSafeZone;
        app.calib_dvd_compat_user_chosen = true;
        app.tx
            .send(WorkerEvent::DriveProbed {
                drives: Vec::new(),
                media: Some(rw_media.clone()),
            })
            .unwrap();
        app.poll_worker(&ctx);
        assert_eq!(
            app.calib_gen_params.dvd_read_compatibility,
            disc_core::DvdReadCompatibilityMode::WriteSafeZone
        );

        // 5. Non-DVD families are untouched
        app.calib_dvd_compat_user_chosen = false;
        app.calib_gen_params = disc_core::DiscParameters::default_cd();
        app.calib_gen_params.dvd_read_compatibility = disc_core::DvdReadCompatibilityMode::Off;
        app.tx
            .send(WorkerEvent::DriveProbed {
                drives: Vec::new(),
                media: Some(rw_media),
            })
            .unwrap();
        app.poll_worker(&ctx);
        assert_eq!(
            app.calib_gen_params.dvd_read_compatibility,
            disc_core::DvdReadCompatibilityMode::Off
        );
    }

    #[test]
    fn test_calibration_filename_and_media_total_sectors() {
        assert_eq!(
            views::calibration::calibration_target_filename(
                "Verbatim RW 2026-11-28",
                DiscFamily::Dvd,
                CalibrationPattern::Coarse
            ),
            "Verbatim_RW_2026-11-28_coarse.iso"
        );
        assert_eq!(
            views::calibration::calibration_target_filename(
                "My/CD:Test",
                DiscFamily::Cd,
                CalibrationPattern::Fine
            ),
            "My_CD_Test_fine.wav"
        );
        assert_eq!(
            views::calibration::calibration_target_filename(
                "   ",
                DiscFamily::BluRay,
                CalibrationPattern::Boundary
            ),
            "calibration_bd_boundary.iso"
        );

        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx.clone(), false);
        assert!(!app.calib_sectors_user_edited);

        let custom_dvd = disc_burn::MediaInfo {
            present: true,
            media_type: "DVD-R".into(),
            total_sectors: 2_297_888,
            capacity_bytes: 2_297_888 * 2048,
            ..Default::default()
        };
        app.tx
            .send(WorkerEvent::DriveProbed {
                drives: Vec::new(),
                media: Some(custom_dvd),
            })
            .unwrap();
        app.poll_worker(&ctx);
        assert_eq!(app.calib_gen_params.total_sectors, 2_297_888);
        assert_eq!(app.calib_gen_params.usable_sectors, 2_297_888);
        assert_eq!(app.calib_params.total_sectors, 2_297_888);

        // User edit is respected by background probes until forced
        app.calib_sectors_user_edited = true;
        app.calib_gen_params.total_sectors = 2_000_000;
        let other_dvd = disc_burn::MediaInfo {
            present: true,
            media_type: "DVD+RW".into(),
            total_sectors: 2_295_104,
            ..Default::default()
        };
        app.tx
            .send(WorkerEvent::DriveProbed {
                drives: Vec::new(),
                media: Some(other_dvd),
            })
            .unwrap();
        app.poll_worker(&ctx);
        assert_eq!(app.calib_gen_params.total_sectors, 2_000_000);
        assert!(app.apply_media_sectors_to_calibration(true));
        assert_eq!(app.calib_gen_params.total_sectors, 2_295_104);

        // Paired .calib.json session save & load restores parameters and Fine rings
        let dir = std::env::temp_dir().join(format!("dis_gui_calib_rt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sess_path = dir.join("test_fine.calib.json");
        app.calib_session.pattern = CalibrationPattern::Fine;
        app.calib_session.fine_ring_radii_mm = vec![25.5, 29.5, 33.5, 37.5];
        app.calib_gen_params.total_sectors = 2_297_888;
        app.calib_gen_params.usable_sectors = 2_297_888;
        app.calib_gen_params.dvd_read_compatibility =
            disc_core::DvdReadCompatibilityMode::WriteSafeStrong;
        app.calib_params = app.calib_gen_params.clone();
        app.calib_params.inner_radius_mm = 23.875;
        app.calib_params.outer_radius_mm = 57.925;
        app.calib_params.pitch_linear = 0.000012;
        app.calib_session.fine_rms_mm = Some(0.012);
        app.calib_session.accept_parameters(app.calib_params.clone());
        app.save_calibration_session_file(&sess_path);

        // Mutate state then reload session
        app.calib_gen_params = disc_core::DiscParameters::default_cd();
        app.calib_params = disc_core::DiscParameters::default_cd();
        app.calib_session = disc_core::solver::CalibrationSession::default();
        app.load_calibration_session_file(&ctx, &sess_path);
        assert_eq!(app.calib_session.pattern, CalibrationPattern::Fine);
        assert_eq!(app.calib_gen_params.family, DiscFamily::Dvd);
        assert_eq!(app.calib_gen_params.total_sectors, 2_297_888);
        assert_eq!(
            app.calib_gen_params.dvd_read_compatibility,
            disc_core::DvdReadCompatibilityMode::WriteSafeStrong
        );
        assert_eq!(
            app.calib_session.fine_ring_radii_mm,
            vec![25.5, 29.5, 33.5, 37.5]
        );
        assert_eq!(app.calib_params.inner_radius_mm, 23.875);
        assert_eq!(app.calib_params.outer_radius_mm, 57.925);
        assert_eq!(app.calib_params.pitch_linear, 0.000012);
        assert_ne!(app.calib_params, app.calib_gen_params);

        let mut legacy_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&sess_path).unwrap()).unwrap();
        let object = legacy_json.as_object_mut().unwrap();
        object.remove("calibrated_pattern");
        object.remove("calibrated_parameters");
        let legacy_path = dir.join("legacy.calib.json");
        std::fs::write(&legacy_path, serde_json::to_vec_pretty(&legacy_json).unwrap()).unwrap();
        app.calib_params = disc_core::DiscParameters::default_cd();
        app.load_calibration_session_file(&ctx, &legacy_path);
        assert!(app.calib_session.accepted_parameters().is_none());
        assert_eq!(app.calib_params, app.calib_gen_params);
        let _ = std::fs::remove_dir_all(&dir);

        // apply_calib_params_to_target propagates Boundary/Fine radii, c1..c3 and sectors to calib_gen_params
        app.calib_params.inner_radius_mm = 23.961;
        app.calib_params.outer_radius_mm = 58.042;
        app.calib_params.pitch_linear = -3.1e-5;
        app.calib_params.pitch_quadratic = 4.2e-5;
        app.calib_params.pitch_cubic = -2.0e-5;
        app.calib_params.total_sectors = 2_297_888;
        app.calib_params.usable_sectors = 2_297_888;
        app.apply_calib_params_to_target();
        assert!((app.calib_gen_params.inner_radius_mm - 23.961).abs() < 1e-9);
        assert!((app.calib_gen_params.outer_radius_mm - 58.042).abs() < 1e-9);
        assert!((app.calib_gen_params.pitch_linear + 3.1e-5).abs() < 1e-12);
        assert!((app.calib_gen_params.pitch_quadratic - 4.2e-5).abs() < 1e-12);
        assert!((app.calib_gen_params.pitch_cubic + 2.0e-5).abs() < 1e-12);
        assert_eq!(app.calib_gen_params.total_sectors, 2_297_888);
    }

    #[test]
    fn test_calibration_stage_invalidation_and_downstream_unlocks() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx, false);

        // Re-solving invalidates the current stage even when the previous solve succeeded.
        for pattern in CalibrationPattern::ALL {
            app.calib_session.pattern = pattern;
            app.calib_session.coarse_rms_mm = Some(0.01);
            app.calib_session.boundary_rms_mm = Some(0.01);
            app.calib_session.fine_rms_mm = Some(0.01);
            app.invalidate_current_calibration_stage();
            match pattern {
                CalibrationPattern::Coarse => assert!(app.calib_session.coarse_rms_mm.is_none()),
                CalibrationPattern::Boundary => {
                    assert!(app.calib_session.boundary_rms_mm.is_none())
                }
                CalibrationPattern::Fine => assert!(app.calib_session.fine_rms_mm.is_none()),
            }
        }

        // Applying a new target invalidates downstream results only: the current stage remains
        // available for the RMS summary and wizard navigation.
        app.calib_session.pattern = CalibrationPattern::Coarse;
        app.calib_session.coarse_rms_mm = Some(0.01);
        app.calib_session.boundary_rms_mm = Some(0.02);
        app.calib_session.fine_rms_mm = Some(0.03);
        app.apply_calib_params_to_target();
        assert!(app.calib_session.coarse_rms_mm.is_some());
        assert!(app.calib_session.boundary_rms_mm.is_none());
        assert!(app.calib_session.fine_rms_mm.is_none());

        app.calib_session.pattern = CalibrationPattern::Boundary;
        app.calib_session.boundary_rms_mm = Some(0.02);
        app.calib_session.fine_rms_mm = Some(0.03);
        app.apply_calib_params_to_target();
        assert!(app.calib_session.boundary_rms_mm.is_some());
        assert!(app.calib_session.fine_rms_mm.is_none());
    }

    #[test]
    fn test_burn_recommendation_application_and_rw_guard() {
        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx, false);
        let entry = BackendBenchmarkEntry {
            label: "test".into(),
            tool: BurnTool::Cdrskin,
            speed_policy: SpeedPolicy::Custom(2.4),
            fifo_mb: 64,
            command_preview: String::new(),
            status: String::new(),
            measured_speed_x: Some(2.4),
            recommended: true,
        };
        app.apply_burn_benchmark_entry(&entry);
        assert_eq!(app.burn_tool, BurnTool::Cdrskin);
        assert_eq!(app.burn_speed_policy, SpeedPolicy::Custom(2.4));
        assert_eq!(app.burn_fifo_mb, 64);
        assert_eq!(app.burn_custom_speed, 2.4);

        app.speed_analysis = Some(SpeedAnalysisReport {
            median_speed_x: 0.7,
            max_speed_x: 0.7,
            mean_ubu_pct: None,
            throttled: true,
            diagnosis: "test".into(),
            recommended_tool: BurnTool::Xorriso,
            recommended_policy: SpeedPolicy::DriveNativeNoFlag,
        });
        assert!(app.apply_speed_analysis_recommendation());
        assert_eq!(app.burn_tool, BurnTool::Xorriso);
        assert_eq!(app.burn_speed_policy, SpeedPolicy::DriveNativeNoFlag);

        let dir = std::env::temp_dir().join(format!("dis_burn_auto_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let preset_path = dir.join("user_presets.json");
        app.preset_store = PresetStore::load_from_path(preset_path.clone());
        app.project.preset_id = "dvd-5-120mm".into();
        assert!(app.auto_select_burn_configuration(DiscFamily::Dvd));
        let saved = PresetStore::load_from_path(preset_path);
        let preset = saved.by_id("dvd-5-120mm").unwrap();
        assert_eq!(preset.preferred_burn_tool.as_deref(), Some("xorriso"));
        assert_eq!(preset.pass_speed_flag, Some(false));
        assert_eq!(preset.burn_fifo_mb, Some(64));
        let _ = std::fs::remove_dir_all(&dir);

        app.media_info = Some(MediaInfo {
            present: true,
            is_rewritable: true,
            bg_format_status: Some("suspended".into()),
            ..Default::default()
        });
        assert!(!app.auto_select_burn_configuration(DiscFamily::Dvd));
        assert_eq!(app.burn_tool, BurnTool::Xorriso);
        assert_eq!(app.burn_speed_policy, SpeedPolicy::DriveNativeNoFlag);
    }

    #[test]
    fn test_project_and_preset_names_get_unique_suffixes() {
        assert_eq!(unique_display_name("DVD", Vec::<String>::new()), "DVD");
        assert_eq!(
            unique_display_name("DVD", vec!["DVD".to_string()]),
            "DVD (2)"
        );
        assert_eq!(
            unique_display_name(
                "DVD",
                vec!["dvd".to_string(), "DVD (2)".to_string()]
            ),
            "DVD (3)"
        );

        let ctx = egui::Context::default();
        let mut app = StudioApp::new_with_ctx(ctx, false);
        app.start_project_with_preset("dvd-5-120mm", tr("Повтор"));
        assert_eq!(app.project.name, tr("Повтор"));
        app.start_project_with_preset("dvd-5-120mm", tr("Повтор"));
        assert_eq!(app.project.name, tr("Повтор (2)"));
        assert_eq!(app.launcher_project_name, tr("Повтор (2)"));
    }
}
