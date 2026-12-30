//! Shared native GUI shell for all 10 Vellum Suite applications.
//! Provides consistent Light/Dark themes, customizable accent colors,
//! top header bars, status bars, offline badge, native file dialogs, and
//! lightweight vector chart drawing primitives.

use eframe::egui;
use std::path::PathBuf;
use vellum_core::{ColorRgba, SuitePreferences, ThemeMode};

pub fn to_egui_color(c: ColorRgba) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

pub fn from_egui_color(c: egui::Color32) -> ColorRgba {
    ColorRgba::rgba(c.r(), c.g(), c.b(), c.a())
}

/// Applies the shared Vellum Suite visual language (Light or Dark + accent).
pub fn apply_vellum_theme(ctx: &egui::Context, mode: ThemeMode, accent: ColorRgba) {
    let mut visuals = match mode {
        ThemeMode::Light => egui::Visuals::light(),
        ThemeMode::Dark => egui::Visuals::dark(),
    };
    let acc = to_egui_color(accent);
    visuals.selection.bg_fill = acc.linear_multiply(0.28);
    visuals.selection.stroke = egui::Stroke::new(1.0, acc);
    visuals.hyperlink_color = acc;
    visuals.widgets.active.bg_fill = acc;
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0, egui::Color32::WHITE);
    visuals.corner_radius = egui::CornerRadius::same(4);
    ctx.set_visuals(visuals);
}

/// Renders the consistent Vellum Suite app header with brand mark, title,
/// offline badge, theme toggle, and accent selector.
pub fn draw_app_header(
    ui: &mut egui::Ui,
    app_name: &str,
    doc_title: &str,
    dirty: bool,
    prefs: &mut SuitePreferences,
    accent: ColorRgba,
) -> bool {
    let mut theme_changed = false;
    ui.horizontal(|ui| {
        let acc = to_egui_color(accent);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 4.0, acc);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "V",
            egui::FontId::proportional(13.0),
            egui::Color32::WHITE,
        );
        ui.strong(app_name);
        ui.separator();
        let label = if dirty {
            format!("{doc_title} *")
        } else {
            doc_title.to_string()
        };
        ui.label(label);

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let icon = match prefs.theme {
                ThemeMode::Light => "Dark",
                ThemeMode::Dark => "Light",
            };
            if ui.small_button(icon).clicked() {
                prefs.theme = match prefs.theme {
                    ThemeMode::Light => ThemeMode::Dark,
                    ThemeMode::Dark => ThemeMode::Light,
                };
                let _ = prefs.save();
                theme_changed = true;
            }
            ui.colored_label(egui::Color32::from_rgb(22, 163, 74), "OFFLINE");
        });
    });
    theme_changed
}

/// Renders a compact bottom status bar.
pub fn draw_status_bar(ui: &mut egui::Ui, left: &str, right: &str) {
    ui.horizontal(|ui| {
        ui.small(left);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.small(right);
        });
    });
}

/// Lightweight bar chart widget drawn with pure egui painter commands.
pub fn draw_bar_chart(
    ui: &mut egui::Ui,
    title: &str,
    data: &[(String, f64)],
    accent: ColorRgba,
    height: f32,
) {
    ui.strong(title);
    let desired = egui::vec2(ui.available_width().max(220.0), height);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let bg = if ui.visuals().dark_mode {
        egui::Color32::from_rgb(24, 30, 40)
    } else {
        egui::Color32::from_rgb(248, 250, 252)
    };
    painter.rect_filled(rect, 6.0, bg);
    if data.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No data",
            egui::FontId::proportional(12.0),
            ui.visuals().weak_text_color(),
        );
        return;
    }
    let max_val = data
        .iter()
        .map(|(_, v)| v.abs())
        .fold(0.0f64, f64::max)
        .max(1.0);
    let pad = 28.0;
    let chart_w = (rect.width() - pad * 2.0).max(10.0);
    let chart_h = (rect.height() - pad * 2.0).max(10.0);
    let step = chart_w / data.len() as f32;
    let bar_w = (step * 0.62).max(6.0);
    let acc = to_egui_color(accent);

    for (i, (label, val)) in data.iter().enumerate() {
        let ratio = (val.abs() / max_val) as f32;
        let bh = (chart_h * ratio).max(2.0);
        let x = rect.left() + pad + i as f32 * step + (step - bar_w) * 0.5;
        let y = rect.bottom() - pad - bh;
        let bar_rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(bar_w, bh));
        painter.rect_filled(bar_rect, 3.0, acc);
        let short: String = label.chars().take(8).collect();
        painter.text(
            egui::pos2(x + bar_w * 0.5, rect.bottom() - 10.0),
            egui::Align2::CENTER_CENTER,
            short,
            egui::FontId::proportional(9.5),
            ui.visuals().text_color(),
        );
        painter.text(
            egui::pos2(x + bar_w * 0.5, y - 8.0),
            egui::Align2::CENTER_CENTER,
            format!("{val:.0}"),
            egui::FontId::proportional(9.5),
            ui.visuals().text_color(),
        );
    }
}

/// Native OS open file dialog wrapper.
pub fn pick_open_file(filter_name: &str, extensions: &[&str]) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter(filter_name, extensions)
        .pick_file()
}

/// Native OS save file dialog wrapper.
pub fn pick_save_file(
    filter_name: &str,
    extensions: &[&str],
    default_name: &str,
) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter(filter_name, extensions)
        .set_file_name(default_name)
        .save_file()
}

/// Helper to launch a native eframe app with standard Vellum window sizing.
pub fn run_vellum_app(
    title: &str,
    default_size: [f32; 2],
    app_creator: impl FnOnce(&eframe::CreationContext<'_>) -> Box<dyn eframe::App> + 'static,
) -> eframe::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size(default_size)
            .with_min_inner_size([640.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(title, opts, Box::new(|cc| Ok(app_creator(cc))))
}
