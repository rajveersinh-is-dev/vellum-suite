//! Vellum Deck — Offline Presentation Editor with unified 960x540 canvas,
//! draggable & resizable vector shapes, multi-select & grouping, z-order layers,
//! shape inspector, embedded charts/tables from Vellum interop clipboard,
//! Command Palette (Ctrl+K), full presenter mode with notes drawer, and
//! PPTX/ODP/SVG/PDF/Handout PDF export.

use eframe::egui;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[allow(dead_code)]
mod deck_ops;
use vellum_core::{
    ColorRgba, HistoryStack, SuitePreferences,
    interchange::{InterchangeEnvelope, VellumPayload},
};
use vellum_deck_engine::{
    AlignMode, DeckTheme, DistributeMode, FindMatch, LayoutPreset, Presentation, SLIDE_HEIGHT,
    SLIDE_WIDTH, ShapeKind, Slide, SlideElement, SlideLayout, SlideMaster, TransitionKind,
    arrow_polygon, callout_polygon, content_zones, contrasting_text_color, relative_luminance,
};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    ImageTextureCache, apply_vellum_theme, decode_image_file, draw_app_header, draw_chart,
    draw_command_palette, draw_status_bar, pick_open_file, pick_save_file, run_vellum_app,
    to_egui_color,
};

const MIN_SHAPE_W: f32 = 32.0;
const MIN_SHAPE_H: f32 = 24.0;
const RESIZE_HANDLE_PX: f32 = 10.0;

const COLOR_PRESETS: &[(&str, ColorRgba)] = &[
    ("Cream", ColorRgba::rgb(254, 243, 199)),
    ("Sky", ColorRgba::rgb(224, 242, 254)),
    ("Mint", ColorRgba::rgb(209, 250, 229)),
    ("Rose", ColorRgba::rgb(255, 228, 230)),
    ("Slate", ColorRgba::rgb(226, 232, 240)),
    ("Amber", ColorRgba::ACCENT_AMBER),
    ("Teal", ColorRgba::ACCENT_TEAL),
    ("Blue", ColorRgba::ACCENT_BLUE),
    ("Dark", ColorRgba::rgb(15, 23, 42)),
    ("White", ColorRgba::WHITE),
];

/// Uniform aspect-ratio-preserving mapping between canonical `960x540` slide
/// coordinates and a screen `egui::Rect`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CanvasTransform {
    rect: egui::Rect,
    scale: f32,
}

impl CanvasTransform {
    fn fit(available: egui::Rect, padding: f32) -> Self {
        let avail_w = (available.width() - padding * 2.0).max(160.0);
        let avail_h = (available.height() - padding * 2.0).max(90.0);
        let scale = (avail_w / SLIDE_WIDTH).min(avail_h / SLIDE_HEIGHT);
        let w = SLIDE_WIDTH * scale;
        let h = SLIDE_HEIGHT * scale;
        let min = egui::pos2(
            available.center().x - w * 0.5,
            available.center().y - h * 0.5,
        );
        Self {
            rect: egui::Rect::from_min_size(min, egui::vec2(w, h)),
            scale,
        }
    }

    fn to_screen(self, x: f32, y: f32) -> egui::Pos2 {
        egui::pos2(
            self.rect.left() + x * self.scale,
            self.rect.top() + y * self.scale,
        )
    }

    fn rect_to_screen(self, x: f32, y: f32, w: f32, h: f32) -> egui::Rect {
        egui::Rect::from_min_size(
            self.to_screen(x, y),
            egui::vec2(w * self.scale, h * self.scale),
        )
    }

    fn vec_to_slide(self, delta: egui::Vec2) -> (f32, f32) {
        let inv = if self.scale > 0.0001 {
            1.0 / self.scale
        } else {
            1.0
        };
        (delta.x * inv, delta.y * inv)
    }
}

fn contrasting_egui_color(bg: ColorRgba, preferred: ColorRgba) -> egui::Color32 {
    to_egui_color(contrasting_text_color(bg, preferred))
}

fn format_elapsed(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Computes an aspect-ratio-preserving destination rect fitted inside `bounds`.
fn fit_rect_preserving_aspect(bounds: egui::Rect, img_w: f32, img_h: f32) -> egui::Rect {
    if img_w <= 0.0 || img_h <= 0.0 || bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return bounds;
    }
    let scale = (bounds.width() / img_w).min(bounds.height() / img_h);
    let w = img_w * scale;
    let h = img_h * scale;
    egui::Rect::from_center_size(bounds.center(), egui::vec2(w, h))
}

fn draw_fitted_image(
    painter: &egui::Painter,
    bounds: egui::Rect,
    tex: &egui::TextureHandle,
    tint: egui::Color32,
) {
    let size = tex.size_vec2();
    let dest = fit_rect_preserving_aspect(bounds, size.x, size.y);
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    painter.image(tex.id(), dest, uv, tint);
}

/// Renders true vector geometry for all `ShapeKind` variants using convex
/// primitives for fill (avoiding concave fan artifacts) plus closed outline stroke.
fn draw_vector_shape(
    painter: &egui::Painter,
    rect: egui::Rect,
    shape: ShapeKind,
    fill: egui::Color32,
    stroke: egui::Stroke,
    scale: f32,
) {
    match shape {
        ShapeKind::Rectangle => {
            painter.rect_filled(rect, 0.0, fill);
            painter.rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Inside);
        }
        ShapeKind::RoundedRect => {
            let r = (8.0 * scale)
                .min(rect.width() * 0.5)
                .min(rect.height() * 0.5);
            painter.rect_filled(rect, r, fill);
            painter.rect_stroke(rect, r, stroke, egui::StrokeKind::Inside);
        }
        ShapeKind::Ellipse => {
            let radius = rect.size() * 0.5;
            painter.add(egui::Shape::ellipse_filled(rect.center(), radius, fill));
            painter.add(egui::Shape::ellipse_stroke(rect.center(), radius, stroke));
        }
        ShapeKind::Arrow => {
            let pts = arrow_polygon(rect.left(), rect.top(), rect.width(), rect.height());
            let pos: Vec<egui::Pos2> = pts.iter().map(|&(x, y)| egui::pos2(x, y)).collect();
            let shaft = egui::Rect::from_min_max(pos[0], egui::pos2(pos[1].x, pos[6].y));
            painter.rect_filled(shaft, 0.0, fill);
            painter.add(egui::Shape::convex_polygon(
                vec![pos[2], pos[3], pos[4]],
                fill,
                egui::Stroke::NONE,
            ));
            painter.add(egui::Shape::closed_line(pos, stroke));
        }
        ShapeKind::Callout => {
            let pts = callout_polygon(rect.left(), rect.top(), rect.width(), rect.height());
            let pos: Vec<egui::Pos2> = pts.iter().map(|&(x, y)| egui::pos2(x, y)).collect();
            let body = egui::Rect::from_min_max(pos[0], pos[2]);
            painter.rect_filled(body, 0.0, fill);
            painter.add(egui::Shape::convex_polygon(
                vec![pos[3], pos[4], pos[5]],
                fill,
                egui::Stroke::NONE,
            ));
            painter.add(egui::Shape::closed_line(pos, stroke));
        }
    }
}

fn draw_slide_table(
    painter: &egui::Painter,
    rect: egui::Rect,
    rows: &[Vec<String>],
    theme: &DeckTheme,
    scale: f32,
) {
    if rows.is_empty() {
        return;
    }
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
    let col_w = rect.width() / cols as f32;
    let row_h = (rect.height() / rows.len() as f32).clamp(16.0 * scale, 34.0 * scale);
    let visible_rows = ((rect.height() / row_h).floor() as usize)
        .max(1)
        .min(rows.len());
    let header_bg = to_egui_color(theme.accent);
    let header_ink = contrasting_egui_color(theme.accent, ColorRgba::WHITE);
    let border = egui::Stroke::new(
        (1.0 * scale).max(0.6),
        egui::Color32::from_rgb(203, 213, 225),
    );
    let font_sz = (11.0 * scale).max(7.5);
    let clip = painter.with_clip_rect(rect);

    for (ri, row) in rows.iter().take(visible_rows).enumerate() {
        let ry = rect.top() + ri as f32 * row_h;
        for ci in 0..cols {
            let cx = rect.left() + ci as f32 * col_w;
            let cell_rect = egui::Rect::from_min_size(egui::pos2(cx, ry), egui::vec2(col_w, row_h));
            let (bg, ink) = if ri == 0 {
                (header_bg, header_ink)
            } else if ri % 2 == 0 {
                (
                    egui::Color32::from_rgb(241, 245, 249),
                    egui::Color32::from_rgb(15, 23, 42),
                )
            } else {
                (egui::Color32::WHITE, egui::Color32::from_rgb(15, 23, 42))
            };
            clip.rect_filled(cell_rect, 0.0, bg);
            clip.rect_stroke(cell_rect, 0.0, border, egui::StrokeKind::Inside);
            if let Some(cell) = row.get(ci) {
                let cell_clip = clip.with_clip_rect(cell_rect.shrink2(egui::vec2(4.0, 1.0)));
                cell_clip.text(
                    egui::pos2(cx + 5.0 * scale, ry + row_h * 0.5),
                    egui::Align2::LEFT_CENTER,
                    cell,
                    egui::FontId::proportional(font_sz),
                    ink,
                );
            }
        }
    }
}

fn draw_slide_chart_in_rect(
    ui: &mut egui::Ui,
    chart_rect: egui::Rect,
    chart: &vellum_core::ChartSpec,
) {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(chart_rect));
    child.set_clip_rect(chart_rect);
    let h = (chart_rect.height() - 22.0).max(52.0);
    draw_chart(&mut child, chart, h);
}

fn draw_slide_backdrop(
    painter: &egui::Painter,
    xf: CanvasTransform,
    slide: &Slide,
    theme: &DeckTheme,
) {
    let bg = slide.background_override.unwrap_or(theme.background);
    let acc = to_egui_color(theme.accent);
    painter.rect_filled(xf.rect, 0.0, to_egui_color(bg));
    painter.rect_filled(xf.rect_to_screen(0.0, 0.0, SLIDE_WIDTH, 10.0), 0.0, acc);

    match slide.layout {
        SlideLayout::Title => {
            painter.rect_filled(
                xf.rect_to_screen(72.0, 152.0, 84.0, 6.0),
                3.0 * xf.scale,
                acc,
            );
        }
        SlideLayout::SectionHeader => {
            painter.rect_filled(
                xf.rect_to_screen(0.0, 10.0, 24.0, SLIDE_HEIGHT - 10.0),
                0.0,
                acc,
            );
            painter.line_segment(
                [xf.to_screen(72.0, 238.0), xf.to_screen(260.0, 238.0)],
                egui::Stroke::new((3.0 * xf.scale).max(1.0), acc),
            );
        }
        SlideLayout::TitleAndContent | SlideLayout::TwoColumn => {
            painter.line_segment(
                [xf.to_screen(64.0, 92.0), xf.to_screen(896.0, 92.0)],
                egui::Stroke::new((2.0 * xf.scale).max(1.0), acc),
            );
        }
        SlideLayout::Blank => {}
    }
}

fn draw_wrapped_painter_text(
    painter: &egui::Painter,
    text: String,
    pos: egui::Pos2,
    wrap_w: f32,
    font_size: f32,
    color: egui::Color32,
) -> f32 {
    let galley = painter.layout(
        text,
        egui::FontId::proportional(font_size),
        color,
        wrap_w.max(24.0),
    );
    let h = galley.size().y;
    painter.galley(pos, galley, color);
    h
}

fn render_slide_readonly(
    ui: &mut egui::Ui,
    xf: CanvasTransform,
    slide: &Slide,
    theme: &DeckTheme,
    deck_title: &str,
    slide_idx: usize,
    total_slides: usize,
) {
    let painter = ui.painter_at(xf.rect);
    let bg = slide.background_override.unwrap_or(theme.background);
    let title_col = contrasting_egui_color(bg, theme.title_color);
    let body_col = contrasting_egui_color(bg, theme.body_color);
    let zones = content_zones(slide);

    draw_slide_backdrop(&painter, xf, slide, theme);

    match slide.layout {
        SlideLayout::Title => {
            draw_wrapped_painter_text(
                &painter,
                slide.title.clone(),
                xf.to_screen(72.0, 174.0),
                816.0 * xf.scale,
                (38.0 * xf.scale).max(10.0),
                title_col,
            );
            if !slide.subtitle.trim().is_empty() {
                draw_wrapped_painter_text(
                    &painter,
                    slide.subtitle.clone(),
                    xf.to_screen(72.0, 238.0),
                    816.0 * xf.scale,
                    (20.0 * xf.scale).max(8.0),
                    body_col,
                );
            }
        }
        SlideLayout::SectionHeader => {
            draw_wrapped_painter_text(
                &painter,
                slide.title.clone(),
                xf.to_screen(72.0, 180.0),
                816.0 * xf.scale,
                (36.0 * xf.scale).max(10.0),
                title_col,
            );
            if !slide.subtitle.trim().is_empty() {
                draw_wrapped_painter_text(
                    &painter,
                    slide.subtitle.clone(),
                    xf.to_screen(72.0, 256.0),
                    816.0 * xf.scale,
                    (20.0 * xf.scale).max(8.0),
                    body_col,
                );
            }
        }
        SlideLayout::TitleAndContent | SlideLayout::TwoColumn => {
            draw_wrapped_painter_text(
                &painter,
                slide.title.clone(),
                xf.to_screen(64.0, 42.0),
                832.0 * xf.scale,
                (28.0 * xf.scale).max(9.0),
                title_col,
            );
            if !slide.subtitle.trim().is_empty() {
                draw_wrapped_painter_text(
                    &painter,
                    slide.subtitle.clone(),
                    xf.to_screen(64.0, 102.0),
                    832.0 * xf.scale,
                    (15.0 * xf.scale).max(7.5),
                    body_col,
                );
            }
        }
        SlideLayout::Blank => {}
    }

    if !slide.bullets.is_empty() && zones.bullets_w > 0.0 {
        let font_sz = (17.0 * xf.scale).max(7.5);
        if slide.layout == SlideLayout::TwoColumn
            && zones.table_rect.is_none()
            && zones.chart_rect.is_none()
        {
            let mid = slide.bullets.len().div_ceil(2);
            painter.line_segment(
                [
                    xf.to_screen(480.0, zones.bullets_y),
                    xf.to_screen(480.0, zones.bullets_max_y.min(460.0)),
                ],
                egui::Stroke::new(
                    (1.0 * xf.scale).max(0.6),
                    to_egui_color(theme.accent).linear_multiply(0.4),
                ),
            );
            let mut ly = zones.bullets_y;
            for b in &slide.bullets[..mid] {
                if ly > zones.bullets_max_y {
                    break;
                }
                let h = draw_wrapped_painter_text(
                    &painter,
                    format!("•  {b}"),
                    xf.to_screen(72.0, ly),
                    384.0 * xf.scale,
                    font_sz,
                    body_col,
                );
                ly += h / xf.scale.max(0.01) + 10.0;
            }
            let mut ry = zones.bullets_y;
            for b in &slide.bullets[mid..] {
                if ry > zones.bullets_max_y {
                    break;
                }
                let h = draw_wrapped_painter_text(
                    &painter,
                    format!("•  {b}"),
                    xf.to_screen(504.0, ry),
                    384.0 * xf.scale,
                    font_sz,
                    body_col,
                );
                ry += h / xf.scale.max(0.01) + 10.0;
            }
        } else {
            let mut y = zones.bullets_y;
            for b in &slide.bullets {
                if y > zones.bullets_max_y {
                    break;
                }
                let h = draw_wrapped_painter_text(
                    &painter,
                    format!("•  {b}"),
                    xf.to_screen(zones.bullets_x + 12.0, y),
                    (zones.bullets_w - 16.0) * xf.scale,
                    font_sz,
                    body_col,
                );
                y += h / xf.scale.max(0.01) + 10.0;
            }
        }
    }

    if let (Some(tbl), Some(tr)) = (&slide.table, zones.table_rect) {
        draw_slide_table(
            &painter,
            xf.rect_to_screen(tr.x, tr.y, tr.w, tr.h),
            tbl,
            theme,
            xf.scale,
        );
    }

    if let (Some(chart), Some(cr)) = (&slide.chart, zones.chart_rect) {
        draw_slide_chart_in_rect(ui, xf.rect_to_screen(cr.x, cr.y, cr.w, cr.h), chart);
    }

    let shape_painter = ui.painter_at(xf.rect);
    for el in &slide.elements {
        let er = xf.rect_to_screen(el.x, el.y, el.w, el.h);
        draw_vector_shape(
            &shape_painter,
            er,
            el.shape,
            to_egui_color(el.fill),
            egui::Stroke::new((1.5 * xf.scale).max(0.8), to_egui_color(el.stroke)),
            xf.scale,
        );
        if !el.text.is_empty() {
            let text_center = match el.shape {
                ShapeKind::Callout => egui::pos2(
                    er.center().x,
                    er.top() + (er.height() - (er.height() * 0.24).clamp(6.0, 22.0)) * 0.5,
                ),
                _ => er.center(),
            };
            shape_painter.text(
                text_center,
                egui::Align2::CENTER_CENTER,
                &el.text,
                egui::FontId::proportional((el.font_size * xf.scale).max(7.0)),
                to_egui_color(el.text_color),
            );
        }
    }

    shape_painter.text(
        xf.to_screen(64.0, 512.0),
        egui::Align2::LEFT_CENTER,
        format!("{deck_title}  |  {} / {}", slide_idx + 1, total_slides),
        egui::FontId::proportional((10.0 * xf.scale).max(7.5)),
        body_col,
    );
}

struct DeckApp {
    deck: Presentation,
    history: HistoryStack<Presentation>,
    path: Option<PathBuf>,
    dirty: bool,
    status: String,
    prefs: SuitePreferences,
    present_mode: bool,
    show_notes: bool,
    present_started: Option<Instant>,
    presenter: deck_ops::PresenterState,
    last_present_tick: Option<Instant>,
    active_master: SlideMaster,
    find_open: bool,
    find_query: String,
    replace_query: String,
    find_case_sensitive: bool,
    find_results: Vec<FindMatch>,
    find_status: String,
    new_bullet: String,
    sel_el: Option<usize>,
    selected_els: Vec<usize>,
    fill_hex_buf: String,
    drag_origins: Vec<(usize, f32, f32)>,
    drag_anchor: Option<usize>,
    drag_accum: egui::Vec2,
    resize_origin: Option<(usize, f32, f32, egui::Vec2)>,
    palette_open: bool,
    palette_query: String,
    image_cache: ImageTextureCache,
    element_images: HashMap<u64, PathBuf>,
    anim_preview: deck_ops::AnimationPreviewState,
    last_anim_tick: Option<Instant>,
}

impl DeckApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        let accent = ColorRgba::rgb(217, 119, 6);
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, accent);
        Self {
            deck: Presentation::new("Vellum Suite Overview"),
            history: HistoryStack::new(64),
            path: None,
            dirty: false,
            status:
                "Ready (offline) — Drag/resize shapes, Shift+Click multi-select, Ctrl+K commands"
                    .into(),
            prefs,
            present_mode: false,
            show_notes: false,
            present_started: None,
            presenter: deck_ops::PresenterState::new(3),
            last_present_tick: None,
            active_master: SlideMaster::default(),
            find_open: false,
            find_query: String::new(),
            replace_query: String::new(),
            find_case_sensitive: false,
            find_results: Vec::new(),
            find_status: String::new(),
            new_bullet: String::new(),
            sel_el: None,
            selected_els: Vec::new(),
            fill_hex_buf: String::new(),
            drag_origins: Vec::new(),
            drag_anchor: None,
            drag_accum: egui::Vec2::ZERO,
            resize_origin: None,
            palette_open: false,
            palette_query: String::new(),
            image_cache: ImageTextureCache::new(),
            element_images: HashMap::new(),
            anim_preview: deck_ops::AnimationPreviewState::new(),
            last_anim_tick: None,
        }
    }

    fn push_undo(&mut self) {
        self.history.push(self.deck.clone());
        self.dirty = true;
    }

    fn clear_selection(&mut self) {
        self.sel_el = None;
        self.selected_els.clear();
        self.fill_hex_buf.clear();
        self.drag_origins.clear();
        self.drag_anchor = None;
        self.drag_accum = egui::Vec2::ZERO;
        self.resize_origin = None;
    }

    fn clamp_selection(&mut self) {
        if self.deck.slides.is_empty() {
            self.deck
                .slides
                .push(Slide::new("Slide 1", SlideLayout::Title));
        }
        if self.deck.active_slide >= self.deck.slides.len() {
            self.deck.active_slide = self.deck.slides.len() - 1;
        }
        let len = self.deck.slides[self.deck.active_slide].elements.len();
        self.selected_els.retain(|&i| i < len);
        self.selected_els.sort_unstable();
        self.selected_els.dedup();
        if self.sel_el.is_some_and(|i| i >= len) {
            self.sel_el = self.selected_els.first().copied();
        }
        self.sync_fill_hex();
    }

    fn sync_fill_hex(&mut self) {
        self.fill_hex_buf = self
            .sel_el
            .and_then(|i| self.deck.slides[self.deck.active_slide].elements.get(i))
            .map(|el| el.fill.to_hash_hex())
            .unwrap_or_default();
    }

    fn select_single(&mut self, idx: usize) {
        let slide = &self.deck.slides[self.deck.active_slide];
        if idx >= slide.elements.len() {
            self.clear_selection();
            return;
        }
        if let Some(gid) = slide.elements[idx].group_id {
            self.selected_els = slide.group_members(gid);
        } else {
            self.selected_els = vec![idx];
        }
        self.sel_el = Some(idx);
        self.sync_fill_hex();
    }

    fn toggle_select(&mut self, idx: usize) {
        if idx >= self.deck.slides[self.deck.active_slide].elements.len() {
            return;
        }
        if let Some(pos) = self.selected_els.iter().position(|&i| i == idx) {
            self.selected_els.remove(pos);
            if self.sel_el == Some(idx) {
                self.sel_el = self.selected_els.first().copied();
            }
        } else {
            self.selected_els.push(idx);
            self.selected_els.sort_unstable();
            self.sel_el = Some(idx);
        }
        self.sync_fill_hex();
    }

    fn undo(&mut self) {
        if let Some(prev) = self.history.undo(self.deck.clone()) {
            self.deck = prev;
            self.clear_selection();
            self.clamp_selection();
            self.dirty = self.history.is_dirty_since_save();
            self.status = "Undid last action".into();
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.history.redo(self.deck.clone()) {
            self.deck = next;
            self.clear_selection();
            self.clamp_selection();
            self.dirty = self.history.is_dirty_since_save();
            self.status = "Redid action".into();
        }
    }

    fn new_deck(&mut self) {
        self.deck = Presentation::new("Untitled Presentation");
        self.history.clear();
        self.history.mark_saved();
        self.path = None;
        self.dirty = false;
        self.present_mode = false;
        self.show_notes = false;
        self.present_started = None;
        self.clear_selection();
        self.element_images.clear();
        self.image_cache.clear();
        self.anim_preview.reset();
        self.last_anim_tick = None;
        self.status = "Created new presentation".into();
    }

    fn enter_present_mode(&mut self) {
        self.present_mode = true;
        let now = Instant::now();
        self.present_started = Some(now);
        self.last_present_tick = Some(now);
        self.presenter = deck_ops::PresenterState::new(self.deck.slides.len());
        self.presenter.jump_to(self.deck.active_slide);
        self.presenter.show_notes = self.show_notes;
    }

    fn exit_present_mode(&mut self) {
        self.present_mode = false;
        self.present_started = None;
        self.last_present_tick = None;
    }

    fn selected_indices_for_ops(&self) -> Vec<usize> {
        if !self.selected_els.is_empty() {
            self.selected_els.clone()
        } else if let Some(i) = self.sel_el {
            vec![i]
        } else {
            self.deck.slides[self.deck.active_slide]
                .elements
                .iter()
                .enumerate()
                .map(|(i, _)| i)
                .collect()
        }
    }

    fn delete_selected_shapes(&mut self) {
        let mut to_remove = self.selected_els.clone();
        if to_remove.is_empty()
            && let Some(si) = self.sel_el
        {
            to_remove.push(si);
        }
        let len = self.deck.slides[self.deck.active_slide].elements.len();
        to_remove.retain(|&i| i < len);
        to_remove.sort_unstable();
        to_remove.dedup();
        if to_remove.is_empty() {
            return;
        }
        self.push_undo();
        let slide = &mut self.deck.slides[self.deck.active_slide];
        for idx in to_remove.iter().rev() {
            let removed = slide.elements.remove(*idx);
            self.element_images.remove(&removed.id);
        }
        let n = to_remove.len();
        self.clear_selection();
        self.status = format!("Deleted {n} shape{}", if n == 1 { "" } else { "s" });
    }

    fn insert_image(&mut self, ctx: &egui::Context) {
        let Some(path) = pick_open_file("Images", &["png", "jpg", "jpeg", "bmp"]) else {
            return;
        };
        let decoded = match decode_image_file(&path) {
            Ok(img) => img,
            Err(e) => {
                self.status = format!("Image insert failed: {e}");
                return;
            }
        };
        let max_w = 320.0_f32;
        let max_h = 240.0_f32;
        let scale = (max_w / decoded.width.max(1) as f32)
            .min(max_h / decoded.height.max(1) as f32)
            .min(1.0);
        let w = (decoded.width as f32 * scale).clamp(MIN_SHAPE_W, max_w);
        let h = (decoded.height as f32 * scale).clamp(MIN_SHAPE_H, max_h);
        let label = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Image".into());

        self.push_undo();
        let sx = self.deck.snap((SLIDE_WIDTH - w) * 0.5);
        let sy = self.deck.snap((SLIDE_HEIGHT - h) * 0.5);
        let id = vellum_core::next_id();
        let s = &mut self.deck.slides[self.deck.active_slide];
        s.elements.push(SlideElement {
            id,
            x: sx,
            y: sy,
            w,
            h,
            text: label.clone(),
            shape: ShapeKind::Rectangle,
            fill: ColorRgba::WHITE,
            stroke: ColorRgba::rgb(203, 213, 225),
            text_color: ColorRgba::rgb(15, 23, 42),
            font_size: 12.0,
            group_id: None,
        });
        let idx = s.elements.len() - 1;
        let key = path.to_string_lossy().into_owned();
        self.element_images.insert(id, path.clone());
        if let Err(e) = self.image_cache.get_or_load_file(ctx, &path) {
            self.status = format!("Inserted image '{label}' (texture warning: {e})");
        } else {
            self.status = format!(
                "Inserted image '{label}' ({}×{} px) [{key}]",
                decoded.width, decoded.height
            );
        }
        self.select_single(idx);
    }

    fn paste_interop(&mut self) {
        match InterchangeEnvelope::load_local() {
            Ok(env) => {
                self.push_undo();
                let slide = &mut self.deck.slides[self.deck.active_slide];
                match env.payload {
                    VellumPayload::Chart(spec) => {
                        slide.chart = Some(spec);
                        self.status = format!("Embedded chart from Vellum {}", env.source_app);
                    }
                    VellumPayload::Table(tbl) => {
                        let mut rows = vec![tbl.headers];
                        rows.extend(tbl.rows);
                        slide.table = Some(rows);
                        self.status = format!("Embedded table from Vellum {}", env.source_app);
                    }
                    _ => {
                        self.status = "Clipboard does not hold a Chart or Table".into();
                        self.dirty = self.history.is_dirty_since_save();
                    }
                }
            }
            Err(e) => self.status = format!("Interop paste: {e}"),
        }
    }

    fn save_native(&mut self, save_as: bool) {
        let target = if save_as || self.path.is_none() {
            pick_save_file("Vellum Deck", &["vdck", "json"], "presentation.vdck")
        } else {
            self.path.clone()
        };
        if let Some(p) = target {
            match atomic_write_json(&p, &self.deck, self.prefs.max_backups) {
                Ok(()) => {
                    self.path = Some(p.clone());
                    self.dirty = false;
                    self.history.mark_saved();
                    self.status = format!("Saved {}", p.display());
                }
                Err(e) => self.status = format!("Save failed: {e}"),
            }
        }
    }

    fn open_any(&mut self) {
        if let Some(p) = pick_open_file("Presentations", &["vdck", "json", "pptx", "odp"]) {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Deck")
                .to_string();
            let res: vellum_core::Result<(Presentation, Vec<String>, bool)> = match ext.as_str() {
                "pptx" => std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Presentation::import_pptx_with_warnings(&stem, &b))
                    .map(|(d, w)| (d, w, false)),
                "odp" => std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Presentation::import_odp_with_warnings(&stem, &b))
                    .map(|(d, w)| (d, w, false)),
                _ => read_json::<Presentation>(&p).map(|d| (d, Vec::new(), true)),
            };
            match res {
                Ok((mut d, warnings, is_native)) => {
                    self.history.push(self.deck.clone());
                    d.active_slide = 0;
                    self.deck = d;
                    self.clear_selection();
                    self.clamp_selection();
                    if is_native {
                        self.path = Some(p.clone());
                        self.dirty = false;
                        self.history.mark_saved();
                        self.status = format!("Opened {}", p.display());
                    } else {
                        self.path = None;
                        self.dirty = true;
                        let warn = if warnings.is_empty() {
                            String::new()
                        } else {
                            format!(" — Note: {}", warnings.join(" "))
                        };
                        self.status = format!(
                            "Imported {} (save as .vdck to keep edits){warn}",
                            p.display()
                        );
                    }
                }
                Err(e) => self.status = format!("Open failed: {e}"),
            }
        }
    }

    fn export_pptx(&mut self) {
        if let Some(p) = pick_save_file("PPTX", &["pptx"], "deck.pptx") {
            match self
                .deck
                .export_pptx_with_warnings()
                .and_then(|(b, w)| std::fs::write(&p, b).map(|()| w).map_err(Into::into))
            {
                Ok(warnings) if warnings.is_empty() => {
                    self.status = format!("Exported PPTX to {}", p.display());
                }
                Ok(warnings) => {
                    self.status =
                        format!("Exported PPTX to {} — {}", p.display(), warnings.join(" "));
                }
                Err(e) => self.status = format!("PPTX export failed: {e}"),
            }
        }
    }

    fn export_odp(&mut self) {
        if let Some(p) = pick_save_file("ODP", &["odp"], "deck.odp") {
            match self
                .deck
                .export_odp_with_warnings()
                .and_then(|(b, w)| std::fs::write(&p, b).map(|()| w).map_err(Into::into))
            {
                Ok(warnings) if warnings.is_empty() => {
                    self.status = format!("Exported ODP to {}", p.display());
                }
                Ok(warnings) => {
                    self.status =
                        format!("Exported ODP to {} — {}", p.display(), warnings.join(" "));
                }
                Err(e) => self.status = format!("ODP export failed: {e}"),
            }
        }
    }

    fn export_svg(&mut self) {
        if let Some(p) = pick_save_file("SVG", &["svg"], "slide.svg") {
            let svg = self.deck.slides[self.deck.active_slide].to_svg(&self.deck.theme);
            match std::fs::write(&p, svg) {
                Ok(()) => self.status = format!("Exported slide SVG to {}", p.display()),
                Err(e) => self.status = format!("SVG export failed: {e}"),
            }
        }
    }

    fn export_pdf(&mut self) {
        if let Some(p) = pick_save_file("PDF", &["pdf"], "deck.pdf") {
            match self.deck.to_pdf().save(&p) {
                Ok(()) => self.status = format!("Exported PDF to {}", p.display()),
                Err(e) => self.status = format!("PDF export failed: {e}"),
            }
        }
    }

    fn export_handout_pdf(&mut self) {
        if let Some(p) = pick_save_file("Handout PDF", &["pdf"], "deck_handout.pdf") {
            match self.deck.to_handout_pdf().save(&p) {
                Ok(()) => self.status = format!("Exported Handout PDF to {}", p.display()),
                Err(e) => self.status = format!("Handout PDF export failed: {e}"),
            }
        }
    }

    fn bring_selected_front(&mut self) {
        if let Some(si) = self.sel_el {
            self.push_undo();
            if let Some(new_idx) =
                self.deck.slides[self.deck.active_slide].bring_to_front_returning(si)
            {
                self.sel_el = Some(new_idx);
                self.selected_els = vec![new_idx];
                self.status = "Brought shape to front".into();
            }
        }
    }

    fn send_selected_back(&mut self) {
        if let Some(si) = self.sel_el {
            self.push_undo();
            if let Some(new_idx) =
                self.deck.slides[self.deck.active_slide].send_to_back_returning(si)
            {
                self.sel_el = Some(new_idx);
                self.selected_els = vec![new_idx];
                self.status = "Sent shape to back".into();
            }
        }
    }

    fn bring_selected_forward(&mut self) {
        if let Some(si) = self.sel_el {
            let len = self.deck.slides[self.deck.active_slide].elements.len();
            if si + 1 < len {
                self.push_undo();
                if let Some(new_idx) = self.deck.slides[self.deck.active_slide].bring_forward(si) {
                    self.sel_el = Some(new_idx);
                    self.selected_els = vec![new_idx];
                    self.status = "Moved shape forward".into();
                }
            }
        }
    }

    fn send_selected_backward(&mut self) {
        if let Some(si) = self.sel_el
            && si > 0
        {
            self.push_undo();
            if let Some(new_idx) = self.deck.slides[self.deck.active_slide].send_backward(si) {
                self.sel_el = Some(new_idx);
                self.selected_els = vec![new_idx];
                self.status = "Moved shape backward".into();
            }
        }
    }

    fn active_selection_slice(&self) -> Option<&[usize]> {
        if self.selected_els.is_empty() {
            None
        } else {
            Some(&self.selected_els)
        }
    }

    fn duplicate_active_slide(&mut self) {
        self.push_undo();
        if let Some(new_idx) = self.deck.duplicate_slide(self.deck.active_slide) {
            self.clear_selection();
            self.status = format!("Duplicated slide -> Slide {}", new_idx + 1);
        }
    }

    fn delete_active_slide(&mut self) {
        if self.deck.slides.len() <= 1 {
            self.status = "Cannot delete the last remaining slide".into();
            return;
        }
        self.push_undo();
        if self.deck.delete_slide(self.deck.active_slide) {
            self.clear_selection();
            self.status = "Deleted slide".into();
        }
    }

    fn render_present_mode(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.presenter.sync_total(self.deck.slides.len());
        self.presenter.jump_to(self.deck.active_slide);
        let now = Instant::now();
        if let Some(prev) = self.last_present_tick {
            let dt_ms = now.duration_since(prev).as_millis() as u64;
            self.presenter.advance_time(dt_ms);
        }
        self.last_present_tick = Some(now);

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.exit_present_mode();
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::Space))
            && self.presenter.go_next()
        {
            self.deck.active_slide = self.presenter.current_slide;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) && self.presenter.go_prev() {
            self.deck.active_slide = self.presenter.current_slide;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::N)) {
            self.show_notes = !self.show_notes;
            self.presenter.show_notes = self.show_notes;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::P)) {
            self.presenter.toggle_pause();
        }

        if self.presenter.show_notes {
            ctx.request_repaint_after(Duration::from_millis(500));
            let timer_str = self.presenter.format_elapsed();
            let is_paused = self.presenter.paused;
            let next_title = self
                .presenter
                .next_slide(&self.deck.slides)
                .map(|s| s.title.clone())
                .unwrap_or_else(|| "(End of presentation)".into());
            let notes_text = self.presenter.speaker_notes(&self.deck.slides).to_string();

            egui::Panel::bottom("presenter_notes_drawer")
                .resizable(true)
                .default_size(145.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong(format!(
                            "Speaker Notes — Slide {} / {}",
                            self.presenter.current_slide + 1,
                            self.presenter.total_slides
                        ));
                        ui.separator();
                        ui.label(format!("Next: {next_title}"));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Hide (N)").clicked() {
                                self.show_notes = false;
                                self.presenter.show_notes = false;
                            }
                            if ui.small_button("Reset").clicked() {
                                self.presenter.reset_timer();
                            }
                            if ui
                                .small_button(if is_paused { "Resume (P)" } else { "Pause (P)" })
                                .clicked()
                            {
                                self.presenter.toggle_pause();
                            }
                            ui.monospace(if is_paused {
                                format!("⏸ {timer_str}")
                            } else {
                                format!("⏱ {timer_str}")
                            });
                        });
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        if notes_text.trim().is_empty() {
                            ui.weak("(No speaker notes for this slide)");
                        } else {
                            ui.label(egui::RichText::new(notes_text).size(15.0));
                        }
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(egui::Color32::from_rgb(10, 12, 16)))
            .show(ui, |ui| {
                let avail = ui.available_rect_before_wrap();
                let xf = CanvasTransform::fit(avail, 16.0);
                let slide = &self.deck.slides[self.deck.active_slide];
                render_slide_readonly(
                    ui,
                    xf,
                    slide,
                    &self.deck.theme,
                    &self.deck.title,
                    self.deck.active_slide,
                    self.deck.slides.len(),
                );
                let bg = slide
                    .background_override
                    .unwrap_or(self.deck.theme.background);
                let hint_col = contrasting_egui_color(bg, self.deck.theme.body_color);
                ui.painter_at(xf.rect).text(
                    xf.to_screen(SLIDE_WIDTH - 24.0, SLIDE_HEIGHT - 22.0),
                    egui::Align2::RIGHT_CENTER,
                    "Esc exit  •  N notes  •  ←/→ navigate",
                    egui::FontId::proportional((11.0 * xf.scale).max(9.0)),
                    hint_col,
                );
            });
    }

    fn handle_editor_shortcuts(&mut self, ctx: &egui::Context) {
        if self.palette_open {
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) {
            self.enter_present_mode();
            return;
        }
        if ctx.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::S)) {
            self.save_native(true);
            return;
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S)) {
            self.save_native(false);
            return;
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::O)) {
            self.open_any();
            return;
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
            self.find_open = true;
            return;
        }
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        if ctx.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::Z))
            || ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Y))
        {
            self.redo();
        } else if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z)) {
            self.undo();
        } else if ctx
            .input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
            && (!self.selected_els.is_empty() || self.sel_el.is_some())
        {
            self.delete_selected_shapes();
        }
    }

    fn render_inspector(&mut self, ui: &mut egui::Ui, accent: ColorRgba) {
        ui.heading("Inspector");
        ui.separator();

        if let Some(si) = self.sel_el
            && si < self.deck.slides[self.deck.active_slide].elements.len()
        {
            let count = self.selected_els.len().max(1);
            ui.strong(if count > 1 {
                format!("Shape ({count} selected)")
            } else {
                "Selected Shape".into()
            });

            let mut text_val = self.deck.slides[self.deck.active_slide].elements[si]
                .text
                .clone();
            let mut shape_val = self.deck.slides[self.deck.active_slide].elements[si].shape;
            let mut font_sz = self.deck.slides[self.deck.active_slide].elements[si].font_size;
            let mut x_val = self.deck.slides[self.deck.active_slide].elements[si].x;
            let mut y_val = self.deck.slides[self.deck.active_slide].elements[si].y;
            let mut w_val = self.deck.slides[self.deck.active_slide].elements[si].w;
            let mut h_val = self.deck.slides[self.deck.active_slide].elements[si].h;
            let el_id = self.deck.slides[self.deck.active_slide].elements[si].id;
            let mut rot_deg = self.deck.slides[self.deck.active_slide].element_rotation(el_id);
            let cur_fill = self.deck.slides[self.deck.active_slide].elements[si].fill;
            let cur_group = self.deck.slides[self.deck.active_slide].elements[si].group_id;

            let mut push_before_edit = false;
            let mut changed = false;

            ui.label("Text:");
            let te_resp = ui.add(
                egui::TextEdit::multiline(&mut text_val)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            if te_resp.gained_focus() {
                push_before_edit = true;
            }
            if te_resp.changed() {
                changed = true;
            }

            let mut shape_changed = false;
            ui.horizontal(|ui| {
                ui.label("Kind:");
                egui::ComboBox::from_id_salt("insp_shape_kind")
                    .selected_text(shape_val.label())
                    .show_ui(ui, |ui| {
                        for k in ShapeKind::ALL {
                            if ui.selectable_value(&mut shape_val, k, k.label()).changed() {
                                shape_changed = true;
                            }
                        }
                    });
            });

            let mut new_fill: Option<ColorRgba> = None;
            ui.label("Fill:");
            ui.horizontal_wrapped(|ui| {
                for &(name, col) in COLOR_PRESETS {
                    let selected = col == cur_fill;
                    let (r, resp) =
                        ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
                    ui.painter().rect_filled(r, 3.0, to_egui_color(col));
                    ui.painter().rect_stroke(
                        r,
                        3.0,
                        egui::Stroke::new(
                            if selected { 2.0 } else { 1.0 },
                            if selected {
                                to_egui_color(accent)
                            } else {
                                egui::Color32::GRAY
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    if resp.on_hover_text(name).clicked() {
                        new_fill = Some(col);
                    }
                }
            });
            let mut hex_apply = false;
            ui.horizontal(|ui| {
                ui.label("Hex:");
                let hr =
                    ui.add(egui::TextEdit::singleline(&mut self.fill_hex_buf).desired_width(78.0));
                if ui.small_button("Apply").clicked()
                    || (hr.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    hex_apply = true;
                }
            });
            if hex_apply {
                if let Some(parsed) = ColorRgba::from_hex(&self.fill_hex_buf) {
                    new_fill = Some(parsed);
                } else {
                    self.status = format!("Invalid hex color '{}'", self.fill_hex_buf);
                }
            }

            let mut new_text_color: Option<ColorRgba> = None;
            ui.horizontal(|ui| {
                ui.label("Ink:");
                if ui.small_button("Auto").clicked() {
                    let target_bg = new_fill.unwrap_or(cur_fill);
                    new_text_color = Some(contrasting_text_color(target_bg, ColorRgba::BLACK));
                }
                if ui.small_button("Dark").clicked() {
                    new_text_color = Some(ColorRgba::rgb(15, 23, 42));
                }
                if ui.small_button("Light").clicked() {
                    new_text_color = Some(ColorRgba::rgb(248, 250, 252));
                }
            });

            let mut geom_undo = false;
            let mut geom_changed = false;
            ui.horizontal(|ui| {
                ui.label("Font:");
                let r = ui.add(
                    egui::DragValue::new(&mut font_sz)
                        .range(8.0..=72.0)
                        .speed(0.5),
                );
                geom_undo |= r.gained_focus() || r.drag_started();
                geom_changed |= r.changed();
            });
            ui.horizontal(|ui| {
                ui.label("X:");
                let rx = ui.add(egui::DragValue::new(&mut x_val).speed(1.0));
                geom_undo |= rx.gained_focus() || rx.drag_started();
                geom_changed |= rx.changed();
                ui.label("Y:");
                let ry = ui.add(egui::DragValue::new(&mut y_val).speed(1.0));
                geom_undo |= ry.gained_focus() || ry.drag_started();
                geom_changed |= ry.changed();
            });
            ui.horizontal(|ui| {
                ui.label("W:");
                let rw = ui.add(
                    egui::DragValue::new(&mut w_val)
                        .range(MIN_SHAPE_W..=SLIDE_WIDTH)
                        .speed(1.0),
                );
                geom_undo |= rw.gained_focus() || rw.drag_started();
                geom_changed |= rw.changed();
                ui.label("H:");
                let rh = ui.add(
                    egui::DragValue::new(&mut h_val)
                        .range(MIN_SHAPE_H..=SLIDE_HEIGHT)
                        .speed(1.0),
                );
                geom_undo |= rh.gained_focus() || rh.drag_started();
                geom_changed |= rh.changed();
            });
            let mut rot_undo = false;
            let mut rot_changed = false;
            ui.horizontal(|ui| {
                ui.label("Rotate:");
                let rr = ui.add(
                    egui::Slider::new(&mut rot_deg, -180.0..=180.0)
                        .suffix("°")
                        .step_by(1.0),
                );
                rot_undo |= rr.drag_started() || rr.gained_focus();
                rot_changed |= rr.changed();
                if rot_deg.abs() > 0.01 && ui.small_button("0°").clicked() {
                    rot_deg = 0.0;
                    rot_undo = true;
                    rot_changed = true;
                }
            });

            if push_before_edit
                || geom_undo
                || rot_undo
                || shape_changed
                || new_fill.is_some()
                || new_text_color.is_some()
            {
                self.push_undo();
            }
            if changed
                || shape_changed
                || new_fill.is_some()
                || new_text_color.is_some()
                || geom_changed
            {
                let el = &mut self.deck.slides[self.deck.active_slide].elements[si];
                el.text = text_val;
                el.shape = shape_val;
                if let Some(f) = new_fill {
                    el.fill = f;
                    self.fill_hex_buf = f.to_hash_hex();
                }
                if let Some(tc) = new_text_color {
                    el.text_color = tc;
                }
                el.font_size = font_sz;
                el.x = x_val;
                el.y = y_val;
                el.w = w_val.max(MIN_SHAPE_W);
                el.h = h_val.max(MIN_SHAPE_H);
                self.dirty = true;
            }
            if rot_changed {
                let sel = self.selected_indices_for_ops();
                deck_ops::set_selected_rotation(
                    &mut self.deck.slides[self.deck.active_slide],
                    &sel,
                    rot_deg,
                );
                self.dirty = true;
            }

            ui.separator();
            ui.label("Layers:");
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("Front").clicked() {
                    self.bring_selected_front();
                }
                if ui.small_button("Fwd").clicked() {
                    self.bring_selected_forward();
                }
                if ui.small_button("Bwd").clicked() {
                    self.send_selected_backward();
                }
                if ui.small_button("Back").clicked() {
                    self.send_selected_back();
                }
            });

            if let Some(gid) = cur_group {
                ui.horizontal(|ui| {
                    ui.small(format!("Group #{gid}"));
                    if ui.small_button("Ungroup").clicked() {
                        self.push_undo();
                        let sel = self.selected_els.clone();
                        let n = self.deck.slides[self.deck.active_slide].ungroup_elements(&sel);
                        self.status = format!("Ungrouped {n} shapes");
                    }
                });
            }

            ui.add_space(4.0);
            if ui.button("Delete Shape").clicked() {
                self.delete_selected_shapes();
            }
            ui.separator();
        } else {
            ui.weak("Select a shape to edit properties.\nShift+Click to multi-select.");
            ui.separator();
        }

        // Slide-level properties
        ui.strong("Slide Options");
        let cur_bg_override = self.deck.slides[self.deck.active_slide].background_override;
        ui.label("Slide Background:");
        ui.horizontal_wrapped(|ui| {
            for &(name, col) in COLOR_PRESETS {
                let selected = cur_bg_override == Some(col);
                let (r, resp) =
                    ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::click());
                ui.painter().rect_filled(r, 3.0, to_egui_color(col));
                ui.painter().rect_stroke(
                    r,
                    3.0,
                    egui::Stroke::new(if selected { 2.0 } else { 1.0 }, egui::Color32::GRAY),
                    egui::StrokeKind::Inside,
                );
                if resp.on_hover_text(name).clicked() {
                    self.push_undo();
                    self.deck.slides[self.deck.active_slide].background_override = Some(col);
                }
            }
            if cur_bg_override.is_some() && ui.small_button("Theme").clicked() {
                self.push_undo();
                self.deck.slides[self.deck.active_slide].background_override = None;
            }
        });

        let has_chart = self.deck.slides[self.deck.active_slide].chart.is_some();
        let has_table = self.deck.slides[self.deck.active_slide].table.is_some();
        if has_chart || has_table {
            ui.separator();
            ui.strong("Embedded Media");
            if has_chart && ui.small_button("Remove Chart").clicked() {
                self.push_undo();
                self.deck.slides[self.deck.active_slide].chart = None;
                self.status = "Removed embedded chart".into();
            }
            if has_table && ui.small_button("Remove Table").clicked() {
                self.push_undo();
                self.deck.slides[self.deck.active_slide].table = None;
                self.status = "Removed embedded table".into();
            }
        }
    }

    fn render_editor_canvas(&mut self, ui: &mut egui::Ui, accent: ColorRgba) {
        let slide_idx = self.deck.active_slide;
        let slide_count = self.deck.slides.len();
        let avail_rect = ui.available_rect_before_wrap();
        let xf = CanvasTransform::fit(avail_rect, 18.0);

        // Background click clears selection.
        let bg_resp = ui.interact(
            xf.rect,
            egui::Id::unique("deck_canvas_bg"),
            egui::Sense::click(),
        );
        if bg_resp.clicked() {
            self.clear_selection();
        }

        // Subtle shadow around the slide sheet.
        ui.painter().rect_filled(
            xf.rect.translate(egui::vec2(2.0, 3.0)),
            4.0,
            egui::Color32::from_black_alpha(36),
        );

        let painter = ui.painter_at(xf.rect);
        let bg = self.deck.slides[slide_idx]
            .background_override
            .unwrap_or(self.deck.theme.background);
        let title_col = contrasting_egui_color(bg, self.deck.theme.title_color);
        let body_col = contrasting_egui_color(bg, self.deck.theme.body_color);
        let hint_col = if relative_luminance(bg) < 0.45 {
            egui::Color32::from_rgb(148, 163, 184)
        } else {
            egui::Color32::from_rgb(100, 116, 139)
        };
        let theme_snapshot = self.deck.theme.clone();
        let layout = self.deck.slides[slide_idx].layout;
        let zones = content_zones(&self.deck.slides[slide_idx]);

        draw_slide_backdrop(&painter, xf, &self.deck.slides[slide_idx], &theme_snapshot);

        // Draw subtle snap grid dots when enabled.
        if self.deck.grid_snap && self.deck.grid_size >= 8.0 {
            let step = (self.deck.grid_size * 2.0).max(24.0);
            let dot_col = hint_col.linear_multiply(0.28);
            let mut gx = step;
            while gx < SLIDE_WIDTH {
                let mut gy = step;
                while gy < SLIDE_HEIGHT {
                    painter.circle_filled(xf.to_screen(gx, gy), 1.0, dot_col);
                    gy += step;
                }
                gx += step;
            }
        }

        // Two-column divider cue.
        if layout == SlideLayout::TwoColumn
            && !self.deck.slides[slide_idx].bullets.is_empty()
            && zones.table_rect.is_none()
            && zones.chart_rect.is_none()
        {
            painter.line_segment(
                [
                    xf.to_screen(480.0, zones.bullets_y),
                    xf.to_screen(480.0, zones.bullets_max_y.min(460.0)),
                ],
                egui::Stroke::new(
                    (1.0 * xf.scale).max(0.6),
                    to_egui_color(theme_snapshot.accent).linear_multiply(0.35),
                ),
            );
        }

        // Draw embedded table & chart in their unified layout zones.
        if let (Some(tbl), Some(tr)) = (&self.deck.slides[slide_idx].table, zones.table_rect) {
            draw_slide_table(
                &painter,
                xf.rect_to_screen(tr.x, tr.y, tr.w, tr.h),
                tbl,
                &theme_snapshot,
                xf.scale,
            );
        }
        if let (Some(chart), Some(cr)) = (&self.deck.slides[slide_idx].chart, zones.chart_rect) {
            let chart_clone = chart.clone();
            draw_slide_chart_in_rect(ui, xf.rect_to_screen(cr.x, cr.y, cr.w, cr.h), &chart_clone);
        }

        // Editable title/subtitle/bullets overlaid directly at canonical coordinates.
        let mut need_undo = false;
        let mut made_dirty = false;

        match layout {
            SlideLayout::Title => {
                let tr = xf.rect_to_screen(72.0, 170.0, 816.0, 56.0);
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(tr));
                child.set_clip_rect(tr);
                let r = child.add(
                    egui::TextEdit::singleline(&mut self.deck.slides[slide_idx].title)
                        .font(egui::FontId::proportional((38.0 * xf.scale).max(12.0)))
                        .text_color(title_col)
                        .background_color(egui::Color32::TRANSPARENT)
                        .frame(egui::Frame::NONE)
                        .hint_text(egui::RichText::new("Presentation title").color(hint_col))
                        .desired_width(f32::INFINITY),
                );
                need_undo |= r.gained_focus();
                made_dirty |= r.changed();

                let sr = xf.rect_to_screen(72.0, 236.0, 816.0, 40.0);
                let mut schild = ui.new_child(egui::UiBuilder::new().max_rect(sr));
                schild.set_clip_rect(sr);
                let r2 = schild.add(
                    egui::TextEdit::singleline(&mut self.deck.slides[slide_idx].subtitle)
                        .font(egui::FontId::proportional((20.0 * xf.scale).max(10.0)))
                        .text_color(body_col)
                        .background_color(egui::Color32::TRANSPARENT)
                        .frame(egui::Frame::NONE)
                        .hint_text(egui::RichText::new("Subtitle").color(hint_col))
                        .desired_width(f32::INFINITY),
                );
                need_undo |= r2.gained_focus();
                made_dirty |= r2.changed();
            }
            SlideLayout::SectionHeader => {
                let tr = xf.rect_to_screen(72.0, 176.0, 816.0, 54.0);
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(tr));
                child.set_clip_rect(tr);
                let r = child.add(
                    egui::TextEdit::singleline(&mut self.deck.slides[slide_idx].title)
                        .font(egui::FontId::proportional((36.0 * xf.scale).max(12.0)))
                        .text_color(title_col)
                        .background_color(egui::Color32::TRANSPARENT)
                        .frame(egui::Frame::NONE)
                        .hint_text(egui::RichText::new("Section heading").color(hint_col))
                        .desired_width(f32::INFINITY),
                );
                need_undo |= r.gained_focus();
                made_dirty |= r.changed();

                let sr = xf.rect_to_screen(72.0, 254.0, 816.0, 40.0);
                let mut schild = ui.new_child(egui::UiBuilder::new().max_rect(sr));
                schild.set_clip_rect(sr);
                let r2 = schild.add(
                    egui::TextEdit::singleline(&mut self.deck.slides[slide_idx].subtitle)
                        .font(egui::FontId::proportional((20.0 * xf.scale).max(10.0)))
                        .text_color(body_col)
                        .background_color(egui::Color32::TRANSPARENT)
                        .frame(egui::Frame::NONE)
                        .hint_text(egui::RichText::new("Section subtitle").color(hint_col))
                        .desired_width(f32::INFINITY),
                );
                need_undo |= r2.gained_focus();
                made_dirty |= r2.changed();
            }
            SlideLayout::TitleAndContent | SlideLayout::TwoColumn => {
                let tr = xf.rect_to_screen(64.0, 38.0, 832.0, 48.0);
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(tr));
                child.set_clip_rect(tr);
                let r = child.add(
                    egui::TextEdit::singleline(&mut self.deck.slides[slide_idx].title)
                        .font(egui::FontId::proportional((28.0 * xf.scale).max(11.0)))
                        .text_color(title_col)
                        .background_color(egui::Color32::TRANSPARENT)
                        .frame(egui::Frame::NONE)
                        .hint_text(egui::RichText::new("Slide title").color(hint_col))
                        .desired_width(f32::INFINITY),
                );
                need_undo |= r.gained_focus();
                made_dirty |= r.changed();

                let sr = xf.rect_to_screen(64.0, 100.0, 832.0, 28.0);
                let mut schild = ui.new_child(egui::UiBuilder::new().max_rect(sr));
                schild.set_clip_rect(sr);
                let r2 = schild.add(
                    egui::TextEdit::singleline(&mut self.deck.slides[slide_idx].subtitle)
                        .font(egui::FontId::proportional((15.0 * xf.scale).max(9.0)))
                        .text_color(body_col)
                        .background_color(egui::Color32::TRANSPARENT)
                        .frame(egui::Frame::NONE)
                        .hint_text(egui::RichText::new("Optional subtitle").color(hint_col))
                        .desired_width(f32::INFINITY),
                );
                need_undo |= r2.gained_focus();
                made_dirty |= r2.changed();

                if zones.bullets_w > 0.0 {
                    let bullet_zone = xf.rect_to_screen(
                        zones.bullets_x,
                        zones.bullets_y,
                        zones.bullets_w,
                        (zones.bullets_max_y - zones.bullets_y).max(60.0),
                    );
                    let mut bchild = ui.new_child(egui::UiBuilder::new().max_rect(bullet_zone));
                    bchild.set_clip_rect(bullet_zone);
                    let mut remove_b = None;
                    let mut add_b = false;
                    let bullet_font = (16.0 * xf.scale).max(9.5);
                    egui::ScrollArea::vertical().show(&mut bchild, |ui| {
                        for (bi, b) in self.deck.slides[slide_idx].bullets.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new("•").color(body_col).size(bullet_font),
                                );
                                let br = ui.add(
                                    egui::TextEdit::singleline(b)
                                        .font(egui::FontId::proportional(bullet_font))
                                        .text_color(body_col)
                                        .background_color(egui::Color32::TRANSPARENT)
                                        .frame(egui::Frame::NONE)
                                        .desired_width((ui.available_width() - 26.0).max(40.0)),
                                );
                                need_undo |= br.gained_focus();
                                made_dirty |= br.changed();
                                if ui.small_button("×").clicked() {
                                    remove_b = Some(bi);
                                }
                            });
                        }
                        ui.horizontal(|ui| {
                            let ar = ui.add(
                                egui::TextEdit::singleline(&mut self.new_bullet)
                                    .hint_text(egui::RichText::new("Add bullet...").color(hint_col))
                                    .font(egui::FontId::proportional((14.0 * xf.scale).max(9.0)))
                                    .text_color(body_col)
                                    .background_color(egui::Color32::TRANSPARENT)
                                    .frame(egui::Frame::NONE)
                                    .desired_width((ui.available_width() - 56.0).max(60.0)),
                            );
                            let enter =
                                ar.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if (ui.small_button("+ Add").clicked() || enter)
                                && !self.new_bullet.trim().is_empty()
                            {
                                add_b = true;
                            }
                        });
                    });
                    if let Some(i) = remove_b {
                        self.push_undo();
                        self.deck.slides[slide_idx].bullets.remove(i);
                    }
                    if add_b {
                        self.push_undo();
                        let text = std::mem::take(&mut self.new_bullet);
                        self.deck.slides[slide_idx].bullets.push(text);
                    }
                }
            }
            SlideLayout::Blank => {
                if self.deck.slides[slide_idx].elements.is_empty()
                    && self.deck.slides[slide_idx].chart.is_none()
                    && self.deck.slides[slide_idx].table.is_none()
                {
                    painter.text(
                        xf.rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Blank slide — add shapes, charts, or tables",
                        egui::FontId::proportional((16.0 * xf.scale).max(10.0)),
                        hint_col,
                    );
                }
            }
        }

        if need_undo {
            self.push_undo();
        } else if made_dirty {
            self.dirty = true;
        }

        // Slide footer label.
        painter.text(
            xf.to_screen(64.0, 512.0),
            egui::Align2::LEFT_CENTER,
            format!(
                "{}  |  {} / {}",
                self.deck.title,
                slide_idx + 1,
                slide_count
            ),
            egui::FontId::proportional((10.0 * xf.scale).max(7.5)),
            body_col,
        );

        // Border around slide canvas.
        painter.rect_stroke(
            xf.rect,
            0.0,
            egui::Stroke::new(1.0, egui::Color32::from_rgb(148, 163, 184)),
            egui::StrokeKind::Outside,
        );

        // Interactive vector elements rendered in unified 960x540 space.
        let el_painter = ui.painter_at(xf.rect);
        let el_count = self.deck.slides[slide_idx].elements.len();
        let shift_down = ui.input(|i| i.modifiers.shift);
        let preview_active = self.anim_preview.playing || self.anim_preview.elapsed_ms > 0;
        let ctx = ui.ctx().clone();
        let mut clicked_el: Option<usize> = None;
        let mut drag_started_el: Option<usize> = None;
        let mut drag_delta_el: Option<(usize, egui::Vec2)> = None;
        let mut drag_stopped = false;

        for ei in 0..el_count {
            let el = &self.deck.slides[slide_idx].elements[ei];
            let anim_xf = if preview_active {
                self.anim_preview
                    .transform_for_element(&self.deck.slides[slide_idx], el.id)
            } else {
                deck_ops::ElementAnimTransform::default()
            };
            let base_er = xf.rect_to_screen(el.x, el.y, el.w, el.h);
            let er = egui::Rect::from_center_size(
                base_er.center() + egui::vec2(anim_xf.dx * xf.scale, anim_xf.dy * xf.scale),
                base_er.size() * anim_xf.scale.max(0.01),
            );
            let alpha = anim_xf.alpha.clamp(0.0, 1.0);
            let is_selected = self.selected_els.contains(&ei) || self.sel_el == Some(ei);
            let resp = ui.interact(
                base_er,
                egui::Id::unique(("deck_el", el.id)),
                egui::Sense::click_and_drag(),
            );
            if resp.clicked() {
                clicked_el = Some(ei);
            }
            if resp.drag_started() {
                drag_started_el = Some(ei);
            }
            if resp.dragged() {
                drag_delta_el = Some((ei, resp.drag_delta()));
            }
            if resp.drag_stopped() {
                drag_stopped = true;
            }

            if let Some(img_path) = self.element_images.get(&el.id) {
                el_painter.rect_filled(er, 0.0, to_egui_color(el.fill).linear_multiply(alpha));
                match self.image_cache.get_or_load_file(&ctx, img_path) {
                    Ok(tex) => {
                        let tint = egui::Color32::WHITE.linear_multiply(alpha);
                        draw_fitted_image(&el_painter, er, tex, tint);
                    }
                    Err(err) => {
                        el_painter.text(
                            er.center(),
                            egui::Align2::CENTER_CENTER,
                            format!("{}\n({err})", el.text),
                            egui::FontId::proportional((10.0 * xf.scale).max(7.5)),
                            egui::Color32::from_rgb(185, 28, 28).linear_multiply(alpha),
                        );
                    }
                }
                el_painter.rect_stroke(
                    er,
                    0.0,
                    egui::Stroke::new(
                        if is_selected {
                            2.2
                        } else {
                            (1.0 * xf.scale).max(0.75)
                        },
                        to_egui_color(el.stroke).linear_multiply(alpha),
                    ),
                    egui::StrokeKind::Inside,
                );
            } else {
                draw_vector_shape(
                    &el_painter,
                    er,
                    el.shape,
                    to_egui_color(el.fill).linear_multiply(alpha),
                    egui::Stroke::new(
                        if is_selected {
                            2.2
                        } else {
                            (1.5 * xf.scale).max(0.8)
                        },
                        to_egui_color(el.stroke).linear_multiply(alpha),
                    ),
                    xf.scale,
                );

                if !el.text.is_empty() {
                    let text_center = match el.shape {
                        ShapeKind::Callout => egui::pos2(
                            er.center().x,
                            er.top() + (er.height() - (er.height() * 0.24).clamp(6.0, 22.0)) * 0.5,
                        ),
                        _ => er.center(),
                    };
                    el_painter.text(
                        text_center,
                        egui::Align2::CENTER_CENTER,
                        &el.text,
                        egui::FontId::proportional((el.font_size * xf.scale).max(7.5)),
                        to_egui_color(el.text_color).linear_multiply(alpha),
                    );
                }
            }

            let rot_deg = self.deck.slides[slide_idx].element_rotation(el.id);
            if rot_deg.abs() > 0.01 {
                el_painter.text(
                    egui::pos2(er.right() - 4.0, er.top() + 4.0),
                    egui::Align2::RIGHT_TOP,
                    format!("{rot_deg:.0}°"),
                    egui::FontId::proportional((9.5 * xf.scale).max(8.0)),
                    to_egui_color(accent).linear_multiply(alpha),
                );
            }

            if is_selected {
                el_painter.rect_stroke(
                    er.expand(2.0),
                    2.0,
                    egui::Stroke::new(1.5, to_egui_color(accent)),
                    egui::StrokeKind::Outside,
                );
                if el.group_id.is_some() {
                    el_painter.rect_filled(
                        egui::Rect::from_min_size(
                            egui::pos2(er.left(), er.top() - 12.0),
                            egui::vec2(18.0, 11.0),
                        ),
                        2.0,
                        to_egui_color(accent),
                    );
                    el_painter.text(
                        egui::pos2(er.left() + 9.0, er.top() - 6.5),
                        egui::Align2::CENTER_CENTER,
                        "G",
                        egui::FontId::proportional(8.0),
                        egui::Color32::WHITE,
                    );
                }
            }
        }

        if let Some(ei) = clicked_el {
            if shift_down {
                self.toggle_select(ei);
            } else {
                self.select_single(ei);
            }
        }

        if let Some(ei) = drag_started_el {
            if !self.selected_els.contains(&ei) {
                self.select_single(ei);
            }
            self.push_undo();
            self.drag_anchor = Some(ei);
            self.drag_accum = egui::Vec2::ZERO;
            self.drag_origins = self
                .selected_els
                .iter()
                .filter_map(|&idx| {
                    self.deck.slides[slide_idx]
                        .elements
                        .get(idx)
                        .map(|el| (idx, el.x, el.y))
                })
                .collect();
        }

        if let Some((_, delta)) = drag_delta_el
            && !self.drag_origins.is_empty()
        {
            self.drag_accum += delta;
            let (raw_dx, raw_dy) = xf.vec_to_slide(self.drag_accum);
            let anchor_orig = self
                .drag_anchor
                .and_then(|a| self.drag_origins.iter().find(|&&(i, _, _)| i == a).copied())
                .unwrap_or(self.drag_origins[0]);
            let snapped_dx = self.deck.snap(anchor_orig.1 + raw_dx) - anchor_orig.1;
            let snapped_dy = self.deck.snap(anchor_orig.2 + raw_dy) - anchor_orig.2;
            for &(idx, ox, oy) in &self.drag_origins {
                if let Some(el) = self.deck.slides[slide_idx].elements.get_mut(idx) {
                    el.x = ox + snapped_dx;
                    el.y = oy + snapped_dy;
                }
            }
            self.dirty = true;
        }

        if drag_stopped {
            self.drag_origins.clear();
            self.drag_anchor = None;
            self.drag_accum = egui::Vec2::ZERO;
        }

        // Bottom-right corner resize handle on the primary selected shape.
        let handle_info = self.sel_el.and_then(|si| {
            self.deck.slides[slide_idx]
                .elements
                .get(si)
                .map(|el| (si, el.id, el.x, el.y, el.w, el.h))
        });
        if let Some((si, el_id, ex, ey, ow, oh)) = handle_info {
            let er = xf.rect_to_screen(ex, ey, ow, oh);
            let hrect = egui::Rect::from_center_size(
                er.right_bottom(),
                egui::vec2(RESIZE_HANDLE_PX, RESIZE_HANDLE_PX),
            );
            let hresp = ui
                .interact(
                    hrect,
                    egui::Id::unique(("deck_el_resize", el_id)),
                    egui::Sense::drag(),
                )
                .on_hover_cursor(egui::CursorIcon::ResizeSouthEast);
            el_painter.rect_filled(hrect, 2.0, egui::Color32::WHITE);
            el_painter.rect_stroke(
                hrect,
                2.0,
                egui::Stroke::new(1.8, to_egui_color(accent)),
                egui::StrokeKind::Inside,
            );
            if hresp.drag_started() {
                self.push_undo();
                self.resize_origin = Some((si, ow, oh, egui::Vec2::ZERO));
            }
            if hresp.dragged()
                && let Some((rsi, start_w, start_h, accum)) = self.resize_origin
                && rsi == si
            {
                let next_accum = accum + hresp.drag_delta();
                self.resize_origin = Some((rsi, start_w, start_h, next_accum));
                let (dw, dh) = xf.vec_to_slide(next_accum);
                let new_w = self.deck.snap(start_w + dw).max(MIN_SHAPE_W);
                let new_h = self.deck.snap(start_h + dh).max(MIN_SHAPE_H);
                if let Some(el_mut) = self.deck.slides[slide_idx].elements.get_mut(si) {
                    el_mut.w = new_w;
                    el_mut.h = new_h;
                }
                self.dirty = true;
            }
            if hresp.drag_stopped() {
                self.resize_origin = None;
            }
        }
    }
}

impl eframe::App for DeckApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(217, 119, 6);
        let ctx = ui.ctx().clone();

        if self.present_mode {
            self.render_present_mode(ui, &ctx);
            return;
        }

        // Advance animation preview ONLY while actively playing (0% idle CPU when stopped).
        if self.anim_preview.playing {
            let now = Instant::now();
            let dt_ms = self
                .last_anim_tick
                .map(|prev| now.duration_since(prev).as_millis().min(100) as u32)
                .unwrap_or(0);
            if self.anim_preview.advance(dt_ms) {
                self.last_anim_tick = Some(now);
                ctx.request_repaint_after(Duration::from_millis(16));
            } else {
                self.last_anim_tick = None;
            }
        } else {
            self.last_anim_tick = None;
        }

        let cmds = [
            ("New Deck", ""),
            ("Start Presentation", "F5"),
            ("Duplicate Slide", ""),
            ("Paste Chart/Table from Vellum Clipboard", ""),
            ("Export PPTX", ""),
            ("Export ODP", ""),
            ("Export Slide SVG", ""),
            ("Export PDF", ""),
            ("Export Handout PDF", ""),
            ("Toggle Grid Snap", ""),
            ("Edit: Find & Replace", "Ctrl+F"),
        ];
        if let Some(i) =
            draw_command_palette(&ctx, &mut self.palette_open, &mut self.palette_query, &cmds)
        {
            match i {
                0 => self.new_deck(),
                1 => self.enter_present_mode(),
                2 => self.duplicate_active_slide(),
                3 => self.paste_interop(),
                4 => self.export_pptx(),
                5 => self.export_odp(),
                6 => self.export_svg(),
                7 => self.export_pdf(),
                8 => self.export_handout_pdf(),
                9 => {
                    self.deck.grid_snap = !self.deck.grid_snap;
                    self.status = if self.deck.grid_snap {
                        "Grid snap enabled".into()
                    } else {
                        "Grid snap disabled".into()
                    };
                }
                10 => self.find_open = true,
                _ => {}
            }
        }

        self.handle_editor_shortcuts(&ctx);

        egui::Panel::top("deck_top").show(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Deck",
                &self.deck.title,
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("New Deck").clicked() {
                        self.new_deck();
                        ui.close();
                    }
                    if ui.button("Open... (Ctrl+O)").clicked() {
                        self.open_any();
                        ui.close();
                    }
                    if ui.button("Save (Ctrl+S)").clicked() {
                        self.save_native(false);
                        ui.close();
                    }
                    if ui.button("Save As...").clicked() {
                        self.save_native(true);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Export PPTX...").clicked() {
                        self.export_pptx();
                        ui.close();
                    }
                    if ui.button("Export ODP...").clicked() {
                        self.export_odp();
                        ui.close();
                    }
                    if ui.button("Export Slide SVG...").clicked() {
                        self.export_svg();
                        ui.close();
                    }
                    if ui.button("Export PDF...").clicked() {
                        self.export_pdf();
                        ui.close();
                    }
                    if ui.button("Export Handout PDF...").clicked() {
                        self.export_handout_pdf();
                        ui.close();
                    }
                });
                if ui
                    .add_enabled(self.history.can_undo(), egui::Button::new("Undo"))
                    .clicked()
                {
                    self.undo();
                }
                if ui
                    .add_enabled(self.history.can_redo(), egui::Button::new("Redo"))
                    .clicked()
                {
                    self.redo();
                }
                ui.separator();
                if ui.button("+ Slide").clicked() {
                    self.push_undo();
                    self.deck.add_slide(SlideLayout::TitleAndContent);
                    self.clear_selection();
                    self.status = format!("Added Slide {}", self.deck.active_slide + 1);
                }
                if ui.button("Dup Slide").clicked() {
                    self.duplicate_active_slide();
                }
                if ui.button("+ Shape").clicked() {
                    self.push_undo();
                    let sx = self.deck.snap(96.0);
                    let sy = self.deck.snap(224.0);
                    let s = &mut self.deck.slides[self.deck.active_slide];
                    s.elements.push(SlideElement {
                        id: vellum_core::next_id(),
                        x: sx,
                        y: sy,
                        w: 192.0,
                        h: 64.0,
                        text: "Shape".into(),
                        shape: ShapeKind::RoundedRect,
                        fill: ColorRgba::rgb(254, 243, 199),
                        stroke: accent,
                        text_color: ColorRgba::rgb(15, 23, 42),
                        font_size: 14.0,
                        group_id: None,
                    });
                    let idx = s.elements.len() - 1;
                    self.select_single(idx);
                    self.status = "Added shape".into();
                }
                if ui.button("Insert Image...").clicked() {
                    self.insert_image(&ctx);
                }
                if ui.button("Paste Interop").clicked() {
                    self.paste_interop();
                }
                ui.separator();
                if self.sel_el.is_some() {
                    if ui.small_button("Front").clicked() {
                        self.bring_selected_front();
                    }
                    if ui.small_button("Fwd").clicked() {
                        self.bring_selected_forward();
                    }
                    if ui.small_button("Bwd").clicked() {
                        self.send_selected_backward();
                    }
                    if ui.small_button("Back").clicked() {
                        self.send_selected_back();
                    }
                }
                if ui.small_button("Align L").clicked() {
                    self.push_undo();
                    let sel = self.selected_indices_for_ops();
                    let n = deck_ops::align_selected(
                        &mut self.deck.slides[self.deck.active_slide],
                        &sel,
                        AlignMode::Left,
                    );
                    self.status = format!("Aligned {n} shape(s) Left");
                }
                if ui.small_button("Align C").clicked() {
                    self.push_undo();
                    let sel = self.selected_indices_for_ops();
                    let n = deck_ops::align_selected(
                        &mut self.deck.slides[self.deck.active_slide],
                        &sel,
                        AlignMode::CenterH,
                    );
                    self.status = format!("Aligned {n} shape(s) Center");
                }
                if ui.small_button("Align R").clicked() {
                    self.push_undo();
                    let sel = self.selected_indices_for_ops();
                    let n = deck_ops::align_selected(
                        &mut self.deck.slides[self.deck.active_slide],
                        &sel,
                        AlignMode::Right,
                    );
                    self.status = format!("Aligned {n} shape(s) Right");
                }
                if ui.small_button("Align T").clicked() {
                    self.push_undo();
                    let sel = self.selected_indices_for_ops();
                    let n = deck_ops::align_selected(
                        &mut self.deck.slides[self.deck.active_slide],
                        &sel,
                        AlignMode::Top,
                    );
                    self.status = format!("Aligned {n} shape(s) Top");
                }
                if ui.small_button("Align M").clicked() {
                    self.push_undo();
                    let sel = self.selected_indices_for_ops();
                    let n = deck_ops::align_selected(
                        &mut self.deck.slides[self.deck.active_slide],
                        &sel,
                        AlignMode::MiddleV,
                    );
                    self.status = format!("Aligned {n} shape(s) Middle");
                }
                if ui.small_button("Align B").clicked() {
                    self.push_undo();
                    let sel = self.selected_indices_for_ops();
                    let n = deck_ops::align_selected(
                        &mut self.deck.slides[self.deck.active_slide],
                        &sel,
                        AlignMode::Bottom,
                    );
                    self.status = format!("Aligned {n} shape(s) Bottom");
                }
                if ui.small_button("Dist H").clicked() {
                    self.push_undo();
                    let sel = self.selected_indices_for_ops();
                    let n = deck_ops::distribute_selected(
                        &mut self.deck.slides[self.deck.active_slide],
                        &sel,
                        DistributeMode::Horizontal,
                    );
                    self.status = format!("Distributed {n} shape(s) horizontally");
                }
                if ui.small_button("Dist V").clicked() {
                    self.push_undo();
                    let sel = self.selected_indices_for_ops();
                    let n = deck_ops::distribute_selected(
                        &mut self.deck.slides[self.deck.active_slide],
                        &sel,
                        DistributeMode::Vertical,
                    );
                    self.status = format!("Distributed {n} shape(s) vertically");
                }
                if ui.small_button("Find").clicked() {
                    self.find_open = !self.find_open;
                }
                if self.selected_els.len() >= 2 && ui.small_button("Group").clicked() {
                    self.push_undo();
                    let sel = self.selected_els.clone();
                    if let Some(gid) = self.deck.slides[self.deck.active_slide].group_elements(&sel)
                    {
                        self.status = format!("Grouped {} shapes (#{gid})", sel.len());
                    }
                }
                let has_grouped = self.selected_els.iter().any(|&i| {
                    self.deck.slides[self.deck.active_slide]
                        .elements
                        .get(i)
                        .is_some_and(|e| e.group_id.is_some())
                });
                if has_grouped && ui.small_button("Ungroup").clicked() {
                    self.push_undo();
                    let sel = self.selected_els.clone();
                    let n = self.deck.slides[self.deck.active_slide].ungroup_elements(&sel);
                    self.status = format!("Ungrouped {n} shapes");
                }
                ui.separator();
                if ui.small_button("Clean").clicked() {
                    self.push_undo();
                    self.deck.theme = DeckTheme::vellum_light();
                }
                if ui.small_button("Midnight").clicked() {
                    self.push_undo();
                    self.deck.theme = DeckTheme::midnight();
                }
                if ui.small_button("Amber").clicked() {
                    self.push_undo();
                    self.deck.theme = DeckTheme::amber_studio();
                }
                ui.checkbox(&mut self.deck.grid_snap, "Snap");
                if ui.button("▶ Present").clicked() {
                    self.enter_present_mode();
                }
            });
        });

        egui::Panel::bottom("deck_bottom").show(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "Slide {} / {} | Theme: {} | Undo: {}/{}",
                    self.deck.active_slide + 1,
                    self.deck.slides.len(),
                    self.deck.theme.name,
                    self.history.undo_len(),
                    self.history.redo_len()
                ),
            );
        });

        egui::Panel::left("deck_slides")
            .default_size(185.0)
            .show(ui, |ui| {
                ui.heading("Slides");
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for i in 0..self.deck.slides.len() {
                        if ui
                            .selectable_label(
                                i == self.deck.active_slide,
                                format!("{}. {}", i + 1, self.deck.slides[i].title),
                            )
                            .clicked()
                        {
                            self.deck.active_slide = i;
                            self.clear_selection();
                            self.anim_preview.reset();
                            self.last_anim_tick = None;
                        }
                    }
                });
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("Up").clicked() && self.deck.active_slide > 0 {
                        self.push_undo();
                        let i = self.deck.active_slide;
                        self.deck.move_slide(i, i - 1);
                    }
                    if ui.small_button("Down").clicked()
                        && self.deck.active_slide + 1 < self.deck.slides.len()
                    {
                        self.push_undo();
                        let i = self.deck.active_slide;
                        self.deck.move_slide(i, i + 1);
                    }
                    if ui.small_button("Dup").clicked() {
                        self.duplicate_active_slide();
                    }
                    if ui.small_button("Del").clicked() {
                        self.delete_active_slide();
                    }
                });
            });

        egui::Panel::right("deck_inspector")
            .default_size(225.0)
            .min_size(190.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.render_inspector(ui, accent);
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            let mut cur_layout = self.deck.slides[self.deck.active_slide].layout;
            let mut cur_trans = self.deck.slides[self.deck.active_slide].transition;
            let mut layout_changed = false;
            let mut trans_changed = false;
            ui.horizontal_wrapped(|ui| {
                ui.label("Layout:");
                egui::ComboBox::from_id_salt("slide_layout")
                    .selected_text(cur_layout.label())
                    .show_ui(ui, |ui| {
                        for l in SlideLayout::ALL {
                            if ui.selectable_value(&mut cur_layout, l, l.label()).changed() {
                                layout_changed = true;
                            }
                        }
                    });
                ui.label("Transition:");
                egui::ComboBox::from_id_salt("slide_trans")
                    .selected_text(cur_trans.label())
                    .show_ui(ui, |ui| {
                        for t in TransitionKind::ALL {
                            if ui.selectable_value(&mut cur_trans, t, t.label()).changed() {
                                trans_changed = true;
                            }
                        }
                    });
                if matches!(
                    cur_layout,
                    SlideLayout::TitleAndContent | SlideLayout::TwoColumn
                ) && ui.small_button("+ Bullet").clicked()
                {
                    self.push_undo();
                    self.deck.slides[self.deck.active_slide]
                        .bullets
                        .push("New bullet point".into());
                }
                ui.label("Preset:");
                egui::ComboBox::from_id_salt("slide_layout_preset")
                    .selected_text("Apply Preset")
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        for preset in LayoutPreset::ALL {
                            if ui.selectable_label(false, preset.label()).clicked() {
                                self.push_undo();
                                if deck_ops::apply_preset_to_active_slide(
                                    &mut self.deck,
                                    preset,
                                    &self.active_master,
                                ) {
                                    self.status =
                                        format!("Applied layout preset '{}'", preset.label());
                                }
                            }
                        }
                    });
                ui.label("Master:");
                let cur_master_name = self.active_master.name.clone();
                egui::ComboBox::from_id_salt("slide_master_sel")
                    .selected_text(&cur_master_name)
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for m in [
                            SlideMaster::default(),
                            SlideMaster::midnight(),
                            SlideMaster::amber_studio(),
                        ] {
                            let is_cur = cur_master_name == m.name;
                            if ui.selectable_label(is_cur, &m.name).clicked() {
                                self.active_master = m;
                            }
                        }
                    });
                if ui.small_button("Apply Master").clicked() {
                    self.push_undo();
                    deck_ops::apply_master_to_deck(&mut self.deck, &self.active_master);
                    self.status = format!(
                        "Applied master '{}' to {} slide(s)",
                        self.active_master.name,
                        self.deck.slides.len()
                    );
                }
                ui.separator();
                let preview_label = if self.anim_preview.playing {
                    "■ Stop"
                } else {
                    "▶ Play"
                };
                if ui.small_button(preview_label).clicked() {
                    if self.anim_preview.playing {
                        self.anim_preview.stop();
                        self.last_anim_tick = None;
                        self.status = "Animation preview stopped".into();
                    } else {
                        let slide = &self.deck.slides[self.deck.active_slide];
                        self.anim_preview.start(slide);
                        if self.anim_preview.playing {
                            self.last_anim_tick = Some(Instant::now());
                            ctx.request_repaint_after(Duration::from_millis(16));
                            self.status = format!(
                                "Playing slide animation preview ({} ms)",
                                self.anim_preview.total_duration_ms
                            );
                        } else {
                            self.last_anim_tick = None;
                            self.status = "No animations on this slide to preview".into();
                        }
                    }
                }
                if ui.small_button("Reset").clicked() {
                    self.anim_preview.reset();
                    self.last_anim_tick = None;
                }
                if self.anim_preview.playing || self.anim_preview.elapsed_ms > 0 {
                    ui.monospace(format!(
                        "{}/{}ms",
                        self.anim_preview.elapsed_ms, self.anim_preview.total_duration_ms
                    ));
                }
                ui.weak("960×540 canvas");
            });
            if layout_changed {
                self.push_undo();
                self.deck.slides[self.deck.active_slide].layout = cur_layout;
            }
            if trans_changed {
                self.push_undo();
                self.deck.slides[self.deck.active_slide].transition = cur_trans;
            }
            ui.separator();

            // Reserve bottom space for speaker notes; give the rest to the unified canvas.
            let notes_panel_h = 96.0;
            let full = ui.available_rect_before_wrap();
            let canvas_h = (full.height() - notes_panel_h).max(160.0);
            let canvas_rect =
                egui::Rect::from_min_size(full.min, egui::vec2(full.width(), canvas_h));
            ui.allocate_rect(canvas_rect, egui::Sense::hover());
            let mut canvas_ui = ui.new_child(egui::UiBuilder::new().max_rect(canvas_rect));
            canvas_ui.set_clip_rect(canvas_rect);
            self.render_editor_canvas(&mut canvas_ui, accent);

            ui.separator();
            ui.label("Speaker Notes:");
            let nr = ui.add(
                egui::TextEdit::multiline(&mut self.deck.slides[self.deck.active_slide].notes)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
            if nr.gained_focus() {
                self.push_undo();
            } else if nr.changed() {
                self.dirty = true;
            }
        });

        if self.find_open {
            let mut open = self.find_open;
            let mut do_find = false;
            let mut do_replace = false;
            let mut jump_slide: Option<usize> = None;
            egui::Window::new("Find & Replace")
                .open(&mut open)
                .default_width(380.0)
                .resizable(true)
                .show(&ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Find:");
                        ui.text_edit_singleline(&mut self.find_query);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Replace:");
                        ui.text_edit_singleline(&mut self.replace_query);
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.find_case_sensitive, "Case sensitive");
                        if ui.button("Find All").clicked() {
                            do_find = true;
                        }
                        if ui.button("Replace All").clicked() {
                            do_replace = true;
                        }
                    });
                    if !self.find_status.is_empty() {
                        ui.small(&self.find_status);
                    }
                    if !self.find_results.is_empty() {
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .max_height(160.0)
                            .show(ui, |ui| {
                                for m in &self.find_results {
                                    ui.horizontal(|ui| {
                                        ui.label(format!(
                                            "Slide {} ({:?}, {} match{})",
                                            m.slide_index + 1,
                                            m.location,
                                            m.count,
                                            if m.count == 1 { "" } else { "es" }
                                        ));
                                        if ui.small_button("Go").clicked() {
                                            jump_slide = Some(m.slide_index);
                                        }
                                    });
                                }
                            });
                    }
                });
            self.find_open = open;
            if do_find {
                self.find_results =
                    deck_ops::search_deck(&self.deck, &self.find_query, self.find_case_sensitive);
                self.find_status = format!("{} match location(s) found", self.find_results.len());
            }
            if do_replace && !self.find_query.is_empty() {
                self.push_undo();
                let summary = deck_ops::replace_all_in_deck(
                    &mut self.deck,
                    &self.find_query,
                    &self.replace_query,
                    self.find_case_sensitive,
                );
                self.find_status = format!(
                    "Replaced {} occurrence(s) across {} slide(s)",
                    summary.total_replacements, summary.slides_affected
                );
                self.status = self.find_status.clone();
                self.find_results =
                    deck_ops::search_deck(&self.deck, &self.find_query, self.find_case_sensitive);
            }
            if let Some(si) = jump_slide
                && si < self.deck.slides.len()
            {
                self.deck.active_slide = si;
                self.clear_selection();
                self.status = format!("Jumped to Slide {}", si + 1);
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Deck — Offline Presentations",
        [1240.0, 780.0],
        |cc| Box::new(DeckApp::new(cc)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_transform_preserves_16x9_aspect_and_roundtrips() {
        let avail = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let xf = CanvasTransform::fit(avail, 20.0);
        let ratio = xf.rect.width() / xf.rect.height();
        assert!((ratio - (SLIDE_WIDTH / SLIDE_HEIGHT)).abs() < 0.001);

        let p = xf.to_screen(480.0, 270.0);
        assert!((p.x - avail.center().x).abs() < 0.01);
        assert!((p.y - avail.center().y).abs() < 0.01);

        let (dx, dy) = xf.vec_to_slide(egui::vec2(96.0 * xf.scale, 54.0 * xf.scale));
        assert!((dx - 96.0).abs() < 0.01);
        assert!((dy - 54.0).abs() < 0.01);
    }

    #[test]
    fn contrast_and_elapsed_helpers_behave_cleanly() {
        let midnight = DeckTheme::midnight().background;
        let light = DeckTheme::vellum_light().background;
        let dark_ink = ColorRgba::rgb(15, 23, 42);
        let white_ink = ColorRgba::WHITE;

        // Dark background forces bright ink even if dark ink is requested.
        let on_dark = contrasting_egui_color(midnight, dark_ink);
        assert!(on_dark.r() > 200 && on_dark.g() > 200 && on_dark.b() > 200);

        // Light background forces dark ink even if white ink is requested.
        let on_light = contrasting_egui_color(light, white_ink);
        assert!(on_light.r() < 40 && on_light.g() < 40 && on_light.b() < 50);

        assert_eq!(format_elapsed(5), "00:05");
        assert_eq!(format_elapsed(125), "02:05");
        assert_eq!(format_elapsed(3661), "01:01:01");
    }
}
