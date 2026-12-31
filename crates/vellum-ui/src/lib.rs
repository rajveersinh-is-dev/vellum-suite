//! Shared native GUI shell for all 10 Vellum Suite applications.
//! Provides consistent Light/Dark themes, customizable accent colors,
//! top header bars, status bars, offline badge, native file dialogs,
//! searchable Command Palette (`Ctrl+K`), WCAG contrast helpers, inline
//! status/toast indicators, and pure-vector chart rendering
//! (Bar, Horizontal Bar, Line, and Pie).

use eframe::egui;
use std::path::PathBuf;
use vellum_core::{ChartKind, ChartSpec, ColorRgba, SuitePreferences, ThemeMode};

pub mod raster;
pub use raster::*;

pub const ACCENT_PRESETS: &[(&str, ColorRgba)] = &[
    ("Teal", ColorRgba::ACCENT_TEAL),
    ("Blue", ColorRgba::ACCENT_BLUE),
    ("Slate", ColorRgba::ACCENT_SLATE),
    ("Amber", ColorRgba::ACCENT_AMBER),
    ("Plum", ColorRgba::ACCENT_PLUM),
    ("Rose", ColorRgba::ACCENT_ROSE),
];

const NEGATIVE_ROSE: egui::Color32 = egui::Color32::from_rgb(225, 29, 72);
const OFFLINE_GREEN: egui::Color32 = egui::Color32::from_rgb(22, 163, 74);
const ERROR_RED_DARK: egui::Color32 = egui::Color32::from_rgb(248, 113, 113);
const ERROR_RED_LIGHT: egui::Color32 = egui::Color32::from_rgb(185, 28, 28);

pub fn to_egui_color(c: ColorRgba) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

pub fn from_egui_color(c: egui::Color32) -> ColorRgba {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    ColorRgba::rgba(r, g, b, a)
}

fn srgb_to_linear(channel: u8) -> f32 {
    let s = channel as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// Computes a WCAG-compliant high-contrast ink color (dark slate or white)
/// for text or icons placed over `bg`.
pub fn contrasting_ink(bg: ColorRgba) -> egui::Color32 {
    let lum = 0.2126 * srgb_to_linear(bg.r)
        + 0.7152 * srgb_to_linear(bg.g)
        + 0.0722 * srgb_to_linear(bg.b);
    let contrast_white = 1.05 / (lum + 0.05);
    let dark_lum =
        0.2126 * srgb_to_linear(15) + 0.7152 * srgb_to_linear(23) + 0.0722 * srgb_to_linear(42);
    let contrast_dark = (lum + 0.05) / (dark_lum + 0.05);
    if contrast_dark > contrast_white {
        egui::Color32::from_rgb(15, 23, 42)
    } else {
        egui::Color32::WHITE
    }
}

/// Renders a compact inline status or error indicator (toast-style) with
/// subtle tinted background and contrasting text.
pub fn draw_toast_or_status(ui: &mut egui::Ui, message: &str, is_error: bool) {
    if message.is_empty() {
        return;
    }
    let dark = ui.visuals().dark_mode;
    let (fg, bg, border) = if is_error {
        let fg = if dark {
            ERROR_RED_DARK
        } else {
            ERROR_RED_LIGHT
        };
        let bg = egui::Color32::from_rgba_unmultiplied(225, 29, 72, if dark { 38 } else { 22 });
        let border =
            egui::Color32::from_rgba_unmultiplied(225, 29, 72, if dark { 120 } else { 90 });
        (fg, bg, border)
    } else {
        let fg = ui.visuals().text_color();
        let bg = ui.visuals().faint_bg_color;
        let border = ui.visuals().widgets.noninteractive.bg_stroke.color;
        (fg, bg, border)
    };
    let prefix = if is_error { "! " } else { "" };
    egui::Frame::new()
        .fill(bg)
        .stroke(egui::Stroke::new(1.0, border))
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("{prefix}{message}"))
                        .small()
                        .color(fg),
                )
                .truncate(),
            );
        });
}

/// Applies the shared Vellum Suite visual language (Light or Dark + accent),
/// refining typography spacing and corner radii for consistent cohesion.
pub fn apply_vellum_theme(ctx: &egui::Context, mode: ThemeMode, accent: ColorRgba) {
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.window_margin = egui::Margin::same(10);
        style.spacing.indent = 16.0;
        style.spacing.interact_size.y = 22.0;
    });

    let mut visuals = match mode {
        ThemeMode::Light => egui::Visuals::light(),
        ThemeMode::Dark => egui::Visuals::dark(),
    };
    let acc = to_egui_color(accent);
    let ink = contrasting_ink(accent);
    visuals.selection.bg_fill = acc.linear_multiply(0.28);
    visuals.selection.stroke = egui::Stroke::new(1.0, acc);
    visuals.hyperlink_color = acc;
    visuals.widgets.active.bg_fill = acc;
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0, ink);
    visuals.window_corner_radius = egui::CornerRadius::same(6);
    visuals.menu_corner_radius = egui::CornerRadius::same(6);
    let widget_radius = egui::CornerRadius::same(4);
    visuals.widgets.noninteractive.corner_radius = widget_radius;
    visuals.widgets.inactive.corner_radius = widget_radius;
    visuals.widgets.hovered.corner_radius = widget_radius;
    visuals.widgets.active.corner_radius = widget_radius;
    visuals.widgets.open.corner_radius = widget_radius;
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
        let mark_ink = contrasting_ink(accent);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 4.0, acc);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "V",
            egui::FontId::proportional(13.0),
            mark_ink,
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
            let (icon, tip) = match prefs.theme {
                ThemeMode::Light => ("Dark", "Switch to Dark theme"),
                ThemeMode::Dark => ("Light", "Switch to Light theme"),
            };
            if ui.small_button(icon).on_hover_text(tip).clicked() {
                prefs.theme = match prefs.theme {
                    ThemeMode::Light => ThemeMode::Dark,
                    ThemeMode::Dark => ThemeMode::Light,
                };
                let _ = prefs.save();
                theme_changed = true;
            }
            ui.colored_label(OFFLINE_GREEN, "OFFLINE")
                .on_hover_text("100% offline — zero telemetry");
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

#[derive(Clone, Default)]
struct CommandPaletteState {
    was_open: bool,
    selected: usize,
    last_query: String,
}

/// Searchable Command Palette overlay (returns selected command index, if any).
/// Supports `Ctrl+K` toggle, `Up`/`Down` arrow selection, `Enter` to execute,
/// `Esc` or click-outside to dismiss, and clean shortcut badges.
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

    let state_id = egui::Id::unique("vellum_cmd_palette_state");
    let mut state = ctx.data_mut(|d| {
        d.get_temp::<CommandPaletteState>(state_id)
            .unwrap_or_default()
    });

    if !*open {
        if state.was_open {
            state.was_open = false;
            state.selected = 0;
            state.last_query.clear();
            ctx.data_mut(|d| d.insert_temp(state_id, state));
        }
        return None;
    }

    let just_opened = !state.was_open;
    if just_opened || state.last_query != *query {
        state.selected = 0;
        state.last_query = query.clone();
    }

    let q = query.trim().to_lowercase();
    let filtered: Vec<(usize, &str, &str)> = commands
        .iter()
        .enumerate()
        .filter(|(_, (label, shortcut))| {
            q.is_empty()
                || label.to_lowercase().contains(&q)
                || shortcut.to_lowercase().contains(&q)
        })
        .map(|(i, (label, shortcut))| (i, *label, *shortcut))
        .collect();

    if !filtered.is_empty() {
        state.selected = state.selected.min(filtered.len() - 1);
    } else {
        state.selected = 0;
    }

    let mut picked = None;
    let mut moved_by_key = false;

    ctx.input_mut(|i| {
        if i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
            *open = false;
        } else if !filtered.is_empty() {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                state.selected = (state.selected + 1) % filtered.len();
                moved_by_key = true;
            } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                state.selected = (state.selected + filtered.len() - 1) % filtered.len();
                moved_by_key = true;
            } else if i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
                picked = Some(filtered[state.selected].0);
                *open = false;
            }
        }
    });

    if !*open {
        state.was_open = false;
        ctx.data_mut(|d| d.insert_temp(state_id, state));
        return picked;
    }

    // Subtle backdrop dimming; clicking outside the palette window closes it.
    let screen_rect = ctx.content_rect();
    let dark = ctx.global_style().visuals.dark_mode;
    let backdrop_alpha = if dark { 115 } else { 70 };
    let backdrop_resp = egui::Area::new(egui::Id::unique("vellum_cmd_palette_backdrop"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen_rect.min)
        .constrain(false)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen_rect.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(backdrop_alpha));
            resp
        })
        .inner;
    if backdrop_resp.clicked() {
        *open = false;
        state.was_open = false;
        state.selected = 0;
        ctx.data_mut(|d| d.insert_temp(state_id, state));
        return None;
    }

    let style = ctx.global_style();
    let frame = egui::Frame::window(&style)
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10));

    egui::Window::new("Command Palette")
        .order(egui::Order::Foreground)
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 64.0])
        .fixed_size([460.0, 300.0])
        .frame(frame)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Command Palette");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak("↑↓ select  •  Enter run  •  Esc close");
                });
            });
            let te = ui.add(
                egui::TextEdit::singleline(query)
                    .hint_text("Type a command...")
                    .desired_width(f32::INFINITY),
            );
            if just_opened {
                te.request_focus();
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(216.0)
                .show(ui, |ui| {
                    if filtered.is_empty() {
                        ui.weak("No matching commands");
                        return;
                    }
                    for (pos, (orig_idx, label, shortcut)) in filtered.iter().enumerate() {
                        let is_sel = pos == state.selected;
                        let (row_rect, row_resp) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 24.0),
                            egui::Sense::click(),
                        );
                        if row_resp.hovered() {
                            state.selected = pos;
                        }
                        if is_sel || row_resp.hovered() {
                            ui.painter()
                                .rect_filled(row_rect, 4.0, ui.visuals().selection.bg_fill);
                        }
                        ui.painter().text(
                            egui::pos2(row_rect.left() + 8.0, row_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            *label,
                            egui::FontId::proportional(13.0),
                            ui.visuals().text_color(),
                        );
                        if !shortcut.is_empty() {
                            let galley = ui.painter().layout_no_wrap(
                                (*shortcut).to_string(),
                                egui::FontId::monospace(10.5),
                                ui.visuals().weak_text_color(),
                            );
                            let badge_w = galley.size().x + 10.0;
                            let badge_rect = egui::Rect::from_center_size(
                                egui::pos2(
                                    row_rect.right() - badge_w * 0.5 - 6.0,
                                    row_rect.center().y,
                                ),
                                egui::vec2(badge_w, 16.0),
                            );
                            ui.painter()
                                .rect_filled(badge_rect, 3.0, ui.visuals().faint_bg_color);
                            ui.painter().rect_stroke(
                                badge_rect,
                                3.0,
                                egui::Stroke::new(
                                    1.0,
                                    ui.visuals().widgets.noninteractive.bg_stroke.color,
                                ),
                                egui::StrokeKind::Inside,
                            );
                            ui.painter().galley(
                                badge_rect.center() - galley.size() * 0.5,
                                galley,
                                ui.visuals().weak_text_color(),
                            );
                        }
                        if moved_by_key && is_sel {
                            row_resp.scroll_to_me(Some(egui::Align::Center));
                        }
                        if row_resp.clicked() {
                            picked = Some(*orig_idx);
                            *open = false;
                        }
                    }
                });
        });

    state.was_open = *open;
    if !*open {
        state.selected = 0;
    }
    ctx.data_mut(|d| d.insert_temp(state_id, state));
    picked
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ChartRange {
    min_val: f64,
    max_val: f64,
    span: f64,
    /// Fraction from bottom (`0.0`) to top (`1.0`) where `0.0` sits.
    zero_frac: f64,
}

fn compute_chart_range(series: &[(String, f64)]) -> ChartRange {
    let mut raw_min = f64::INFINITY;
    let mut raw_max = f64::NEG_INFINITY;
    let mut any = false;
    for (_, v) in series {
        if v.is_finite() {
            raw_min = raw_min.min(*v);
            raw_max = raw_max.max(*v);
            any = true;
        }
    }
    if !any {
        return ChartRange {
            min_val: 0.0,
            max_val: 1.0,
            span: 1.0,
            zero_frac: 0.0,
        };
    }
    let mut min_val = raw_min.min(0.0);
    let mut max_val = raw_max.max(0.0);
    if (max_val - min_val).abs() < 1e-12 {
        min_val = 0.0;
        max_val = 1.0;
    }
    let span = max_val - min_val;
    let zero_frac = ((0.0 - min_val) / span).clamp(0.0, 1.0);
    ChartRange {
        min_val,
        max_val,
        span,
        zero_frac,
    }
}

fn format_chart_value(v: f64) -> String {
    if !v.is_finite() {
        return "—".into();
    }
    let clean = if v == 0.0 { 0.0 } else { v };
    if clean.fract().abs() < 1e-9 && clean.abs() < 1e9 {
        format!("{clean:.0}")
    } else if clean.abs() >= 100.0 {
        format!("{clean:.1}")
    } else {
        let s = format!("{clean:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Unified pure-vector chart renderer supporting Bar, Horizontal Bar, Line, and Pie.
/// Properly renders signed (negative & positive) values with a zero baseline, axis ticks,
/// value labels, overflow indicators, and hover tooltips with exact full labels and values.
pub fn draw_chart(ui: &mut egui::Ui, spec: &ChartSpec, height: f32) {
    ui.strong(&spec.title);
    let desired = egui::vec2(ui.available_width().max(220.0), height);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let dark = ui.visuals().dark_mode;
    let bg = if dark {
        egui::Color32::from_rgb(24, 30, 40)
    } else {
        egui::Color32::from_rgb(248, 250, 252)
    };
    let grid_col = if dark {
        egui::Color32::from_rgb(51, 65, 85)
    } else {
        egui::Color32::from_rgb(226, 232, 240)
    };
    let axis_col = if dark {
        egui::Color32::from_rgb(148, 163, 184)
    } else {
        egui::Color32::from_rgb(100, 116, 139)
    };
    let text_col = ui.visuals().text_color();
    let weak_col = ui.visuals().weak_text_color();
    let acc = to_egui_color(spec.accent);

    painter.rect_filled(rect, 6.0, bg);
    if spec.series.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No data",
            egui::FontId::proportional(12.0),
            weak_col,
        );
        return;
    }

    let range = compute_chart_range(&spec.series);
    let hover_pos = resp.hover_pos();
    let mut hovered_tooltip: Option<String> = None;

    match spec.kind {
        ChartKind::Bar => {
            let left_pad = 44.0;
            let right_pad = 14.0;
            let top_pad = 22.0;
            let bottom_pad = 28.0;
            let plot_left = rect.left() + left_pad;
            let plot_right = (rect.right() - right_pad).max(plot_left + 10.0);
            let plot_top = rect.top() + top_pad;
            let plot_bottom = (rect.bottom() - bottom_pad).max(plot_top + 10.0);
            let chart_w = plot_right - plot_left;
            let chart_h = plot_bottom - plot_top;
            let zero_y = plot_bottom - range.zero_frac as f32 * chart_h;

            // Subtle grid lines & Y-axis ticks (min / 0 / max).
            painter.line_segment(
                [
                    egui::pos2(plot_left, plot_top),
                    egui::pos2(plot_right, plot_top),
                ],
                egui::Stroke::new(0.75, grid_col),
            );
            painter.line_segment(
                [
                    egui::pos2(plot_left, plot_bottom),
                    egui::pos2(plot_right, plot_bottom),
                ],
                egui::Stroke::new(0.75, grid_col),
            );
            painter.line_segment(
                [
                    egui::pos2(plot_left, zero_y),
                    egui::pos2(plot_right, zero_y),
                ],
                egui::Stroke::new(1.25, axis_col),
            );
            let tick_font = egui::FontId::proportional(9.0);
            painter.text(
                egui::pos2(plot_left - 5.0, plot_top),
                egui::Align2::RIGHT_CENTER,
                format_chart_value(range.max_val),
                tick_font.clone(),
                weak_col,
            );
            painter.text(
                egui::pos2(plot_left - 5.0, plot_bottom),
                egui::Align2::RIGHT_CENTER,
                format_chart_value(range.min_val),
                tick_font.clone(),
                weak_col,
            );
            if range.min_val < 0.0 && range.max_val > 0.0 {
                painter.text(
                    egui::pos2(plot_left - 5.0, zero_y),
                    egui::Align2::RIGHT_CENTER,
                    "0",
                    tick_font,
                    axis_col,
                );
            }

            let step = chart_w / spec.series.len() as f32;
            let bar_w = (step * 0.62).max(4.0);
            for (i, (label, val)) in spec.series.iter().enumerate() {
                if !val.is_finite() {
                    continue;
                }
                let val_frac = ((*val - range.min_val) / range.span) as f32;
                let val_y = plot_bottom - val_frac * chart_h;
                let (top_y, bot_y, color) = if *val >= 0.0 {
                    (
                        val_y.min(zero_y - if *val > 0.0 { 1.5 } else { 0.0 }),
                        zero_y,
                        acc,
                    )
                } else {
                    (zero_y, val_y.max(zero_y + 1.5), NEGATIVE_ROSE)
                };
                let x = plot_left + i as f32 * step + (step - bar_w) * 0.5;
                let bar_rect =
                    egui::Rect::from_min_max(egui::pos2(x, top_y), egui::pos2(x + bar_w, bot_y));
                let hit_rect = egui::Rect::from_min_max(
                    egui::pos2(plot_left + i as f32 * step, plot_top),
                    egui::pos2(plot_left + (i + 1) as f32 * step, rect.bottom()),
                );
                let is_hov = hover_pos.is_some_and(|p| hit_rect.contains(p));
                if is_hov {
                    painter.rect_filled(hit_rect, 2.0, acc.linear_multiply(0.08));
                    hovered_tooltip = Some(format!("{label}: {}", format_chart_value(*val)));
                }
                painter.rect_filled(bar_rect, 2.5, color);
                if is_hov {
                    painter.rect_stroke(
                        bar_rect,
                        2.5,
                        egui::Stroke::new(1.5, text_col),
                        egui::StrokeKind::Outside,
                    );
                }

                let short: String = label.chars().take(8).collect();
                painter.text(
                    egui::pos2(x + bar_w * 0.5, rect.bottom() - 10.0),
                    egui::Align2::CENTER_CENTER,
                    short,
                    egui::FontId::proportional(9.5),
                    text_col,
                );
                let lbl_y = if *val >= 0.0 {
                    top_y - 8.0
                } else {
                    (bot_y + 8.0).min(rect.bottom() - 20.0)
                };
                painter.text(
                    egui::pos2(x + bar_w * 0.5, lbl_y),
                    egui::Align2::CENTER_CENTER,
                    format_chart_value(*val),
                    egui::FontId::proportional(9.0),
                    if *val < 0.0 { NEGATIVE_ROSE } else { text_col },
                );
            }
        }
        ChartKind::HorizontalBar => {
            let label_w = 70.0;
            let value_w = 48.0;
            let top_pad = 12.0;
            let bottom_pad = 22.0;
            let plot_left = rect.left() + label_w;
            let plot_right = (rect.right() - value_w).max(plot_left + 12.0);
            let plot_top = rect.top() + top_pad;
            let plot_bottom = (rect.bottom() - bottom_pad).max(plot_top + 10.0);
            let chart_w = plot_right - plot_left;
            let chart_h = plot_bottom - plot_top;
            let zero_x = plot_left + range.zero_frac as f32 * chart_w;

            // Grid lines and X-axis min / 0 / max ticks.
            painter.line_segment(
                [
                    egui::pos2(plot_left, plot_top),
                    egui::pos2(plot_left, plot_bottom),
                ],
                egui::Stroke::new(0.75, grid_col),
            );
            painter.line_segment(
                [
                    egui::pos2(plot_right, plot_top),
                    egui::pos2(plot_right, plot_bottom),
                ],
                egui::Stroke::new(0.75, grid_col),
            );
            painter.line_segment(
                [
                    egui::pos2(zero_x, plot_top),
                    egui::pos2(zero_x, plot_bottom),
                ],
                egui::Stroke::new(1.25, axis_col),
            );
            let tick_font = egui::FontId::proportional(9.0);
            painter.text(
                egui::pos2(plot_left, rect.bottom() - 9.0),
                egui::Align2::LEFT_CENTER,
                format_chart_value(range.min_val),
                tick_font.clone(),
                weak_col,
            );
            painter.text(
                egui::pos2(plot_right, rect.bottom() - 9.0),
                egui::Align2::RIGHT_CENTER,
                format_chart_value(range.max_val),
                tick_font.clone(),
                weak_col,
            );
            if range.min_val < 0.0 && range.max_val > 0.0 {
                painter.text(
                    egui::pos2(zero_x, rect.bottom() - 9.0),
                    egui::Align2::CENTER_CENTER,
                    "0",
                    tick_font,
                    axis_col,
                );
            }

            let step = chart_h / spec.series.len() as f32;
            let bh = (step * 0.62).max(5.0);
            for (i, (label, val)) in spec.series.iter().enumerate() {
                let y = plot_top + i as f32 * step + (step - bh) * 0.5;
                let row_rect = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + 4.0, plot_top + i as f32 * step),
                    egui::pos2(rect.right() - 4.0, plot_top + (i + 1) as f32 * step),
                );
                let is_hov = hover_pos.is_some_and(|p| row_rect.contains(p));
                if is_hov {
                    painter.rect_filled(row_rect, 2.0, acc.linear_multiply(0.08));
                    hovered_tooltip = Some(format!("{label}: {}", format_chart_value(*val)));
                }
                let short: String = label.chars().take(10).collect();
                painter.text(
                    egui::pos2(rect.left() + 8.0, y + bh * 0.5),
                    egui::Align2::LEFT_CENTER,
                    short,
                    egui::FontId::proportional(9.5),
                    text_col,
                );
                if val.is_finite() {
                    let val_frac = ((*val - range.min_val) / range.span) as f32;
                    let val_x = plot_left + val_frac * chart_w;
                    let (lx, rx, col) = if *val >= 0.0 {
                        (
                            zero_x,
                            val_x.max(zero_x + if *val > 0.0 { 1.5 } else { 0.0 }),
                            acc,
                        )
                    } else {
                        (val_x.min(zero_x - 1.5), zero_x, NEGATIVE_ROSE)
                    };
                    let bar_rect =
                        egui::Rect::from_min_max(egui::pos2(lx, y), egui::pos2(rx, y + bh));
                    painter.rect_filled(bar_rect, 2.5, col);
                    painter.text(
                        egui::pos2(rect.right() - 8.0, y + bh * 0.5),
                        egui::Align2::RIGHT_CENTER,
                        format_chart_value(*val),
                        egui::FontId::proportional(9.5),
                        if *val < 0.0 { NEGATIVE_ROSE } else { text_col },
                    );
                }
            }
        }
        ChartKind::Line => {
            let left_pad = 44.0;
            let right_pad = 16.0;
            let top_pad = 18.0;
            let bottom_pad = 26.0;
            let plot_left = rect.left() + left_pad;
            let plot_right = (rect.right() - right_pad).max(plot_left + 10.0);
            let plot_top = rect.top() + top_pad;
            let plot_bottom = (rect.bottom() - bottom_pad).max(plot_top + 10.0);
            let chart_w = plot_right - plot_left;
            let chart_h = plot_bottom - plot_top;
            let zero_y = plot_bottom - range.zero_frac as f32 * chart_h;

            painter.line_segment(
                [
                    egui::pos2(plot_left, plot_top),
                    egui::pos2(plot_right, plot_top),
                ],
                egui::Stroke::new(0.75, grid_col),
            );
            painter.line_segment(
                [
                    egui::pos2(plot_left, plot_bottom),
                    egui::pos2(plot_right, plot_bottom),
                ],
                egui::Stroke::new(0.75, grid_col),
            );
            painter.line_segment(
                [
                    egui::pos2(plot_left, zero_y),
                    egui::pos2(plot_right, zero_y),
                ],
                egui::Stroke::new(1.25, axis_col),
            );
            let tick_font = egui::FontId::proportional(9.0);
            painter.text(
                egui::pos2(plot_left - 5.0, plot_top),
                egui::Align2::RIGHT_CENTER,
                format_chart_value(range.max_val),
                tick_font.clone(),
                weak_col,
            );
            painter.text(
                egui::pos2(plot_left - 5.0, plot_bottom),
                egui::Align2::RIGHT_CENTER,
                format_chart_value(range.min_val),
                tick_font.clone(),
                weak_col,
            );
            if range.min_val < 0.0 && range.max_val > 0.0 {
                painter.text(
                    egui::pos2(plot_left - 5.0, zero_y),
                    egui::Align2::RIGHT_CENTER,
                    "0",
                    tick_font,
                    axis_col,
                );
            }

            let n = spec.series.len();
            let step = if n > 1 {
                chart_w / (n - 1) as f32
            } else {
                chart_w
            };
            let mut prev: Option<egui::Pos2> = None;
            let mut nearest_idx: Option<(usize, f32)> = None;
            let mut points = Vec::with_capacity(n);
            for (i, (label, val)) in spec.series.iter().enumerate() {
                if !val.is_finite() {
                    prev = None;
                    continue;
                }
                let px = if n > 1 {
                    plot_left + i as f32 * step
                } else {
                    plot_left + chart_w * 0.5
                };
                let frac = ((*val - range.min_val) / range.span) as f32;
                let py = plot_bottom - frac * chart_h;
                let p = egui::pos2(px, py);
                if let Some(lp) = prev {
                    painter.line_segment([lp, p], egui::Stroke::new(2.0, acc));
                }
                let dot_col = if *val < 0.0 { NEGATIVE_ROSE } else { acc };
                painter.circle_filled(p, 3.5, dot_col);
                prev = Some(p);
                points.push((i, p, label.as_str(), *val, dot_col));

                if let Some(hp) = hover_pos
                    && rect.contains(hp)
                {
                    let dx = (hp.x - px).abs();
                    if nearest_idx.is_none_or(|(_, best)| dx < best) {
                        nearest_idx = Some((points.len() - 1, dx));
                    }
                }
            }

            let max_x_labels = ((chart_w / 52.0).floor() as usize).max(2);
            let label_stride = (n / max_x_labels).max(1);
            for (i, p, label, _, _) in &points {
                if i % label_stride == 0 || *i == n - 1 {
                    let short: String = label.chars().take(8).collect();
                    painter.text(
                        egui::pos2(p.x, rect.bottom() - 10.0),
                        egui::Align2::CENTER_CENTER,
                        short,
                        egui::FontId::proportional(9.0),
                        text_col,
                    );
                }
            }

            if let Some((pi, _)) = nearest_idx {
                let (_, p, label, val, dot_col) = points[pi];
                painter.line_segment(
                    [egui::pos2(p.x, plot_top), egui::pos2(p.x, plot_bottom)],
                    egui::Stroke::new(0.75, axis_col),
                );
                painter.circle_filled(p, 5.5, dot_col);
                hovered_tooltip = Some(format!("{label}: {}", format_chart_value(val)));
            }
        }
        ChartKind::Pie => {
            let positive: Vec<(&str, f64)> = spec
                .series
                .iter()
                .filter_map(|(lbl, v)| (v.is_finite() && *v > 0.0).then_some((lbl.as_str(), *v)))
                .collect();
            let total: f64 = positive.iter().map(|(_, v)| *v).sum();
            if positive.is_empty() || total <= 0.0 {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "No positive data",
                    egui::FontId::proportional(12.0),
                    weak_col,
                );
                return;
            }
            let center = egui::pos2(rect.left() + rect.height() * 0.5, rect.center().y);
            let radius = (rect.height() * 0.36).max(24.0);
            let palette = [
                acc,
                egui::Color32::from_rgb(37, 99, 235),
                egui::Color32::from_rgb(217, 119, 6),
                egui::Color32::from_rgb(124, 58, 237),
                NEGATIVE_ROSE,
                OFFLINE_GREEN,
            ];

            let hover_angle = hover_pos.and_then(|hp| {
                let d = hp - center;
                if d.length() <= radius {
                    let mut a = d.y.atan2(d.x);
                    if a < 0.0 {
                        a += std::f32::consts::TAU;
                    }
                    Some(a)
                } else {
                    None
                }
            });

            let legend_x = rect.left() + rect.height() + 8.0;
            let row_h = 16.0;
            let legend_top = rect.top() + 18.0;
            let max_legend_rows = (((rect.bottom() - 8.0) - legend_top) / row_h)
                .floor()
                .max(0.0) as usize;
            let overflows = positive.len() > max_legend_rows;
            let visible_count = if overflows {
                max_legend_rows.saturating_sub(1)
            } else {
                positive.len()
            };

            let mut start_angle = 0.0f32;
            for (i, (lbl, val)) in positive.iter().enumerate() {
                let frac = (*val / total) as f32;
                let sweep = frac * std::f32::consts::TAU;
                let end_angle = start_angle + sweep;
                let is_hov = hover_angle.is_some_and(|a| a >= start_angle && a < end_angle);
                let segs = ((sweep / 0.12).ceil() as usize).max(3);
                let draw_r = if is_hov { radius + 3.0 } else { radius };
                let mut pts = vec![center];
                for s in 0..=segs {
                    let a = start_angle + sweep * (s as f32 / segs as f32);
                    pts.push(egui::pos2(
                        center.x + a.cos() * draw_r,
                        center.y + a.sin() * draw_r,
                    ));
                }
                let col = palette[i % palette.len()];
                painter.add(egui::Shape::convex_polygon(pts, col, egui::Stroke::NONE));
                if is_hov {
                    hovered_tooltip = Some(format!(
                        "{lbl}: {} ({:.1}%)",
                        format_chart_value(*val),
                        frac * 100.0
                    ));
                }
                start_angle = end_angle;

                if i < visible_count {
                    let ly = legend_top + i as f32 * row_h;
                    painter.rect_filled(
                        egui::Rect::from_min_size(
                            egui::pos2(legend_x, ly - 5.0),
                            egui::vec2(10.0, 10.0),
                        ),
                        2.0,
                        col,
                    );
                    let short: String = lbl.chars().take(12).collect();
                    painter.text(
                        egui::pos2(legend_x + 14.0, ly),
                        egui::Align2::LEFT_CENTER,
                        format!("{short} ({:.0}%)", frac * 100.0),
                        egui::FontId::proportional(10.0),
                        text_col,
                    );
                }
            }
            if overflows && max_legend_rows > 0 {
                let remaining = positive.len() - visible_count;
                let ly = legend_top + visible_count as f32 * row_h;
                painter.text(
                    egui::pos2(legend_x + 14.0, ly),
                    egui::Align2::LEFT_CENTER,
                    format!("+{remaining} more"),
                    egui::FontId::proportional(10.0),
                    weak_col,
                );
            }
        }
    }

    if let Some(tip) = hovered_tooltip {
        egui::Tooltip::for_widget(&resp).at_pointer().show(|ui| {
            ui.label(tip);
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_roundtrip_preserves_rgba() {
        for c in [
            ColorRgba::BLACK,
            ColorRgba::WHITE,
            ColorRgba::ACCENT_TEAL,
            ColorRgba::rgba(12, 134, 245, 255),
        ] {
            assert_eq!(from_egui_color(to_egui_color(c)), c);
        }
        let translucent = ColorRgba::rgba(80, 120, 200, 128);
        let rt = from_egui_color(to_egui_color(translucent));
        // egui::Color32 stores premultiplied 8-bit RGB, so unmultiplying can differ by <= 1 LSB.
        assert_eq!(rt.a, translucent.a);
        assert!(rt.r.abs_diff(translucent.r) <= 1);
        assert!(rt.g.abs_diff(translucent.g) <= 1);
        assert!(rt.b.abs_diff(translucent.b) <= 1);
    }

    #[test]
    fn contrasting_ink_follows_wcag_luminance() {
        let dark_ink = egui::Color32::from_rgb(15, 23, 42);
        assert_eq!(contrasting_ink(ColorRgba::WHITE), dark_ink);
        assert_eq!(contrasting_ink(ColorRgba::rgb(250, 204, 21)), dark_ink);
        assert_eq!(contrasting_ink(ColorRgba::BLACK), egui::Color32::WHITE);
        assert_eq!(
            contrasting_ink(ColorRgba::rgb(15, 23, 42)),
            egui::Color32::WHITE
        );
        assert_eq!(
            contrasting_ink(ColorRgba::ACCENT_PLUM),
            egui::Color32::WHITE
        );
    }

    #[test]
    fn chart_range_handles_positive_negative_and_zero_series() {
        let pos = vec![("A".into(), 10.0), ("B".into(), 40.0)];
        let r = compute_chart_range(&pos);
        assert_eq!(r.min_val, 0.0);
        assert_eq!(r.max_val, 40.0);
        assert_eq!(r.zero_frac, 0.0);

        let neg = vec![("A".into(), -25.0), ("B".into(), -5.0)];
        let r = compute_chart_range(&neg);
        assert_eq!(r.min_val, -25.0);
        assert_eq!(r.max_val, 0.0);
        assert_eq!(r.zero_frac, 1.0);

        let mixed = vec![("A".into(), -20.0), ("B".into(), 80.0)];
        let r = compute_chart_range(&mixed);
        assert_eq!(r.min_val, -20.0);
        assert_eq!(r.max_val, 80.0);
        assert!((r.zero_frac - 0.2).abs() < 1e-9);

        let zeros = vec![("A".into(), 0.0), ("B".into(), 0.0)];
        let r = compute_chart_range(&zeros);
        assert_eq!(r.min_val, 0.0);
        assert_eq!(r.max_val, 1.0);
        assert_eq!(r.zero_frac, 0.0);

        let empty: Vec<(String, f64)> = vec![];
        assert_eq!(compute_chart_range(&empty), r);
    }

    #[test]
    fn format_chart_value_outputs_compact_labels() {
        assert_eq!(format_chart_value(0.0), "0");
        assert_eq!(format_chart_value(-0.0), "0");
        assert_eq!(format_chart_value(42.0), "42");
        assert_eq!(format_chart_value(-15.5), "-15.5");
        assert_eq!(format_chart_value(3.25), "3.25");
        assert_eq!(format_chart_value(f64::NAN), "—");
    }
}
