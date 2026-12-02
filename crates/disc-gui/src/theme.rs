use std::path::{Path, PathBuf};
use std::sync::Arc;
use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, Sense, Stroke,
    Visuals,
};
use serde::{Deserialize, Serialize};

use disc_burn::{BurnTool, SpeedPolicy};

use crate::i18n::tr;
use crate::i18n::Language;
use crate::icons::{paint_icon, AppIcon};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemePreset {
    #[default]
    SystemAuto,
    BreezeDark,
    BreezeLight,
    AdwaitaDark,
    AdwaitaLight,
    Nord,
    CatppuccinMocha,
    CatppuccinLatte,
}

impl ThemePreset {
    pub const ALL: [ThemePreset; 8] = [
        ThemePreset::SystemAuto,
        ThemePreset::BreezeDark,
        ThemePreset::BreezeLight,
        ThemePreset::AdwaitaDark,
        ThemePreset::AdwaitaLight,
        ThemePreset::Nord,
        ThemePreset::CatppuccinMocha,
        ThemePreset::CatppuccinLatte,
    ];

    pub fn label_ru(self) -> &'static str {
        match self {
            ThemePreset::SystemAuto => tr("Системная (KDE / GTK)"),
            ThemePreset::BreezeDark => "KDE Breeze Dark",
            ThemePreset::BreezeLight => "KDE Breeze Light",
            ThemePreset::AdwaitaDark => "GNOME Adwaita Dark",
            ThemePreset::AdwaitaLight => "GNOME Adwaita Light",
            ThemePreset::Nord => "Linux Nord",
            ThemePreset::CatppuccinMocha => "Catppuccin Mocha",
            ThemePreset::CatppuccinLatte => "Catppuccin Latte",
        }
    }
}

mod burn_tool_serde {
    use disc_burn::BurnTool;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(val: &BurnTool, s: S) -> Result<S::Ok, S::Error> {
        let name = match val {
            BurnTool::Auto => "auto",
            BurnTool::Growisofs => "growisofs",
            BurnTool::Cdrskin => "cdrskin",
            BurnTool::Xorriso => "xorriso",
        };
        s.serialize_str(name)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BurnTool, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "growisofs" => BurnTool::Growisofs,
            "cdrskin" => BurnTool::Cdrskin,
            "xorriso" => BurnTool::Xorriso,
            _ => BurnTool::Auto,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme: ThemePreset,
    pub language: Language,
    pub show_guides: bool,
    pub show_transform_box: bool,
    pub show_loupe: bool,
    pub show_advanced: bool,
    pub auto_eject: bool,
    pub burn_fifo_mb: u32,
    pub speed_policy: SpeedPolicy,
    pub left_panel_width: f32,
    pub right_panel_width: f32,
    pub calib_left_width: f32,
    #[serde(with = "burn_tool_serde")]
    pub default_burn_tool: BurnTool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemePreset::SystemAuto,
            language: Language::system(),
            show_guides: true,
            show_transform_box: true,
            show_loupe: true,
            show_advanced: false,
            auto_eject: false,
            burn_fifo_mb: 32,
            speed_policy: SpeedPolicy::OptimalForArt,
            left_panel_width: 292.0,
            right_panel_width: 312.0,
            calib_left_width: 335.0,
            default_burn_tool: BurnTool::Auto,
        }
    }
}

impl AppSettings {
    pub fn prefs_path() -> Option<PathBuf> {
        std::env::var_os("HOME").map(|h| {
            PathBuf::from(h)
                .join(".config")
                .join("disc-image-studio")
                .join("app_settings.json")
        })
    }

    pub fn load() -> Self {
        Self::prefs_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(p) = Self::prefs_path() {
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string_pretty(self) {
                let _ = std::fs::write(p, json);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub bg_main: Color32,
    pub bg_card: Color32,
    pub bg_elevated: Color32,
    pub bg_log: Color32,
    pub border: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub text_primary: Color32,
    pub text_muted: Color32,
    pub canvas_bg: Color32,
    pub disc_body: Color32,
    pub disc_hole: Color32,
    pub disc_inactive: Color32,
}

fn detect_linux_system_theme() -> (bool, Option<Color32>) {
    let config_dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));

    let mut is_dark = true;
    let mut accent = None;

    if let Some(cfg) = config_dir {
        // 1. KDE Plasma kdeglobals
        if let Ok(raw) = std::fs::read_to_string(cfg.join("kdeglobals")) {
            let mut section = String::new();
            for line in raw.lines().map(str::trim) {
                if line.starts_with('[') && line.ends_with(']') {
                    section = line[1..line.len() - 1].to_string();
                } else if let Some((k, v)) = line.split_once('=') {
                    let key = k.trim();
                    let val = v.trim();
                    if key.eq_ignore_ascii_case("ColorScheme") {
                        let low = val.to_ascii_lowercase();
                        if low.contains("light") || low == "breeze" {
                            is_dark = false;
                        } else if low.contains("dark") {
                            is_dark = true;
                        }
                    } else if section == "Colors:Window" && key == "BackgroundNormal" {
                        if let Some(c) = parse_rgb_triplet(val) {
                            let lum = (0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32) / 255.0;
                            is_dark = lum < 0.5;
                        }
                    } else if (section == "Colors:Selection" && key == "BackgroundNormal")
                        || (section == "General" && key == "AccentColor")
                    {
                        if let Some(c) = parse_rgb_triplet(val) {
                            accent = Some(c);
                        }
                    }
                }
            }
            return (is_dark, accent);
        }

        // 2. GTK 3/4 settings.ini
        for sub in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
            if let Ok(raw) = std::fs::read_to_string(cfg.join(sub)) {
                for line in raw.lines().map(str::trim) {
                    if let Some((k, v)) = line.split_once('=') {
                        let key = k.trim();
                        let val = v.trim().to_ascii_lowercase();
                        if key == "gtk-application-prefer-dark-theme" {
                            is_dark = val == "1" || val == "true";
                        } else if key == "gtk-theme-name" {
                            if val.contains("dark") {
                                is_dark = true;
                            } else if val.contains("light") {
                                is_dark = false;
                            }
                        }
                    }
                }
                return (is_dark, accent);
            }
        }
    }

    (is_dark, accent)
}

fn parse_rgb_triplet(s: &str) -> Option<Color32> {
    let mut parts = s.split(',').filter_map(|p| p.trim().parse::<u8>().ok());
    let r = parts.next()?;
    let g = parts.next()?;
    let b = parts.next()?;
    Some(Color32::from_rgb(r, g, b))
}

impl ThemePalette {
    pub fn for_preset(preset: ThemePreset) -> Self {
        match preset {
            ThemePreset::SystemAuto => {
                let (dark, sys_accent) = detect_linux_system_theme();
                let mut p = if dark {
                    Self::for_preset(ThemePreset::BreezeDark)
                } else {
                    Self::for_preset(ThemePreset::BreezeLight)
                };
                if let Some(acc) = sys_accent {
                    p.accent = acc;
                    p.accent_soft = Color32::from_rgba_unmultiplied(acc.r(), acc.g(), acc.b(), 48);
                }
                p
            }
            ThemePreset::BreezeDark => Self {
                is_dark: true,
                bg_main: Color32::from_rgb(27, 30, 32),
                bg_card: Color32::from_rgb(35, 38, 41),
                bg_elevated: Color32::from_rgb(45, 49, 54),
                bg_log: Color32::from_rgb(18, 20, 22),
                border: Color32::from_rgb(66, 73, 81),
                accent: Color32::from_rgb(61, 174, 233),
                accent_soft: Color32::from_rgb(30, 74, 102),
                success: Color32::from_rgb(39, 174, 96),
                warning: Color32::from_rgb(246, 116, 0),
                danger: Color32::from_rgb(218, 68, 83),
                text_primary: Color32::from_rgb(239, 240, 241),
                text_muted: Color32::from_rgb(161, 169, 177),
                canvas_bg: Color32::from_rgb(17, 19, 21),
                disc_body: Color32::from_rgb(41, 45, 50),
                disc_hole: Color32::from_rgb(17, 19, 21),
                disc_inactive: Color32::from_rgba_unmultiplied(20, 22, 26, 155),
            },
            ThemePreset::BreezeLight => Self {
                is_dark: false,
                bg_main: Color32::from_rgb(239, 240, 241),
                bg_card: Color32::from_rgb(252, 252, 252),
                bg_elevated: Color32::from_rgb(227, 229, 231),
                bg_log: Color32::from_rgb(246, 247, 248),
                border: Color32::from_rgb(189, 195, 199),
                accent: Color32::from_rgb(41, 128, 185),
                accent_soft: Color32::from_rgb(209, 232, 248),
                success: Color32::from_rgb(21, 128, 61),
                warning: Color32::from_rgb(180, 83, 9),
                danger: Color32::from_rgb(214, 31, 78),
                text_primary: Color32::from_rgb(35, 38, 41),
                text_muted: Color32::from_rgb(100, 108, 115),
                canvas_bg: Color32::from_rgb(221, 224, 228),
                disc_body: Color32::from_rgb(255, 255, 255),
                disc_hole: Color32::from_rgb(221, 224, 228),
                disc_inactive: Color32::from_rgba_unmultiplied(205, 210, 218, 155),
            },
            ThemePreset::AdwaitaDark => Self {
                is_dark: true,
                bg_main: Color32::from_rgb(30, 30, 30),
                bg_card: Color32::from_rgb(42, 42, 42),
                bg_elevated: Color32::from_rgb(54, 54, 54),
                bg_log: Color32::from_rgb(20, 20, 20),
                border: Color32::from_rgb(72, 72, 72),
                accent: Color32::from_rgb(53, 132, 228),
                accent_soft: Color32::from_rgb(30, 62, 102),
                success: Color32::from_rgb(46, 194, 126),
                warning: Color32::from_rgb(229, 165, 10),
                danger: Color32::from_rgb(237, 51, 59),
                text_primary: Color32::from_rgb(245, 245, 245),
                text_muted: Color32::from_rgb(166, 166, 166),
                canvas_bg: Color32::from_rgb(18, 18, 18),
                disc_body: Color32::from_rgb(48, 48, 48),
                disc_hole: Color32::from_rgb(18, 18, 18),
                disc_inactive: Color32::from_rgba_unmultiplied(18, 18, 18, 160),
            },
            ThemePreset::AdwaitaLight => Self {
                is_dark: false,
                bg_main: Color32::from_rgb(246, 245, 244),
                bg_card: Color32::from_rgb(255, 255, 255),
                bg_elevated: Color32::from_rgb(235, 235, 235),
                bg_log: Color32::from_rgb(250, 250, 250),
                border: Color32::from_rgb(205, 205, 205),
                accent: Color32::from_rgb(28, 113, 216),
                accent_soft: Color32::from_rgb(214, 230, 250),
                success: Color32::from_rgb(38, 162, 105),
                warning: Color32::from_rgb(181, 105, 0),
                danger: Color32::from_rgb(192, 28, 40),
                text_primary: Color32::from_rgb(36, 36, 36),
                text_muted: Color32::from_rgb(106, 106, 106),
                canvas_bg: Color32::from_rgb(228, 228, 228),
                disc_body: Color32::from_rgb(255, 255, 255),
                disc_hole: Color32::from_rgb(228, 228, 228),
                disc_inactive: Color32::from_rgba_unmultiplied(212, 212, 212, 155),
            },
            ThemePreset::Nord => Self {
                is_dark: true,
                bg_main: Color32::from_rgb(46, 52, 64),
                bg_card: Color32::from_rgb(59, 66, 82),
                bg_elevated: Color32::from_rgb(67, 76, 94),
                bg_log: Color32::from_rgb(36, 41, 51),
                border: Color32::from_rgb(76, 86, 106),
                accent: Color32::from_rgb(136, 192, 208),
                accent_soft: Color32::from_rgb(55, 80, 96),
                success: Color32::from_rgb(163, 190, 140),
                warning: Color32::from_rgb(235, 203, 139),
                danger: Color32::from_rgb(191, 97, 106),
                text_primary: Color32::from_rgb(236, 239, 244),
                text_muted: Color32::from_rgb(165, 174, 192),
                canvas_bg: Color32::from_rgb(34, 39, 49),
                disc_body: Color32::from_rgb(59, 66, 82),
                disc_hole: Color32::from_rgb(34, 39, 49),
                disc_inactive: Color32::from_rgba_unmultiplied(36, 41, 51, 155),
            },
            ThemePreset::CatppuccinMocha => Self {
                is_dark: true,
                bg_main: Color32::from_rgb(30, 30, 46),
                bg_card: Color32::from_rgb(36, 39, 58),
                bg_elevated: Color32::from_rgb(49, 50, 68),
                bg_log: Color32::from_rgb(24, 24, 37),
                border: Color32::from_rgb(69, 71, 90),
                accent: Color32::from_rgb(137, 180, 250),
                accent_soft: Color32::from_rgb(52, 70, 108),
                success: Color32::from_rgb(166, 227, 161),
                warning: Color32::from_rgb(249, 226, 175),
                danger: Color32::from_rgb(243, 139, 168),
                text_primary: Color32::from_rgb(205, 214, 244),
                text_muted: Color32::from_rgb(166, 173, 200),
                canvas_bg: Color32::from_rgb(17, 17, 27),
                disc_body: Color32::from_rgb(49, 50, 68),
                disc_hole: Color32::from_rgb(17, 17, 27),
                disc_inactive: Color32::from_rgba_unmultiplied(24, 24, 37, 160),
            },
            ThemePreset::CatppuccinLatte => Self {
                is_dark: false,
                bg_main: Color32::from_rgb(239, 241, 245),
                bg_card: Color32::from_rgb(255, 255, 255),
                bg_elevated: Color32::from_rgb(230, 233, 239),
                bg_log: Color32::from_rgb(244, 246, 250),
                border: Color32::from_rgb(188, 192, 204),
                accent: Color32::from_rgb(30, 102, 245),
                accent_soft: Color32::from_rgb(212, 224, 252),
                success: Color32::from_rgb(64, 160, 43),
                warning: Color32::from_rgb(223, 142, 29),
                danger: Color32::from_rgb(210, 15, 57),
                text_primary: Color32::from_rgb(76, 79, 105),
                text_muted: Color32::from_rgb(108, 111, 133),
                canvas_bg: Color32::from_rgb(220, 224, 232),
                disc_body: Color32::from_rgb(255, 255, 255),
                disc_hole: Color32::from_rgb(220, 224, 232),
                disc_inactive: Color32::from_rgba_unmultiplied(204, 208, 218, 155),
            },
        }
    }
}

pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    const SANS_CANDIDATES: &[&str] = &[
        "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf",
        "/usr/share/fonts/liberation-sans-fonts/LiberationSans-Regular.ttf",
        "/usr/share/fonts/gnu-free/FreeSans.ttf",
        "/usr/share/fonts/google-droid-sans-fonts/DroidSans.ttf",
    ];
    for path in SANS_CANDIDATES {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("system_sans".into(), Arc::new(FontData::from_owned(bytes)));
            if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
                list.insert(0, "system_sans".into());
            }
            break;
        }
    }

    const MONO_CANDIDATES: &[&str] = &[
        "/usr/share/fonts/google-noto-vf/NotoSansMono[wght].ttf",
        "/usr/share/fonts/adwaita-mono-fonts/AdwaitaMono-Regular.ttf",
        "/usr/share/fonts/liberation-mono-fonts/LiberationMono-Regular.ttf",
    ];
    for path in MONO_CANDIDATES {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("system_mono".into(), Arc::new(FontData::from_owned(bytes)));
            if let Some(list) = fonts.families.get_mut(&FontFamily::Monospace) {
                list.insert(0, "system_mono".into());
            }
            break;
        }
    }

    ctx.set_fonts(fonts);
}

pub fn apply_theme(ctx: &egui::Context, preset: ThemePreset) {
    let pal = ThemePalette::for_preset(preset);
    let mut visuals = if pal.is_dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.window_fill = pal.bg_card;
    visuals.panel_fill = pal.bg_main;
    visuals.faint_bg_color = pal.bg_card;
    visuals.extreme_bg_color = pal.bg_log;
    visuals.selection.bg_fill = pal.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0_f32, pal.accent);
    visuals.widgets.noninteractive.bg_fill = pal.bg_card;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.inactive.bg_fill = pal.bg_elevated;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.hovered.bg_fill = if pal.is_dark {
        pal.bg_elevated.gamma_multiply(1.25)
    } else {
        Color32::from_rgb(220, 226, 236)
    };
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.accent);
    visuals.widgets.active.bg_fill = pal.accent_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, pal.accent);
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(7.0, 6.0);
    style.spacing.button_padding = egui::vec2(9.0, 5.0);
    style.spacing.interact_size.y = 25.0;
    for (text_style, size) in [
        (egui::TextStyle::Body, 15.0),
        (egui::TextStyle::Button, 14.5),
        (egui::TextStyle::Small, 12.0),
        (egui::TextStyle::Heading, 20.0),
    ] {
        style.text_styles.insert(text_style, egui::FontId::proportional(size));
    }
    style
        .text_styles
        .insert(egui::TextStyle::Monospace, egui::FontId::monospace(13.0));
    ctx.set_style(style);
}

pub fn section_card(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    title: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(11))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if !title.is_empty() {
                ui.label(
                    egui::RichText::new(title)
                        .strong()
                        .size(13.5)
                        .color(pal.accent),
                );
                ui.add_space(3.0);
            }
            add_contents(ui);
        });
}

pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 28);
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, color))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(11.5).strong().color(color));
        });
}

/// Concise basename file pill with full filesystem path in tooltip (avoids ugly wide path inputs).
pub fn file_chip(ui: &mut egui::Ui, pal: &ThemePalette, path: &str, empty_label: &str) {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        badge(ui, empty_label, pal.text_muted);
        return;
    }
    let name = Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(trimmed);
    let fill = Color32::from_rgba_unmultiplied(pal.accent.r(), pal.accent.g(), pal.accent.b(), 22);
    let resp = egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (icon_r, _) = ui.allocate_exact_size(egui::vec2(13.0, 13.0), Sense::hover());
                paint_icon(ui.painter(), icon_r, AppIcon::Presets, pal.accent);
                ui.label(egui::RichText::new(name).size(12.0));
            });
        })
        .response;
    resp.on_hover_text(trimmed);
}

/// Prominent step-progression CTA button: muted when incomplete, bright green/accent when `ready` is true!
pub fn next_step_button(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    ready: bool,
    label: &str,
) -> egui::Response {
    let fill = if ready {
        pal.success
    } else {
        pal.bg_elevated
    };
    let text_col = if ready {
        Color32::from_rgb(12, 18, 14)
    } else {
        pal.text_muted
    };
    let stroke_col = if ready { pal.success } else { pal.border };
    let font_id = egui::FontId::proportional(13.0);
    let w = ui.available_width().max(180.0);
    let wrap_w = (w - 34.0).max(120.0);
    let galley = ui
        .painter()
        .layout(label.to_string(), font_id, text_col, wrap_w);
    let h = (galley.size().y + 16.0).max(36.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover_boost = if resp.hovered() { 1.1 } else { 1.0 };
        let bg = if ready {
            Color32::from_rgb(
                ((fill.r() as f32) * hover_boost).min(255.0) as u8,
                ((fill.g() as f32) * hover_boost).min(255.0) as u8,
                ((fill.b() as f32) * hover_boost).min(255.0) as u8,
            )
        } else if resp.hovered() {
            pal.bg_card
        } else {
            fill
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(7),
            bg,
            Stroke::new(1.5_f32, stroke_col),
            egui::StrokeKind::Inside,
        );
        let text_pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5 - 9.0,
            rect.center().y - galley.size().y * 0.5,
        );
        let arrow_rect = egui::Rect::from_center_size(
            egui::pos2(text_pos.x + galley.size().x + 12.0, rect.center().y),
            egui::vec2(14.0, 14.0),
        );
        ui.painter().galley(text_pos, galley, text_col);
        paint_icon(ui.painter(), arrow_rect, AppIcon::ArrowRight, text_col);
    }
    resp
}

/// Renders `N` explicit vertical (`top_down`) columns side by side with interactive draggable dividers!
pub fn split_columns_draggable<const N: usize>(
    ui: &mut egui::Ui,
    widths: [f32; N],
    gap: f32,
    pal: &ThemePalette,
    id_prefix: &str,
    mut on_drag: impl FnMut(usize, f32),
    mut render_col: impl FnMut(usize, &mut egui::Ui),
) {
    let top_left = ui.cursor().min;
    let avail_h = ui.available_height().max(220.0);
    let total_w: f32 = widths.iter().sum::<f32>() + gap * (N.saturating_sub(1) as f32);
    let mut x = top_left.x;
    let mut max_bottom = top_left.y;

    for (idx, &raw_w) in widths.iter().enumerate() {
        let w = raw_w.max(80.0);
        let col_rect = egui::Rect::from_min_size(
            egui::Pos2::new(x, top_left.y),
            egui::vec2(w, avail_h),
        );
        let mut col_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(col_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        col_ui.set_width(w);
        col_ui.set_max_width(w);
        col_ui.set_clip_rect(col_rect.intersect(ui.clip_rect()));
        render_col(idx, &mut col_ui);
        max_bottom = max_bottom.max(col_ui.min_rect().bottom());
        x += w;

        if idx + 1 < N {
            let div_rect = egui::Rect::from_min_size(
                egui::Pos2::new(x, top_left.y),
                egui::vec2(gap, avail_h),
            );
            let div_id = ui.make_persistent_id(format!("{}_div_{}", id_prefix, idx));
            let resp = ui.interact(div_rect, div_id, Sense::drag());
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
            if resp.dragged() {
                on_drag(idx, resp.drag_delta().x);
            }
            let div_x = x + gap * 0.5;
            let stroke_col = if resp.dragged() || resp.hovered() {
                pal.accent
            } else {
                pal.border
            };
            let stroke_w = if resp.dragged() || resp.hovered() { 2.5_f32 } else { 1.0_f32 };
            ui.painter().line_segment(
                [
                    egui::Pos2::new(div_x, top_left.y + 4.0),
                    egui::Pos2::new(div_x, top_left.y + avail_h - 4.0),
                ],
                Stroke::new(stroke_w, stroke_col),
            );
            x += gap;
        }
    }

    let used_rect = egui::Rect::from_min_max(
        top_left,
        egui::Pos2::new(top_left.x + total_w, max_bottom.max(top_left.y + avail_h)),
    );
    ui.advance_cursor_after_rect(used_rect);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_split_columns_stacks_vertically_and_separates_columns() {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };

        let mut col0_row1 = egui::Rect::NOTHING;
        let mut col0_row2 = egui::Rect::NOTHING;
        let mut col2_row1 = egui::Rect::NOTHING;
        let mut col2_row2 = egui::Rect::NOTHING;
        let pal = ThemePalette::for_preset(ThemePreset::BreezeDark);

        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                split_columns_draggable(
                    ui,
                    [300.0, 500.0, 320.0],
                    10.0,
                    &pal,
                    "test_split",
                    |_, _| {},
                    |col, ui| match col {
                        0 => {
                            col0_row1 = ui.label("Left Card 1").rect;
                            col0_row2 = ui.label("Left Card 2").rect;
                        }
                        1 => {
                            ui.label("Center Editor");
                        }
                        _ => {
                            col2_row1 = ui.label("Right Card 1").rect;
                            col2_row2 = ui.label("Right Card 2").rect;
                        }
                    },
                );
            });
        });

        assert!(col0_row2.top() >= col0_row1.bottom());
        assert!(col2_row2.top() >= col2_row1.bottom());
        assert!(col2_row1.left() >= col0_row1.right() + 500.0);
    }

    #[test]
    fn test_linux_palettes_distinct_light_and_dark() {
        let dark = ThemePalette::for_preset(ThemePreset::BreezeDark);
        let light = ThemePalette::for_preset(ThemePreset::BreezeLight);
        assert!(dark.is_dark);
        assert!(!light.is_dark);
        assert_ne!(dark.bg_main, light.bg_main);
    }

    #[test]
    fn test_advanced_settings_default_off_and_survive_roundtrip() {
        let mut settings = AppSettings::default();
        assert!(!settings.show_advanced);
        settings.show_advanced = true;
        settings.language = Language::English;
        let encoded = serde_json::to_string(&settings).unwrap();
        let restored = serde_json::from_str::<AppSettings>(&encoded).unwrap();
        assert!(restored.show_advanced);
        assert_eq!(restored.language, Language::English);

        let mut legacy: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        let object = legacy.as_object_mut().unwrap();
        object.remove("show_advanced");
        object.remove("language");
        let legacy = serde_json::from_value::<AppSettings>(legacy).unwrap();
        assert!(!legacy.show_advanced);
        assert_eq!(legacy.language, Language::system());
    }
}
