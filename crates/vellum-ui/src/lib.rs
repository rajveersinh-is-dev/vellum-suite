//! Shared native GUI shell for all 10 Vellum Suite applications.
//! Provides consistent Light/Dark themes, customizable accent colors,
//! top header bars, status bars, offline badge, native file dialogs,
//! searchable Command Palette (`Ctrl+K`), and pure-vector chart rendering
//! (Bar, Horizontal Bar, Line, and Pie).

use eframe::egui;
use std::path::PathBuf;
use vellum_core::{ChartKind, ChartSpec, ColorRgba, SuitePreferences, ThemeMode};

pub const ACCENT_PRESETS: &[(&str, ColorRgba)] = &[
    ("Teal", ColorRgba::ACCENT_TEAL),
    ("Blue", ColorRgba::ACCENT_BLUE),
    ("Slate", ColorRgba::ACCENT_SLATE),
    ("Amber", ColorRgba::ACCENT_AMBER),
    ("Plum", ColorRgba::ACCENT_PLUM),
    ("Rose", ColorRgba::ACCENT_ROSE),
];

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
    visuals.window_corner_radius = egui::CornerRadius::same(6);
    visuals.menu_corner_radius = egui::CornerRadius::same(6);
    ctx.set_visuals(visuals);
}

/// Renders the consistent Vellum Suite app header with brand mark, title,
/// offline badge, accent switcher, and theme toggle.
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

/// Searchable Command Palette overlay (returns selected command index, if any).
pub fn draw_command_palette(
    ctx: &egui::Context,
    open: &mut bool,
    query: &mut String,
    commands: &[(&str, &str)],
) -> Option<usize> {
    if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::K)) {
        *open = !*open;
        if *open {
            query.clear();
        }
    }
    if !*open {
        return None;
    }
    let mut picked = None;
    egui::Window::new("Command Palette (Ctrl+K)")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 64.0])
        .fixed_size([420.0, 260.0])
        .show(ctx, |ui| {
            let te = ui.add(
                egui::TextEdit::singleline(query)
                    .hint_text("Type a command...")
                    .desired_width(f32::INFINITY),
            );
            te.request_focus();
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                *open = false;
            }
            ui.separator();
            let q = query.to_lowercase();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (idx, (label, shortcut)) in commands.iter().enumerate() {
                    if !q.is_empty() && !label.to_lowercase().contains(&q) {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        if ui.selectable_label(false, *label).clicked() {
                            picked = Some(idx);
                            *open = false;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.weak(*shortcut);
                        });
                    });
                }
            });
        });
    picked
}

/// Unified pure-vector chart renderer supporting Bar, Horizontal Bar, Line, and Pie.
pub fn draw_chart(ui: &mut egui::Ui, spec: &ChartSpec, height: f32) {
    ui.strong(&spec.title);
    let desired = egui::vec2(ui.available_width().max(220.0), height);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let bg = if ui.visuals().dark_mode {
        egui::Color32::from_rgb(24, 30, 40)
    } else {
        egui::Color32::from_rgb(248, 250, 252)
    };
    painter.rect_filled(rect, 6.0, bg);
    if spec.series.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No data",
            egui::FontId::proportional(12.0),
            ui.visuals().weak_text_color(),
        );
        return;
    }

    let max_val = spec
        .series
        .iter()
        .map(|(_, v)| v.abs())
        .fold(0.0f64, f64::max)
        .max(1.0);
    let acc = to_egui_color(spec.accent);
    let pad = 28.0;
    let chart_w = (rect.width() - pad * 2.0).max(10.0);
    let chart_h = (rect.height() - pad * 2.0).max(10.0);

    match spec.kind {
        ChartKind::Bar => {
            let step = chart_w / spec.series.len() as f32;
            let bar_w = (step * 0.62).max(6.0);
            for (i, (label, val)) in spec.series.iter().enumerate() {
                let bh = ((val.abs() / max_val) as f32 * chart_h).max(2.0);
                let x = rect.left() + pad + i as f32 * step + (step - bar_w) * 0.5;
                let y = rect.bottom() - pad - bh;
                painter.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(bar_w, bh)),
                    3.0,
                    acc,
                );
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
        ChartKind::HorizontalBar => {
            let step = chart_h / spec.series.len() as f32;
            let bh = (step * 0.62).max(6.0);
            for (i, (label, val)) in spec.series.iter().enumerate() {
                let bw = ((val.abs() / max_val) as f32 * (chart_w - 64.0)).max(2.0);
                let y = rect.top() + pad + i as f32 * step + (step - bh) * 0.5;
                let short: String = label.chars().take(8).collect();
                painter.text(
                    egui::pos2(rect.left() + 8.0, y + bh * 0.5),
                    egui::Align2::LEFT_CENTER,
                    short,
                    egui::FontId::proportional(9.5),
                    ui.visuals().text_color(),
                );
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(rect.left() + 68.0, y),
                        egui::vec2(bw, bh),
                    ),
                    3.0,
                    acc,
                );
            }
        }
        ChartKind::Line => {
            let n = spec.series.len();
            let step = if n > 1 {
                chart_w / (n - 1) as f32
            } else {
                chart_w
            };
            let mut prev = None;
            for (i, (_, val)) in spec.series.iter().enumerate() {
                let px = rect.left() + pad + i as f32 * step;
                let py = rect.bottom() - pad - ((val.abs() / max_val) as f32 * chart_h);
                let p = egui::pos2(px, py);
                if let Some(lp) = prev {
                    painter.line_segment([lp, p], egui::Stroke::new(2.0, acc));
                }
                painter.circle_filled(p, 3.5, acc);
                prev = Some(p);
            }
        }
        ChartKind::Pie => {
            let total: f64 = spec
                .series
                .iter()
                .map(|(_, v)| v.abs())
                .sum::<f64>()
                .max(1.0);
            let center = egui::pos2(rect.left() + rect.height() * 0.5, rect.center().y);
            let radius = (rect.height() * 0.36).max(24.0);
            let palette = [
                acc,
                egui::Color32::from_rgb(37, 99, 235),
                egui::Color32::from_rgb(217, 119, 6),
                egui::Color32::from_rgb(124, 58, 237),
                egui::Color32::from_rgb(225, 29, 72),
                egui::Color32::from_rgb(22, 163, 74),
            ];
            let mut start_angle = 0.0f32;
            for (i, (lbl, val)) in spec.series.iter().enumerate() {
                let frac = (val.abs() / total) as f32;
                let sweep = frac * std::f32::consts::TAU;
                let segs = ((sweep / 0.12).ceil() as usize).max(3);
                let mut pts = vec![center];
                for s in 0..=segs {
                    let a = start_angle + sweep * (s as f32 / segs as f32);
                    pts.push(egui::pos2(
                        center.x + a.cos() * radius,
                        center.y + a.sin() * radius,
                    ));
                }
                let col = palette[i % palette.len()];
                painter.add(egui::Shape::convex_polygon(pts, col, egui::Stroke::NONE));
                start_angle += sweep;
                let ly = rect.top() + 18.0 + i as f32 * 16.0;
                if ly < rect.bottom() - 8.0 {
                    let lx = rect.left() + rect.height() + 8.0;
                    painter.rect_filled(
                        egui::Rect::from_min_size(egui::pos2(lx, ly - 5.0), egui::vec2(10.0, 10.0)),
                        2.0,
                        col,
                    );
                    let short: String = lbl.chars().take(12).collect();
                    painter.text(
                        egui::pos2(lx + 14.0, ly),
                        egui::Align2::LEFT_CENTER,
                        format!("{short} ({:.0}%)", frac * 100.0),
                        egui::FontId::proportional(10.0),
                        ui.visuals().text_color(),
                    );
                }
            }
        }
    }
}

/// Convenience wrapper for bar charts.
pub fn draw_bar_chart(
    ui: &mut egui::Ui,
    title: &str,
    data: &[(String, f64)],
    accent: ColorRgba,
    height: f32,
) {
    draw_chart(
        ui,
        &ChartSpec {
            title: title.to_string(),
            kind: ChartKind::Bar,
            series: data.to_vec(),
            accent,
        },
        height,
    );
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
