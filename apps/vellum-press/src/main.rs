//! Vellum Press — Offline Desktop Publishing with draggable/resizable frames,
//! rulers, bleed/crop marks, multi-column text flow, CMYK-aware print-ready
//! PDF export (`/BleedBox` & `/TrimBox`), undo/redo history, and templates.

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[allow(dead_code)]
mod press_ops;
use vellum_core::{ColorRgba, HistoryStack, PageSize, SuitePreferences};
use vellum_pdf::{PdfDocument, PdfFont, PdfPage, estimate_text_width};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    ImageTextureCache, apply_vellum_theme, decode_image_file, draw_app_header,
    draw_command_palette, draw_status_bar, pick_open_file, pick_save_file, run_vellum_app,
    to_egui_color,
};

const MIN_FRAME_W: f32 = 36.0;
const MIN_FRAME_H: f32 = 24.0;
const GRID_PT: f32 = 12.0;
const MARGIN_GUIDE_PT: f32 = 36.0;
const ZOOM_LEVELS: &[f32] = &[0.5, 0.75, 1.0, 1.25];

const FILL_PRESETS: &[(&str, ColorRgba)] = &[
    ("White", ColorRgba::WHITE),
    ("Ice", ColorRgba::rgb(248, 250, 252)),
    ("Slate", ColorRgba::rgb(241, 245, 249)),
    ("Teal", ColorRgba::rgb(13, 148, 136)),
    ("Blue", ColorRgba::rgb(37, 99, 235)),
    ("Amber", ColorRgba::rgb(217, 119, 6)),
    ("Plum", ColorRgba::rgb(124, 58, 237)),
    ("Rose", ColorRgba::rgb(225, 29, 72)),
    ("Ink", ColorRgba::rgb(15, 23, 42)),
];

const TEXT_COLOR_PRESETS: &[(&str, ColorRgba)] = &[
    ("Black", ColorRgba::BLACK),
    ("Ink", ColorRgba::rgb(15, 23, 42)),
    ("Slate", ColorRgba::rgb(71, 85, 105)),
    ("White", ColorRgba::WHITE),
    ("Teal", ColorRgba::rgb(13, 148, 136)),
    ("Blue", ColorRgba::rgb(37, 99, 235)),
    ("Rose", ColorRgba::rgb(190, 24, 93)),
    ("Amber", ColorRgba::rgb(180, 83, 9)),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum FrameKind {
    Text,
    Banner,
    ImagePlaceholder,
}

impl FrameKind {
    fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Banner => "Banner",
            Self::ImagePlaceholder => "Image",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

impl TextAlign {
    fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Center => "Center",
            Self::Right => "Right",
        }
    }

    fn to_egui(self) -> egui::Align {
        match self {
            Self::Left => egui::Align::LEFT,
            Self::Center => egui::Align::Center,
            Self::Right => egui::Align::RIGHT,
        }
    }
}

fn default_columns() -> u8 {
    1
}

fn default_leading_ratio() -> f32 {
    1.25
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LayoutFrame {
    id: u64,
    kind: FrameKind,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    content: String,
    fill: ColorRgba,
    #[serde(default)]
    text_color: Option<ColorRgba>,
    font_size: f32,
    #[serde(default)]
    bold: bool,
    #[serde(default)]
    italic: bool,
    #[serde(default)]
    align: TextAlign,
    #[serde(default = "default_columns")]
    columns: u8,
    #[serde(default = "default_leading_ratio")]
    leading_ratio: f32,
    #[serde(default)]
    tracking_em: f32,
    #[serde(default)]
    image_path: Option<String>,
}

impl LayoutFrame {
    fn effective_text_color(&self) -> ColorRgba {
        self.text_color
            .unwrap_or(if self.kind == FrameKind::Banner {
                ColorRgba::WHITE
            } else {
                ColorRgba::BLACK
            })
    }

    fn typography_metrics(&self) -> press_ops::TypographyMetrics {
        press_ops::TypographyMetrics::new(self.font_size)
            .with_leading(self.leading_ratio)
            .with_tracking_em(self.tracking_em)
    }

    fn pdf_font(&self) -> PdfFont {
        let is_bold = self.bold || self.kind == FrameKind::Banner;
        match (is_bold, self.italic) {
            (true, true) => PdfFont::HelveticaBoldOblique,
            (true, false) => PdfFont::HelveticaBold,
            (false, true) => PdfFont::HelveticaOblique,
            (false, false) => PdfFont::Helvetica,
        }
    }

    fn display_image_name(&self) -> String {
        self.image_path
            .as_deref()
            .and_then(|p| std::path::Path::new(p).file_name())
            .map(|n| n.to_string_lossy().to_string())
            .or_else(|| self.image_path.clone())
            .unwrap_or_else(|| "(no image selected)".into())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Publication {
    title: String,
    page_size: PageSize,
    #[serde(default)]
    bleed_pt: f32,
    #[serde(default)]
    use_cmyk: bool,
    pages: Vec<Vec<LayoutFrame>>,
}

fn new_frame(
    id: u64,
    kind: FrameKind,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    content: &str,
    fill: ColorRgba,
    font_size: f32,
) -> LayoutFrame {
    LayoutFrame {
        id,
        kind,
        x,
        y,
        w,
        h,
        content: content.into(),
        fill,
        text_color: None,
        font_size,
        bold: kind == FrameKind::Banner,
        italic: false,
        align: if kind == FrameKind::Banner {
            TextAlign::Center
        } else {
            TextAlign::Left
        },
        columns: 1,
        leading_ratio: default_leading_ratio(),
        tracking_em: 0.0,
        image_path: None,
    }
}

/// Computes an aspect-ratio-preserving `(x, y, w, h)` rect fitted inside `bounds`.
fn fit_box_preserving_aspect(
    bx: f32,
    by: f32,
    bw: f32,
    bh: f32,
    img_w: f32,
    img_h: f32,
) -> (f32, f32, f32, f32) {
    if img_w <= 0.0 || img_h <= 0.0 || bw <= 0.0 || bh <= 0.0 {
        return (bx, by, bw.max(1.0), bh.max(1.0));
    }
    let scale = (bw / img_w).min(bh / img_h);
    let w = (img_w * scale).max(1.0);
    let h = (img_h * scale).max(1.0);
    (bx + (bw - w) * 0.5, by + (bh - h) * 0.5, w, h)
}

fn snap_pt(val: f32, snap: bool) -> f32 {
    if snap {
        (val / GRID_PT).round() * GRID_PT
    } else {
        val
    }
}

fn format_cmyk(color: ColorRgba) -> String {
    let (c, m, y, k) = color.to_pdf_cmyk();
    format!(
        "C {:.0}%  M {:.0}%  Y {:.0}%  K {:.0}%",
        c * 100.0,
        m * 100.0,
        y * 100.0,
        k * 100.0
    )
}

/// Ensures `pub_.pages` has at least one page, clamps `active_page`, and keeps
/// `sel_frame` within the active page bounds.
fn clamp_selection(pub_: &mut Publication, active_page: &mut usize, sel_frame: &mut Option<usize>) {
    if pub_.pages.is_empty() {
        pub_.pages.push(Vec::new());
    }
    if *active_page >= pub_.pages.len() {
        *active_page = pub_.pages.len() - 1;
    }
    let len = pub_.pages[*active_page].len();
    if let Some(idx) = *sel_frame
        && idx >= len
    {
        *sel_frame = if len > 0 { Some(len - 1) } else { None };
    }
}

/// Deletes the active page while guaranteeing at least one page remains.
fn delete_page(
    pub_: &mut Publication,
    active_page: &mut usize,
    sel_frame: &mut Option<usize>,
) -> bool {
    if pub_.pages.len() <= 1 {
        return false;
    }
    let idx = (*active_page).min(pub_.pages.len() - 1);
    pub_.pages.remove(idx);
    *sel_frame = None;
    clamp_selection(pub_, active_page, sel_frame);
    true
}

/// Duplicates the active page with fresh frame IDs and switches to the copy.
fn duplicate_page(pub_: &mut Publication, active_page: &mut usize, sel_frame: &mut Option<usize>) {
    clamp_selection(pub_, active_page, sel_frame);
    let cloned: Vec<LayoutFrame> = pub_.pages[*active_page]
        .iter()
        .map(|f| {
            let mut nf = f.clone();
            nf.id = vellum_core::next_id();
            nf
        })
        .collect();
    let insert_at = (*active_page + 1).min(pub_.pages.len());
    pub_.pages.insert(insert_at, cloned);
    *active_page = insert_at;
    *sel_frame = None;
}

/// Splits text evenly across `1..=3` columns. Uses paragraph distribution when
/// enough lines exist, otherwise splits whitespace-delimited words evenly.
fn split_into_columns(text: &str, columns: u8) -> Vec<String> {
    let cols = columns.clamp(1, 3) as usize;
    if cols == 1 {
        return vec![text.to_string()];
    }
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() >= cols {
        let mut buckets = vec![Vec::<&str>::new(); cols];
        let base = lines.len() / cols;
        let rem = lines.len() % cols;
        let mut start = 0usize;
        for (i, bucket) in buckets.iter_mut().enumerate() {
            let count = base + usize::from(i < rem);
            bucket.extend_from_slice(&lines[start..start + count]);
            start += count;
        }
        return buckets.into_iter().map(|b| b.join("\n")).collect();
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return vec![String::new(); cols];
    }
    let mut buckets = vec![Vec::<&str>::new(); cols];
    let base = words.len() / cols;
    let rem = words.len() % cols;
    let mut start = 0usize;
    for (i, bucket) in buckets.iter_mut().enumerate() {
        let count = base + usize::from(i < rem);
        if start < words.len() {
            let end = (start + count).min(words.len());
            bucket.extend_from_slice(&words[start..end]);
            start = end;
        }
    }
    buckets.into_iter().map(|b| b.join(" ")).collect()
}

/// Word-wraps text to fit `max_width_pt` using `vellum_pdf::estimate_text_width`.
fn wrap_pdf_lines(text: &str, font: PdfFont, size_pt: f32, max_width_pt: f32) -> Vec<String> {
    let max_w = max_width_pt.max(size_pt.max(1.0));
    let mut out = Vec::new();
    for para in text.split('\n') {
        if para.trim().is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = String::new();
        for word in para.split_whitespace() {
            if line.is_empty() {
                if estimate_text_width(word, font, size_pt) <= max_w {
                    line.push_str(word);
                } else {
                    let mut chunk = String::new();
                    for ch in word.chars() {
                        chunk.push(ch);
                        if estimate_text_width(&chunk, font, size_pt) > max_w
                            && chunk.len() > ch.len_utf8()
                        {
                            chunk.pop();
                            out.push(chunk);
                            chunk = ch.to_string();
                        }
                    }
                    line = chunk;
                }
            } else {
                let candidate = format!("{line} {word}");
                if estimate_text_width(&candidate, font, size_pt) <= max_w {
                    line = candidate;
                } else {
                    out.push(line);
                    line = word.to_string();
                }
            }
        }
        if !line.is_empty() {
            out.push(line);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_aligned_pdf_lines(
    page: &mut PdfPage,
    text: &str,
    x: f32,
    y_top: f32,
    w: f32,
    max_y_bottom: f32,
    font: PdfFont,
    size_pt: f32,
    leading_ratio: f32,
    align: TextAlign,
    color: ColorRgba,
) {
    let lines = wrap_pdf_lines(text, font, size_pt, w);
    let metrics = press_ops::TypographyMetrics::new(size_pt).with_leading(leading_ratio);
    let step = metrics.line_height_pt().max(size_pt + 1.0);
    let mut cy = y_top;
    for line in lines {
        if cy + size_pt > max_y_bottom {
            break;
        }
        if !line.is_empty() {
            let lw = estimate_text_width(&line, font, size_pt);
            let lx = match align {
                TextAlign::Left => x,
                TextAlign::Center => x + ((w - lw) * 0.5).max(0.0),
                TextAlign::Right => x + (w - lw).max(0.0),
            };
            page.draw_text(&line, lx, cy, font, size_pt, color);
        }
        cy += step;
    }
}

impl Publication {
    fn template(name: &str) -> Self {
        match name {
            "card" => Self {
                title: "Business Card".into(),
                page_size: PageSize::BusinessCard,
                bleed_pt: 9.0,
                use_cmyk: true,
                pages: vec![vec![
                    new_frame(
                        1,
                        FrameKind::Banner,
                        0.0,
                        0.0,
                        252.0,
                        36.0,
                        "VELLUM STUDIO",
                        ColorRgba::rgb(13, 148, 136),
                        13.0,
                    ),
                    new_frame(
                        2,
                        FrameKind::Text,
                        18.0,
                        50.0,
                        216.0,
                        72.0,
                        "Your Name\nPrincipal Engineer\nhello@example.local",
                        ColorRgba::WHITE,
                        11.0,
                    ),
                ]],
            },
            "brochure" => Self {
                title: "Tri-Fold Brochure".into(),
                page_size: PageSize::Letter,
                bleed_pt: 9.0,
                use_cmyk: true,
                pages: vec![vec![
                    new_frame(
                        1,
                        FrameKind::Banner,
                        36.0,
                        36.0,
                        540.0,
                        72.0,
                        "Tri-Fold Product Brochure",
                        ColorRgba::rgb(13, 148, 136),
                        24.0,
                    ),
                    new_frame(
                        2,
                        FrameKind::Text,
                        36.0,
                        128.0,
                        168.0,
                        280.0,
                        "Panel 1\n\nOverview of features, offline privacy, and zero-telemetry craft.",
                        ColorRgba::rgb(248, 250, 252),
                        12.0,
                    ),
                    new_frame(
                        3,
                        FrameKind::Text,
                        222.0,
                        128.0,
                        168.0,
                        280.0,
                        "Panel 2\n\nPerformance benchmarks, technical specs, and fast native layout.",
                        ColorRgba::rgb(248, 250, 252),
                        12.0,
                    ),
                    new_frame(
                        4,
                        FrameKind::Text,
                        408.0,
                        128.0,
                        168.0,
                        280.0,
                        "Panel 3\n\nLocal licensing, print-ready CMYK exports, and contact info.",
                        ColorRgba::rgb(248, 250, 252),
                        12.0,
                    ),
                ]],
            },
            _ => Self {
                title: "Event Flyer".into(),
                page_size: PageSize::Letter,
                bleed_pt: 9.0,
                use_cmyk: false,
                pages: vec![vec![
                    new_frame(
                        1,
                        FrameKind::Banner,
                        48.0,
                        48.0,
                        516.0,
                        88.0,
                        "COMMUNITY SUMMIT 2027",
                        ColorRgba::rgb(13, 148, 136),
                        26.0,
                    ),
                    new_frame(
                        2,
                        FrameKind::ImagePlaceholder,
                        48.0,
                        160.0,
                        516.0,
                        200.0,
                        "Hero Artwork Frame",
                        ColorRgba::rgb(241, 245, 249),
                        14.0,
                    ),
                    new_frame(
                        3,
                        FrameKind::Text,
                        48.0,
                        384.0,
                        516.0,
                        120.0,
                        "Join us offline for fast software craft.\nLocation: Local Hall  |  Entry: Free",
                        ColorRgba::WHITE,
                        15.0,
                    ),
                ]],
            },
        }
    }

    fn to_pdf(&self) -> PdfDocument {
        self.to_pdf_with_warnings().0
    }

    fn to_pdf_with_warnings(&self) -> (PdfDocument, Vec<String>) {
        let (pw, ph) = self.page_size.dimensions_pt();
        let bleed = self.bleed_pt.max(0.0);
        let mut warnings = Vec::new();
        let mut doc = PdfDocument::new(&self.title);
        doc.set_creator("Vellum Press");
        doc.set_subject(format!(
            "{} — {} page(s){}",
            self.page_size.label(),
            self.pages.len(),
            if self.use_cmyk { " (CMYK)" } else { "" }
        ));
        let pages: &[Vec<LayoutFrame>] = &self.pages;
        for (page_idx, frames) in pages.iter().enumerate() {
            let mut page = PdfPage::new(pw + bleed * 2.0, ph + bleed * 2.0);
            if bleed > 0.0 {
                page.set_bleed_pt(bleed);
            }
            for f in frames {
                let fx = f.x + bleed;
                let fy = f.y + bleed;
                if self.use_cmyk {
                    page.fill_rect_cmyk(fx, fy, f.w, f.h, f.fill);
                } else {
                    page.fill_rect(fx, fy, f.w, f.h, f.fill);
                }
                page.stroke_rect(fx, fy, f.w, f.h, ColorRgba::rgb(203, 213, 225), 0.75);
                let fg = f.effective_text_color();
                let font = f.pdf_font();
                if f.kind == FrameKind::ImagePlaceholder {
                    let mut embedded = false;
                    if let Some(path_str) = f
                        .image_path
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        match decode_image_file(std::path::Path::new(path_str)) {
                            Ok(decoded) => {
                                let (ix, iy, iw, ih) = fit_box_preserving_aspect(
                                    fx,
                                    fy,
                                    f.w,
                                    f.h,
                                    decoded.width as f32,
                                    decoded.height as f32,
                                );
                                let has_alpha = decoded.rgba.chunks_exact(4).any(|px| px[3] < 255);
                                let draw_res = if has_alpha {
                                    page.draw_image_rgba(
                                        ix,
                                        iy,
                                        iw,
                                        ih,
                                        decoded.width,
                                        decoded.height,
                                        &decoded.rgba,
                                    )
                                } else {
                                    let rgb = decoded.to_rgb();
                                    page.draw_image_rgb(
                                        ix,
                                        iy,
                                        iw,
                                        ih,
                                        decoded.width,
                                        decoded.height,
                                        &rgb,
                                    )
                                };
                                match draw_res {
                                    Ok(()) => embedded = true,
                                    Err(e) => warnings.push(format!(
                                        "P{} frame #{}: failed to embed '{}': {e}",
                                        page_idx + 1,
                                        f.id,
                                        f.display_image_name()
                                    )),
                                }
                            }
                            Err(e) => warnings.push(format!(
                                "P{} frame #{}: missing/invalid image '{}': {e}",
                                page_idx + 1,
                                f.id,
                                f.display_image_name()
                            )),
                        }
                    }
                    if !embedded {
                        let cross = ColorRgba::rgb(148, 163, 184);
                        page.draw_dashed_line(
                            fx + 6.0,
                            fy + 6.0,
                            fx + f.w - 6.0,
                            fy + f.h - 6.0,
                            cross,
                            0.75,
                            4.0,
                        );
                        page.draw_dashed_line(
                            fx + f.w - 6.0,
                            fy + 6.0,
                            fx + 6.0,
                            fy + f.h - 6.0,
                            cross,
                            0.75,
                            4.0,
                        );
                        let caption = format!("[IMAGE] {}\n{}", f.content, f.display_image_name());
                        draw_aligned_pdf_lines(
                            &mut page,
                            &caption,
                            fx + 12.0,
                            fy + (f.h * 0.5 - f.font_size * 1.3).max(8.0),
                            (f.w - 24.0).max(20.0),
                            fy + f.h - 6.0,
                            font,
                            f.font_size.min(18.0),
                            f.leading_ratio,
                            TextAlign::Center,
                            ColorRgba::rgb(51, 65, 85),
                        );
                    }
                } else {
                    let cols = f.columns.clamp(1, 3);
                    let pad = 12.0;
                    let inner_w = (f.w - pad * 2.0).max(20.0);
                    let gap = if cols > 1 { 12.0 } else { 0.0 };
                    let col_w = ((inner_w - gap * (cols as f32 - 1.0)) / cols as f32).max(16.0);
                    let chunks = split_into_columns(&f.content, cols);
                    for (ci, chunk) in chunks.iter().enumerate() {
                        let cx = fx + pad + ci as f32 * (col_w + gap);
                        draw_aligned_pdf_lines(
                            &mut page,
                            chunk,
                            cx,
                            fy + 12.0,
                            col_w,
                            fy + f.h - 6.0,
                            font,
                            f.font_size,
                            f.leading_ratio,
                            f.align,
                            fg,
                        );
                        if ci > 0 {
                            let dx = cx - gap * 0.5;
                            page.draw_line(
                                dx,
                                fy + 10.0,
                                dx,
                                fy + f.h - 10.0,
                                ColorRgba::rgb(226, 232, 240),
                                0.5,
                            );
                        }
                    }
                }
            }
            if bleed > 0.0 {
                page.draw_crop_marks(bleed);
            }
            doc.add_page(page);
        }
        (doc, warnings)
    }
}

fn page_size_key(ps: PageSize) -> &'static str {
    match ps {
        PageSize::Letter => "Letter",
        PageSize::A4 => "A4",
        PageSize::Legal => "Legal",
        PageSize::Tabloid => "Tabloid",
        PageSize::BusinessCard => "Business Card",
        PageSize::Widescreen16x9 => "Widescreen 16:9",
        PageSize::Standard4x3 => "Standard 4:3",
        PageSize::Custom { .. } => "Custom",
    }
}

fn draw_rulers(
    painter: &egui::Painter,
    canvas_origin: egui::Pos2,
    ruler_size: f32,
    bleed_px: f32,
    pw: f32,
    ph: f32,
    zoom: f32,
    dark_mode: bool,
) {
    let bg = if dark_mode {
        egui::Color32::from_rgb(30, 41, 59)
    } else {
        egui::Color32::from_rgb(241, 245, 249)
    };
    let tick_col = if dark_mode {
        egui::Color32::from_rgb(148, 163, 184)
    } else {
        egui::Color32::from_rgb(100, 116, 139)
    };
    let border_col = if dark_mode {
        egui::Color32::from_rgb(51, 65, 85)
    } else {
        egui::Color32::from_rgb(203, 213, 225)
    };
    let total_w = bleed_px * 2.0 + pw * zoom;
    let total_h = bleed_px * 2.0 + ph * zoom;

    let corner = egui::Rect::from_min_size(canvas_origin, egui::vec2(ruler_size, ruler_size));
    let top_rect = egui::Rect::from_min_size(
        canvas_origin + egui::vec2(ruler_size, 0.0),
        egui::vec2(total_w, ruler_size),
    );
    let left_rect = egui::Rect::from_min_size(
        canvas_origin + egui::vec2(0.0, ruler_size),
        egui::vec2(ruler_size, total_h),
    );
    painter.rect_filled(corner, 0.0, bg);
    painter.rect_filled(top_rect, 0.0, bg);
    painter.rect_filled(left_rect, 0.0, bg);
    painter.rect_stroke(
        corner,
        0.0,
        egui::Stroke::new(1.0, border_col),
        egui::StrokeKind::Inside,
    );
    painter.rect_stroke(
        top_rect,
        0.0,
        egui::Stroke::new(1.0, border_col),
        egui::StrokeKind::Inside,
    );
    painter.rect_stroke(
        left_rect,
        0.0,
        egui::Stroke::new(1.0, border_col),
        egui::StrokeKind::Inside,
    );
    painter.text(
        corner.center(),
        egui::Align2::CENTER_CENTER,
        "in",
        egui::FontId::proportional(9.0),
        tick_col,
    );

    let trim_left = top_rect.left() + bleed_px;
    let trim_top = left_rect.top() + bleed_px;
    let max_x_in = (pw / 72.0).ceil() as i32;
    for q in 0..=(max_x_in * 4) {
        let pt = q as f32 * 18.0;
        if pt > pw + 0.5 {
            break;
        }
        let x = trim_left + pt * zoom;
        let tick_h = if q % 4 == 0 {
            ruler_size * 0.65
        } else if q % 2 == 0 {
            ruler_size * 0.42
        } else {
            ruler_size * 0.25
        };
        painter.line_segment(
            [
                egui::pos2(x, top_rect.bottom() - tick_h),
                egui::pos2(x, top_rect.bottom()),
            ],
            egui::Stroke::new(0.8, tick_col),
        );
        if q % 4 == 0 {
            painter.text(
                egui::pos2(x + 2.0, top_rect.top() + 2.0),
                egui::Align2::LEFT_TOP,
                format!("{}", q / 4),
                egui::FontId::proportional(9.0),
                tick_col,
            );
        }
    }
    let max_y_in = (ph / 72.0).ceil() as i32;
    for q in 0..=(max_y_in * 4) {
        let pt = q as f32 * 18.0;
        if pt > ph + 0.5 {
            break;
        }
        let y = trim_top + pt * zoom;
        let tick_w = if q % 4 == 0 {
            ruler_size * 0.65
        } else if q % 2 == 0 {
            ruler_size * 0.42
        } else {
            ruler_size * 0.25
        };
        painter.line_segment(
            [
                egui::pos2(left_rect.right() - tick_w, y),
                egui::pos2(left_rect.right(), y),
            ],
            egui::Stroke::new(0.8, tick_col),
        );
        if q % 4 == 0 {
            painter.text(
                egui::pos2(left_rect.left() + 2.0, y + 2.0),
                egui::Align2::LEFT_TOP,
                format!("{}", q / 4),
                egui::FontId::proportional(9.0),
                tick_col,
            );
        }
    }
}

fn draw_canvas_crop_marks(painter: &egui::Painter, bleed_rect: egui::Rect, bleed_px: f32) {
    let c = egui::Color32::from_gray(90);
    let m = (bleed_px * 0.7).max(6.0).min(bleed_px);
    let stroke = egui::Stroke::new(0.9, c);
    let (l, r, t, b) = (
        bleed_rect.left(),
        bleed_rect.right(),
        bleed_rect.top(),
        bleed_rect.bottom(),
    );
    // Top-left
    painter.line_segment(
        [egui::pos2(l, t + bleed_px), egui::pos2(l + m, t + bleed_px)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(l + bleed_px, t), egui::pos2(l + bleed_px, t + m)],
        stroke,
    );
    // Top-right
    painter.line_segment(
        [egui::pos2(r - m, t + bleed_px), egui::pos2(r, t + bleed_px)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(r - bleed_px, t), egui::pos2(r - bleed_px, t + m)],
        stroke,
    );
    // Bottom-left
    painter.line_segment(
        [egui::pos2(l, b - bleed_px), egui::pos2(l + m, b - bleed_px)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(l + bleed_px, b - m), egui::pos2(l + bleed_px, b)],
        stroke,
    );
    // Bottom-right
    painter.line_segment(
        [egui::pos2(r - m, b - bleed_px), egui::pos2(r, b - bleed_px)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(r - bleed_px, b - m), egui::pos2(r - bleed_px, b)],
        stroke,
    );
}

struct PressApp {
    pub_: Publication,
    history: HistoryStack<Publication>,
    active_page: usize,
    sel_frame: Option<usize>,
    show_guides: bool,
    snap_grid: bool,
    zoom: f32,
    dirty: bool,
    current_path: Option<PathBuf>,
    drag_snapshot_taken: bool,
    palette_open: bool,
    palette_query: String,
    preflight_open: bool,
    preflight_issues: Vec<press_ops::PreflightIssue>,
    swatch_lib: press_ops::SwatchLibrary,
    master_page: press_ops::MasterPage,
    show_master: bool,
    custom_guides: Vec<press_ops::Guide>,
    snap_guides: bool,
    custom_w: f32,
    custom_h: f32,
    status: String,
    prefs: SuitePreferences,
    image_cache: ImageTextureCache,
}

impl PressApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, ColorRgba::rgb(13, 148, 136));
        Self {
            pub_: Publication::template("flyer"),
            history: HistoryStack::new(64),
            active_page: 0,
            sel_frame: Some(0),
            show_guides: true,
            snap_grid: false,
            zoom: 0.75,
            dirty: false,
            current_path: None,
            drag_snapshot_taken: false,
            palette_open: false,
            palette_query: String::new(),
            preflight_open: false,
            preflight_issues: Vec::new(),
            swatch_lib: press_ops::SwatchLibrary::default_print_palette(),
            master_page: press_ops::MasterPage::standard_letter("Standard"),
            show_master: true,
            custom_guides: vec![
                press_ops::Guide::vertical(1, 36.0),
                press_ops::Guide::vertical(2, 576.0),
                press_ops::Guide::horizontal(3, 36.0),
                press_ops::Guide::horizontal(4, 756.0),
            ],
            snap_guides: true,
            custom_w: 612.0,
            custom_h: 792.0,
            status: "Ready (offline) — Drag frames or bottom-right handle to resize".into(),
            prefs,
            image_cache: ImageTextureCache::new(),
        }
    }

    fn run_preflight(&mut self) {
        self.preflight_issues = press_ops::run_preflight_checks(&self.pub_);
        let (errors, warnings, infos) = press_ops::preflight_summary(&self.preflight_issues);
        self.preflight_open = true;
        self.status = format!(
            "Preflight complete: {errors} error(s), {warnings} warning(s), {infos} info(s)"
        );
    }

    fn snapshot(&mut self) {
        self.history.push(self.pub_.clone());
        self.dirty = true;
    }

    fn undo(&mut self) {
        if let Some(prev) = self.history.undo(self.pub_.clone()) {
            self.pub_ = prev;
            clamp_selection(&mut self.pub_, &mut self.active_page, &mut self.sel_frame);
            self.dirty = self.history.is_dirty_since_save();
            self.status = "Undid last action".into();
        } else {
            self.status = "Nothing to undo".into();
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.history.redo(self.pub_.clone()) {
            self.pub_ = next;
            clamp_selection(&mut self.pub_, &mut self.active_page, &mut self.sel_frame);
            self.dirty = self.history.is_dirty_since_save();
            self.status = "Redid action".into();
        } else {
            self.status = "Nothing to redo".into();
        }
    }

    fn load_template(&mut self, name: &str) {
        self.snapshot();
        self.pub_ = Publication::template(name);
        self.active_page = 0;
        self.sel_frame = self
            .pub_
            .pages
            .first()
            .and_then(|p| (!p.is_empty()).then_some(0));
        self.current_path = None;
        self.dirty = true;
        self.status = format!("Loaded template: {}", self.pub_.title);
    }

    fn open_file(&mut self) {
        let Some(p) = pick_open_file("Vellum Press", &["vprs", "json"]) else {
            return;
        };
        match read_json::<Publication>(&p) {
            Ok(mut pb) => {
                if pb.pages.is_empty() {
                    pb.pages.push(Vec::new());
                }
                if let PageSize::Custom {
                    width_pt,
                    height_pt,
                } = pb.page_size
                {
                    self.custom_w = width_pt;
                    self.custom_h = height_pt;
                }
                self.pub_ = pb;
                self.active_page = 0;
                self.sel_frame = None;
                self.history.clear();
                self.history.mark_saved();
                self.dirty = false;
                self.current_path = Some(p.clone());
                self.prefs.add_recent_file(&p);
                let pref_warn = self
                    .prefs
                    .save()
                    .err()
                    .map(|e| format!(" (prefs save failed: {e})"))
                    .unwrap_or_default();
                self.status = format!(
                    "Opened {} ({} page(s)){pref_warn}",
                    p.display(),
                    self.pub_.pages.len()
                );
            }
            Err(e) => {
                self.status = format!("Error opening '{}': {e}", p.display());
            }
        }
    }

    fn save_file(&mut self, save_as: bool) {
        let path = if !save_as && let Some(existing) = &self.current_path {
            Some(existing.clone())
        } else {
            let suggested = format!("{}.vprs", self.pub_.title.to_lowercase().replace(' ', "_"));
            pick_save_file("Vellum Press", &["vprs"], &suggested)
        };
        let Some(p) = path else {
            return;
        };
        match atomic_write_json(&p, &self.pub_, self.prefs.max_backups) {
            Ok(()) => {
                self.history.mark_saved();
                self.dirty = false;
                self.current_path = Some(p.clone());
                self.prefs.add_recent_file(&p);
                let pref_warn = self
                    .prefs
                    .save()
                    .err()
                    .map(|e| format!(" (prefs save failed: {e})"))
                    .unwrap_or_default();
                self.status = format!("Saved {}{pref_warn}", p.display());
            }
            Err(e) => {
                self.status = format!("Error saving '{}': {e}", p.display());
            }
        }
    }

    fn export_pdf(&mut self) {
        let Some(p) = pick_save_file("PDF", &["pdf"], "print.pdf") else {
            return;
        };
        let (pdf, warnings) = self.pub_.to_pdf_with_warnings();
        match pdf.save(&p) {
            Ok(()) => {
                let mode = if self.pub_.use_cmyk { "CMYK" } else { "RGB" };
                let warn_suffix = if warnings.is_empty() {
                    String::new()
                } else {
                    format!(" — Warning(s): {}", warnings.join("; "))
                };
                self.status = format!(
                    "Exported {mode} print PDF ({} page(s), bleed {:.0}pt) to {}{warn_suffix}",
                    self.pub_.pages.len(),
                    self.pub_.bleed_pt,
                    p.display()
                );
            }
            Err(e) => {
                self.status = format!("Error exporting PDF '{}': {e}", p.display());
            }
        }
    }

    fn add_frame(&mut self, kind: FrameKind) {
        self.snapshot();
        clamp_selection(&mut self.pub_, &mut self.active_page, &mut self.sel_frame);
        let page = &mut self.pub_.pages[self.active_page];
        let offset = (page.len() as f32 * 14.0).min(120.0);
        let (w, h, fill, content, fs) = match kind {
            FrameKind::Text => (
                220.0,
                96.0,
                ColorRgba::WHITE,
                "New text frame. Edit content in the Inspector.",
                12.0,
            ),
            FrameKind::Banner => (
                360.0,
                56.0,
                ColorRgba::rgb(13, 148, 136),
                "SECTION BANNER",
                18.0,
            ),
            FrameKind::ImagePlaceholder => (
                240.0,
                140.0,
                ColorRgba::rgb(241, 245, 249),
                "Artwork Frame",
                12.0,
            ),
        };
        page.push(new_frame(
            vellum_core::next_id(),
            kind,
            48.0 + offset,
            96.0 + offset,
            w,
            h,
            content,
            fill,
            fs,
        ));
        self.sel_frame = Some(page.len() - 1);
        self.status = format!("Added {} frame", kind.label());
    }

    fn duplicate_selected_frame(&mut self) {
        let Some(idx) = self.sel_frame else {
            return;
        };
        if let Some(page) = self.pub_.pages.get(self.active_page)
            && let Some(orig) = page.get(idx).cloned()
        {
            self.snapshot();
            let mut copy = orig;
            copy.id = vellum_core::next_id();
            copy.x += 16.0;
            copy.y += 16.0;
            if let Some(page_mut) = self.pub_.pages.get_mut(self.active_page) {
                page_mut.push(copy);
                self.sel_frame = Some(page_mut.len() - 1);
                self.status = "Duplicated frame".into();
            }
        }
    }

    fn delete_selected_frame(&mut self) {
        let Some(idx) = self.sel_frame else {
            return;
        };
        if let Some(page) = self.pub_.pages.get(self.active_page)
            && idx < page.len()
        {
            self.snapshot();
            if let Some(page_mut) = self.pub_.pages.get_mut(self.active_page) {
                page_mut.remove(idx);
            }
            clamp_selection(&mut self.pub_, &mut self.active_page, &mut self.sel_frame);
            self.status = "Deleted frame".into();
        }
    }

    fn bring_front(&mut self) {
        let Some(idx) = self.sel_frame else {
            return;
        };
        if let Some(page) = self.pub_.pages.get(self.active_page)
            && idx + 1 < page.len()
        {
            self.snapshot();
            if let Some(page_mut) = self.pub_.pages.get_mut(self.active_page) {
                let f = page_mut.remove(idx);
                page_mut.push(f);
                self.sel_frame = Some(page_mut.len() - 1);
                self.status = "Brought frame to front".into();
            }
        }
    }

    fn send_back(&mut self) {
        let Some(idx) = self.sel_frame else {
            return;
        };
        if idx > 0
            && self
                .pub_
                .pages
                .get(self.active_page)
                .is_some_and(|p| idx < p.len())
        {
            self.snapshot();
            if let Some(page_mut) = self.pub_.pages.get_mut(self.active_page) {
                let f = page_mut.remove(idx);
                page_mut.insert(0, f);
                self.sel_frame = Some(0);
                self.status = "Sent frame to back".into();
            }
        }
    }

    fn switch_page(&mut self, target: usize) {
        if target < self.pub_.pages.len() && target != self.active_page {
            self.active_page = target;
            self.sel_frame = None;
            self.status = format!("Page {} / {}", self.active_page + 1, self.pub_.pages.len());
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let cmd = egui::Modifiers::COMMAND;
        let cmd_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        let mut do_save = false;
        let mut do_save_as = false;
        let mut do_open = false;
        let mut do_undo = false;
        let mut do_redo = false;
        let mut do_pdf = false;
        let mut do_del = false;
        let typing = ctx.egui_wants_keyboard_input();

        ctx.input_mut(|i| {
            if i.consume_key(cmd_shift, egui::Key::S) {
                do_save_as = true;
            } else if i.consume_key(cmd, egui::Key::S) {
                do_save = true;
            }
            if i.consume_key(cmd, egui::Key::O) {
                do_open = true;
            }
            if i.consume_key(cmd_shift, egui::Key::Z) || i.consume_key(cmd, egui::Key::Y) {
                do_redo = true;
            } else if i.consume_key(cmd, egui::Key::Z) {
                do_undo = true;
            }
            if i.consume_key(cmd, egui::Key::P) {
                do_pdf = true;
            }
            if !typing && i.consume_key(egui::Modifiers::NONE, egui::Key::Delete) {
                do_del = true;
            }
        });

        if do_save_as {
            self.save_file(true);
        } else if do_save {
            self.save_file(false);
        }
        if do_open {
            self.open_file();
        }
        if do_redo {
            self.redo();
        } else if do_undo {
            self.undo();
        }
        if do_pdf {
            self.export_pdf();
        }
        if do_del {
            self.delete_selected_frame();
        }
    }

    fn handle_command_palette(&mut self, ctx: &egui::Context) {
        let cmds: &[(&str, &str)] = &[
            ("File: Open .vprs...", "Ctrl+O"),
            ("File: Save .vprs", "Ctrl+S"),
            ("File: Save As...", "Ctrl+Shift+S"),
            ("File: Export Print PDF...", "Ctrl+P"),
            ("Tools: Run Preflight Report", ""),
            ("Edit: Undo", "Ctrl+Z"),
            ("Edit: Redo", "Ctrl+Y"),
            ("Frame: Add Text Frame", ""),
            ("Frame: Add Banner Frame", ""),
            ("Frame: Add Image Frame", ""),
            ("Frame: Duplicate Selected", ""),
            ("Frame: Delete Selected", "Delete"),
            ("Frame: Bring to Front", ""),
            ("Frame: Send to Back", ""),
            ("Page: New Blank Page", ""),
            ("Page: Duplicate Current Page", ""),
            ("Page: Delete Current Page", ""),
            ("Template: Event Flyer", ""),
            ("Template: Tri-Fold Brochure (3 Col)", ""),
            ("Template: Business Card", ""),
            ("View: Toggle Guides", ""),
            ("View: Toggle Snap to Grid", ""),
            ("PDF: Toggle CMYK Mode", ""),
            ("Zoom: 50%", ""),
            ("Zoom: 75%", ""),
            ("Zoom: 100%", ""),
            ("Zoom: 125%", ""),
        ];
        if let Some(idx) =
            draw_command_palette(ctx, &mut self.palette_open, &mut self.palette_query, cmds)
        {
            match idx {
                0 => self.open_file(),
                1 => self.save_file(false),
                2 => self.save_file(true),
                3 => self.export_pdf(),
                4 => self.run_preflight(),
                5 => self.undo(),
                6 => self.redo(),
                7 => self.add_frame(FrameKind::Text),
                8 => self.add_frame(FrameKind::Banner),
                9 => self.add_frame(FrameKind::ImagePlaceholder),
                10 => self.duplicate_selected_frame(),
                11 => self.delete_selected_frame(),
                12 => self.bring_front(),
                13 => self.send_back(),
                14 => {
                    self.snapshot();
                    self.pub_.pages.push(Vec::new());
                    self.active_page = self.pub_.pages.len() - 1;
                    self.sel_frame = None;
                    self.status = format!("Added page {}", self.active_page + 1);
                }
                15 => {
                    self.snapshot();
                    duplicate_page(&mut self.pub_, &mut self.active_page, &mut self.sel_frame);
                    self.status = format!("Duplicated to page {}", self.active_page + 1);
                }
                16 => {
                    if self.pub_.pages.len() > 1 {
                        self.snapshot();
                        delete_page(&mut self.pub_, &mut self.active_page, &mut self.sel_frame);
                        self.status = format!("Deleted page (now {} total)", self.pub_.pages.len());
                    } else {
                        self.status = "Cannot delete the last remaining page".into();
                    }
                }
                17 => self.load_template("flyer"),
                18 => self.load_template("brochure"),
                19 => self.load_template("card"),
                20 => self.show_guides = !self.show_guides,
                21 => self.snap_grid = !self.snap_grid,
                22 => {
                    self.snapshot();
                    self.pub_.use_cmyk = !self.pub_.use_cmyk;
                }
                23 => self.zoom = 0.5,
                24 => self.zoom = 0.75,
                25 => self.zoom = 1.0,
                26 => self.zoom = 1.25,
                _ => {}
            }
        }
    }
}

impl eframe::App for PressApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(13, 148, 136);
        let ctx = ui.ctx().clone();
        clamp_selection(&mut self.pub_, &mut self.active_page, &mut self.sel_frame);
        self.handle_shortcuts(&ctx);
        self.handle_command_palette(&ctx);

        egui::Panel::top("press_top").show(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Press",
                &self.pub_.title,
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vprs... (Ctrl+O)").clicked() {
                        self.open_file();
                        ui.close();
                    }
                    if ui.button("Save .vprs (Ctrl+S)").clicked() {
                        self.save_file(false);
                        ui.close();
                    }
                    if ui.button("Save As... (Ctrl+Shift+S)").clicked() {
                        self.save_file(true);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Export Print PDF... (Ctrl+P)").clicked() {
                        self.export_pdf();
                        ui.close();
                    }
                    if ui.button("Preflight Report...").clicked() {
                        self.run_preflight();
                        ui.close();
                    }
                });
                ui.menu_button("Edit", |ui| {
                    if ui
                        .add_enabled(self.history.can_undo(), egui::Button::new("Undo (Ctrl+Z)"))
                        .clicked()
                    {
                        self.undo();
                        ui.close();
                    }
                    if ui
                        .add_enabled(self.history.can_redo(), egui::Button::new("Redo (Ctrl+Y)"))
                        .clicked()
                    {
                        self.redo();
                        ui.close();
                    }
                    ui.separator();
                    let has_sel = self.sel_frame.is_some();
                    if ui
                        .add_enabled(has_sel, egui::Button::new("Duplicate Frame"))
                        .clicked()
                    {
                        self.duplicate_selected_frame();
                        ui.close();
                    }
                    if ui
                        .add_enabled(has_sel, egui::Button::new("Delete Frame (Del)"))
                        .clicked()
                    {
                        self.delete_selected_frame();
                        ui.close();
                    }
                    if ui
                        .add_enabled(has_sel, egui::Button::new("Bring to Front"))
                        .clicked()
                    {
                        self.bring_front();
                        ui.close();
                    }
                    if ui
                        .add_enabled(has_sel, egui::Button::new("Send to Back"))
                        .clicked()
                    {
                        self.send_back();
                        ui.close();
                    }
                });
                ui.menu_button("Templates", |ui| {
                    if ui.button("Event Flyer").clicked() {
                        self.load_template("flyer");
                        ui.close();
                    }
                    if ui.button("Tri-Fold Brochure (3 Columns)").clicked() {
                        self.load_template("brochure");
                        ui.close();
                    }
                    if ui.button("Business Card").clicked() {
                        self.load_template("card");
                        ui.close();
                    }
                });
                ui.separator();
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
                if ui.button("+ Text").clicked() {
                    self.add_frame(FrameKind::Text);
                }
                if ui.button("+ Banner").clicked() {
                    self.add_frame(FrameKind::Banner);
                }
                if ui.button("+ Image").clicked() {
                    self.add_frame(FrameKind::ImagePlaceholder);
                }
                ui.separator();
                if ui.button("Preflight").clicked() {
                    self.run_preflight();
                }
                ui.checkbox(&mut self.show_master, "Master");
                ui.checkbox(&mut self.snap_guides, "Snap Guides");
                ui.separator();
                if ui.button("Commands").clicked() {
                    self.palette_open = true;
                    self.palette_query.clear();
                }
            });
            ui.horizontal_wrapped(|ui| {
                // Page Navigation
                if ui
                    .add_enabled(self.active_page > 0, egui::Button::new("< Prev"))
                    .clicked()
                {
                    self.switch_page(self.active_page - 1);
                }
                let page_count = self.pub_.pages.len();
                egui::ComboBox::from_id_salt("press_page_sel")
                    .selected_text(format!("Page {} / {}", self.active_page + 1, page_count))
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        for p_idx in 0..page_count {
                            if ui
                                .selectable_label(
                                    p_idx == self.active_page,
                                    format!("Page {}", p_idx + 1),
                                )
                                .clicked()
                            {
                                self.switch_page(p_idx);
                            }
                        }
                    });
                if ui
                    .add_enabled(
                        self.active_page + 1 < self.pub_.pages.len(),
                        egui::Button::new("Next >"),
                    )
                    .clicked()
                {
                    self.switch_page(self.active_page + 1);
                }
                if ui.button("+ Page").clicked() {
                    self.snapshot();
                    self.pub_.pages.push(Vec::new());
                    self.active_page = self.pub_.pages.len() - 1;
                    self.sel_frame = None;
                    self.status = format!("Added page {}", self.active_page + 1);
                }
                if ui.button("Dup Page").clicked() {
                    self.snapshot();
                    duplicate_page(&mut self.pub_, &mut self.active_page, &mut self.sel_frame);
                    self.status = format!("Duplicated to page {}", self.active_page + 1);
                }
                if ui
                    .add_enabled(self.pub_.pages.len() > 1, egui::Button::new("Del Page"))
                    .clicked()
                {
                    self.snapshot();
                    delete_page(&mut self.pub_, &mut self.active_page, &mut self.sel_frame);
                    self.status = format!("Deleted page ({} remaining)", self.pub_.pages.len());
                }
                ui.separator();
                // Page Size Picker
                egui::ComboBox::from_id_salt("press_page_size")
                    .selected_text(page_size_key(self.pub_.page_size))
                    .width(108.0)
                    .show_ui(ui, |ui| {
                        let presets = [
                            ("Letter", PageSize::Letter),
                            ("A4", PageSize::A4),
                            ("Legal", PageSize::Legal),
                            ("Tabloid", PageSize::Tabloid),
                            ("Business Card", PageSize::BusinessCard),
                        ];
                        for (lbl, ps) in presets {
                            if ui
                                .selectable_label(self.pub_.page_size == ps, lbl)
                                .clicked()
                            {
                                self.snapshot();
                                self.pub_.page_size = ps;
                                self.status = format!("Page size set to {}", ps.label());
                            }
                        }
                        let is_custom = matches!(self.pub_.page_size, PageSize::Custom { .. });
                        if ui.selectable_label(is_custom, "Custom").clicked() {
                            self.snapshot();
                            self.pub_.page_size = PageSize::Custom {
                                width_pt: self.custom_w.max(72.0),
                                height_pt: self.custom_h.max(72.0),
                            };
                            self.status = "Page size set to Custom".into();
                        }
                    });
                // Zoom selector
                egui::ComboBox::from_id_salt("press_zoom")
                    .selected_text(format!("{:.0}%", self.zoom * 100.0))
                    .width(64.0)
                    .show_ui(ui, |ui| {
                        for &z in ZOOM_LEVELS {
                            if ui
                                .selectable_label(
                                    (self.zoom - z).abs() < 0.01,
                                    format!("{:.0}%", z * 100.0),
                                )
                                .clicked()
                            {
                                self.zoom = z;
                            }
                        }
                    });
                ui.checkbox(&mut self.show_guides, "Guides");
                ui.checkbox(&mut self.snap_grid, "Snap");
                if ui.checkbox(&mut self.pub_.use_cmyk, "CMYK PDF").changed() {
                    self.dirty = true;
                }
                if ui
                    .add(
                        egui::DragValue::new(&mut self.pub_.bleed_pt)
                            .range(0.0..=36.0)
                            .speed(0.5)
                            .prefix("Bleed ")
                            .suffix("pt"),
                    )
                    .changed()
                {
                    self.dirty = true;
                }
            });
        });

        egui::Panel::bottom("press_bottom").show(ui, |ui| {
            let mode = if self.pub_.use_cmyk { "CMYK" } else { "RGB" };
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "Page {} / {} | {} | {} | Bleed: {:.0}pt | Zoom: {:.0}%",
                    self.active_page + 1,
                    self.pub_.pages.len(),
                    self.pub_.page_size.label(),
                    mode,
                    self.pub_.bleed_pt,
                    self.zoom * 100.0
                ),
            );
        });

        egui::Panel::right("press_props")
            .default_size(272.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.heading("Document");
                    ui.horizontal(|ui| {
                        ui.label("Title");
                        if ui.text_edit_singleline(&mut self.pub_.title).changed() {
                            self.dirty = true;
                        }
                    });
                    if let PageSize::Custom {
                        width_pt,
                        height_pt,
                    } = &mut self.pub_.page_size
                    {
                        ui.horizontal(|ui| {
                            ui.label("Custom W");
                            if ui
                                .add(
                                    egui::DragValue::new(width_pt)
                                        .range(72.0..=2400.0)
                                        .suffix("pt"),
                                )
                                .changed()
                            {
                                self.custom_w = *width_pt;
                                self.dirty = true;
                            }
                            ui.label("H");
                            if ui
                                .add(
                                    egui::DragValue::new(height_pt)
                                        .range(72.0..=2400.0)
                                        .suffix("pt"),
                                )
                                .changed()
                            {
                                self.custom_h = *height_pt;
                                self.dirty = true;
                            }
                        });
                    }
                    ui.separator();
                    ui.heading("Frame Inspector");
                    let mut action_dup = false;
                    let mut action_del = false;
                    let mut action_front = false;
                    let mut action_back = false;
                    let mut dirty_change = false;
                    let mut status_msg: Option<String> = None;

                    if let Some(sel) = self.sel_frame
                        && let Some(page) = self.pub_.pages.get_mut(self.active_page)
                        && let Some(frame) = page.get_mut(sel)
                    {
                        ui.horizontal(|ui| {
                            ui.label("Kind");
                            egui::ComboBox::from_id_salt("press_frame_kind")
                                .selected_text(frame.kind.label())
                                .show_ui(ui, |ui| {
                                    for k in [
                                        FrameKind::Text,
                                        FrameKind::Banner,
                                        FrameKind::ImagePlaceholder,
                                    ] {
                                        if ui.selectable_label(frame.kind == k, k.label()).clicked()
                                        {
                                            frame.kind = k;
                                            dirty_change = true;
                                        }
                                    }
                                });
                        });

                        ui.label("Content:");
                        if ui
                            .add(
                                egui::TextEdit::multiline(&mut frame.content)
                                    .desired_rows(4)
                                    .desired_width(f32::INFINITY),
                            )
                            .changed()
                        {
                            dirty_change = true;
                        }

                        if frame.kind == FrameKind::ImagePlaceholder {
                            ui.separator();
                            ui.label(format!("Image: {}", frame.display_image_name()));
                            ui.horizontal(|ui| {
                                if ui.button("Pick Image...").clicked()
                                    && let Some(path) =
                                        pick_open_file("Images", &["png", "jpg", "jpeg", "bmp"])
                                {
                                    if let Some(old) = frame.image_path.take() {
                                        self.image_cache.remove(&old);
                                    }
                                    let s = path.to_string_lossy().to_string();
                                    frame.image_path = Some(s.clone());
                                    dirty_change = true;
                                    match self.image_cache.get_or_load_file(&ctx, &path) {
                                        Ok(_) => {
                                            status_msg = Some(format!("Loaded image: {s}"));
                                        }
                                        Err(e) => {
                                            status_msg =
                                                Some(format!("Image path set (warning: {e})"));
                                        }
                                    }
                                }
                                if frame.image_path.is_some() && ui.button("Clear").clicked() {
                                    if let Some(old) = frame.image_path.take() {
                                        self.image_cache.remove(&old);
                                    }
                                    dirty_change = true;
                                }
                            });
                        }

                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label("X");
                            dirty_change |= ui
                                .add(egui::DragValue::new(&mut frame.x).range(0.0..=2400.0))
                                .changed();
                            ui.label("Y");
                            dirty_change |= ui
                                .add(egui::DragValue::new(&mut frame.y).range(0.0..=2400.0))
                                .changed();
                        });
                        ui.horizontal(|ui| {
                            ui.label("W");
                            dirty_change |= ui
                                .add(egui::DragValue::new(&mut frame.w).range(MIN_FRAME_W..=2400.0))
                                .changed();
                            ui.label("H");
                            dirty_change |= ui
                                .add(egui::DragValue::new(&mut frame.h).range(MIN_FRAME_H..=2400.0))
                                .changed();
                        });

                        ui.separator();
                        ui.strong("Typography");
                        ui.horizontal(|ui| {
                            dirty_change |= ui
                                .add(
                                    egui::DragValue::new(&mut frame.font_size)
                                        .range(8.0..=72.0)
                                        .speed(0.5)
                                        .prefix("Size ")
                                        .suffix("pt"),
                                )
                                .changed();
                            if ui.selectable_label(frame.bold, "B").clicked() {
                                frame.bold = !frame.bold;
                                dirty_change = true;
                            }
                            if ui.selectable_label(frame.italic, "I").clicked() {
                                frame.italic = !frame.italic;
                                dirty_change = true;
                            }
                        });
                        ui.horizontal(|ui| {
                            dirty_change |= ui
                                .add(
                                    egui::DragValue::new(&mut frame.leading_ratio)
                                        .range(0.8..=3.0)
                                        .speed(0.05)
                                        .prefix("Leading ")
                                        .suffix("×"),
                                )
                                .changed();
                            dirty_change |= ui
                                .add(
                                    egui::DragValue::new(&mut frame.tracking_em)
                                        .range(-0.1..=0.5)
                                        .speed(0.01)
                                        .prefix("Tracking ")
                                        .suffix("em"),
                                )
                                .changed();
                        });
                        let metrics = frame.typography_metrics();
                        ui.small(format!(
                            "Line height: {:.1} pt  |  Char spacing: {:.2} pt",
                            metrics.line_height_pt(),
                            metrics.char_spacing_pt()
                        ));
                        ui.horizontal(|ui| {
                            ui.label("Align");
                            for al in [TextAlign::Left, TextAlign::Center, TextAlign::Right] {
                                if ui.selectable_label(frame.align == al, al.label()).clicked() {
                                    frame.align = al;
                                    dirty_change = true;
                                }
                            }
                        });
                        if frame.kind != FrameKind::ImagePlaceholder {
                            ui.horizontal(|ui| {
                                ui.label("Columns");
                                for c in 1u8..=3u8 {
                                    if ui
                                        .selectable_label(
                                            frame.columns.clamp(1, 3) == c,
                                            format!("{c}"),
                                        )
                                        .clicked()
                                    {
                                        frame.columns = c;
                                        dirty_change = true;
                                    }
                                }
                            });
                        }

                        ui.separator();
                        ui.strong("Fill Color");
                        ui.horizontal_wrapped(|ui| {
                            for (name, col) in FILL_PRESETS {
                                let (sr, resp) = ui.allocate_exact_size(
                                    egui::vec2(18.0, 18.0),
                                    egui::Sense::click(),
                                );
                                ui.painter().rect_filled(sr, 3.0, to_egui_color(*col));
                                let border = if frame.fill == *col {
                                    egui::Stroke::new(2.0, to_egui_color(accent))
                                } else {
                                    egui::Stroke::new(0.8, egui::Color32::from_gray(150))
                                };
                                ui.painter()
                                    .rect_stroke(sr, 3.0, border, egui::StrokeKind::Inside);
                                if resp.on_hover_text(*name).clicked() {
                                    frame.fill = *col;
                                    dirty_change = true;
                                }
                            }
                        });
                        ui.small(format!(
                            "Fill {}  |  {}",
                            frame.fill.to_hash_hex(),
                            format_cmyk(frame.fill)
                        ));

                        ui.separator();
                        ui.strong("CMYK Print Swatches");
                        ui.horizontal_wrapped(|ui| {
                            for sw in self.swatch_lib.all() {
                                let sw_rgb = sw.to_rgb();
                                let (sr, resp) = ui.allocate_exact_size(
                                    egui::vec2(18.0, 18.0),
                                    egui::Sense::click(),
                                );
                                ui.painter().rect_filled(sr, 3.0, to_egui_color(sw_rgb));
                                let border = if frame.fill == sw_rgb {
                                    egui::Stroke::new(2.0, to_egui_color(accent))
                                } else {
                                    egui::Stroke::new(0.8, egui::Color32::from_gray(150))
                                };
                                ui.painter()
                                    .rect_stroke(sr, 3.0, border, egui::StrokeKind::Inside);
                                if resp
                                    .on_hover_text(format!(
                                        "{} — C:{:.0}% M:{:.0}% Y:{:.0}% K:{:.0}% (Ink {:.0}%)",
                                        sw.name,
                                        sw.c * 100.0,
                                        sw.m * 100.0,
                                        sw.y * 100.0,
                                        sw.k * 100.0,
                                        sw.total_ink_coverage_pct()
                                    ))
                                    .clicked()
                                {
                                    frame.fill = sw_rgb;
                                    dirty_change = true;
                                    status_msg = Some(format!(
                                        "Applied CMYK swatch '{}' ({:.0}% ink)",
                                        sw.name,
                                        sw.total_ink_coverage_pct()
                                    ));
                                }
                            }
                        });

                        ui.separator();
                        ui.strong("Text Color");
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .selectable_label(frame.text_color.is_none(), "Auto")
                                .clicked()
                            {
                                frame.text_color = None;
                                dirty_change = true;
                            }
                            for (name, col) in TEXT_COLOR_PRESETS {
                                let (sr, resp) = ui.allocate_exact_size(
                                    egui::vec2(16.0, 16.0),
                                    egui::Sense::click(),
                                );
                                ui.painter().rect_filled(sr, 3.0, to_egui_color(*col));
                                let border = if frame.text_color == Some(*col) {
                                    egui::Stroke::new(2.0, to_egui_color(accent))
                                } else {
                                    egui::Stroke::new(0.8, egui::Color32::from_gray(150))
                                };
                                ui.painter()
                                    .rect_stroke(sr, 3.0, border, egui::StrokeKind::Inside);
                                if resp.on_hover_text(*name).clicked() {
                                    frame.text_color = Some(*col);
                                    dirty_change = true;
                                }
                            }
                        });
                        let eff = frame.effective_text_color();
                        ui.small(format!(
                            "Text {}  |  {}",
                            eff.to_hash_hex(),
                            format_cmyk(eff)
                        ));

                        ui.separator();
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Duplicate").clicked() {
                                action_dup = true;
                            }
                            if ui.button("Delete").clicked() {
                                action_del = true;
                            }
                            if ui.button("Bring Front").clicked() {
                                action_front = true;
                            }
                            if ui.button("Send Back").clicked() {
                                action_back = true;
                            }
                        });
                    } else {
                        ui.weak("Select a frame on the canvas to edit its properties.");
                    }

                    if dirty_change {
                        self.dirty = true;
                    }
                    if let Some(msg) = status_msg {
                        self.status = msg;
                    }
                    if action_dup {
                        self.duplicate_selected_frame();
                    }
                    if action_del {
                        self.delete_selected_frame();
                    }
                    if action_front {
                        self.bring_front();
                    }
                    if action_back {
                        self.send_back();
                    }
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            let (pw, ph) = self.pub_.page_size.dimensions_pt();
            let bleed = self.pub_.bleed_pt.max(0.0);
            let zoom = self.zoom;
            let bleed_px = bleed * zoom;
            let ruler = 22.0;
            let dark_mode = ui.visuals().dark_mode;
            let total_w = bleed_px * 2.0 + pw * zoom;
            let total_h = bleed_px * 2.0 + ph * zoom;

            let mut clicked_frame: Option<usize> = None;
            let mut drag_move: Option<(usize, egui::Vec2, bool)> = None;
            let mut drag_resize: Option<(usize, egui::Vec2, bool)> = None;
            let mut end_drag = false;

            egui::ScrollArea::both().show(ui, |ui| {
                let (outer_rect, _) = ui.allocate_exact_size(
                    egui::vec2(ruler + total_w + 24.0, ruler + total_h + 24.0),
                    egui::Sense::hover(),
                );
                let origin = outer_rect.min;
                let bg_painter = ui.painter_at(outer_rect);

                draw_rulers(
                    &bg_painter,
                    origin,
                    ruler,
                    bleed_px,
                    pw,
                    ph,
                    zoom,
                    dark_mode,
                );

                let bleed_rect = egui::Rect::from_min_size(
                    origin + egui::vec2(ruler, ruler),
                    egui::vec2(total_w, total_h),
                );
                let page_rect = egui::Rect::from_min_size(
                    bleed_rect.min + egui::vec2(bleed_px, bleed_px),
                    egui::vec2(pw * zoom, ph * zoom),
                );

                // Bleed zone backdrop & subtle crop marks when bleed > 0
                if bleed > 0.0 {
                    bg_painter.rect_filled(
                        bleed_rect,
                        2.0,
                        egui::Color32::from_rgba_unmultiplied(244, 63, 94, 28),
                    );
                    bg_painter.rect_stroke(
                        bleed_rect,
                        2.0,
                        egui::Stroke::new(
                            1.0,
                            egui::Color32::from_rgba_unmultiplied(244, 63, 94, 110),
                        ),
                        egui::StrokeKind::Inside,
                    );
                }

                // White trim page surface
                bg_painter.rect_filled(page_rect, 1.0, egui::Color32::WHITE);
                bg_painter.rect_stroke(
                    page_rect,
                    1.0,
                    egui::Stroke::new(1.0, egui::Color32::from_gray(120)),
                    egui::StrokeKind::Outside,
                );

                // Guides & snap grid dots
                if self.show_guides {
                    let m = MARGIN_GUIDE_PT * zoom;
                    if page_rect.width() > m * 2.0 && page_rect.height() > m * 2.0 {
                        let inner = page_rect.shrink(m);
                        let pts = [
                            inner.left_top(),
                            inner.right_top(),
                            inner.right_bottom(),
                            inner.left_bottom(),
                            inner.left_top(),
                        ];
                        for s in egui::Shape::dashed_line(
                            &pts,
                            egui::Stroke::new(
                                0.8,
                                egui::Color32::from_rgba_unmultiplied(13, 148, 136, 120),
                            ),
                            6.0,
                            4.0,
                        ) {
                            bg_painter.add(s);
                        }
                    }
                    let guide_stroke = egui::Stroke::new(
                        0.75,
                        egui::Color32::from_rgba_unmultiplied(14, 165, 233, 130),
                    );
                    for g in &self.custom_guides {
                        match g.orientation {
                            press_ops::GuideOrientation::Vertical if g.position_pt <= pw => {
                                let gx = page_rect.left() + g.position_pt * zoom;
                                bg_painter.line_segment(
                                    [
                                        egui::pos2(gx, page_rect.top()),
                                        egui::pos2(gx, page_rect.bottom()),
                                    ],
                                    guide_stroke,
                                );
                            }
                            press_ops::GuideOrientation::Horizontal if g.position_pt <= ph => {
                                let gy = page_rect.top() + g.position_pt * zoom;
                                bg_painter.line_segment(
                                    [
                                        egui::pos2(page_rect.left(), gy),
                                        egui::pos2(page_rect.right(), gy),
                                    ],
                                    guide_stroke,
                                );
                            }
                            _ => {}
                        }
                    }
                }
                if self.show_master {
                    let page_num = self.active_page + 1;
                    let total_pages = self.pub_.pages.len().max(1);
                    let m_col = egui::Color32::from_rgba_unmultiplied(100, 116, 139, 190);
                    let m_font = egui::FontId::proportional((9.0 * zoom).clamp(7.0, 12.0));
                    if let Some(ref hf) = self.master_page.header {
                        let txt = press_ops::resolve_page_number_tokens(
                            &hf.text_template,
                            page_num,
                            total_pages,
                        );
                        bg_painter.text(
                            egui::pos2(
                                page_rect.left() + hf.x * zoom,
                                page_rect.top() + hf.y * zoom,
                            ),
                            egui::Align2::LEFT_TOP,
                            txt,
                            m_font.clone(),
                            m_col,
                        );
                    }
                    if let Some(ref ff) = self.master_page.footer {
                        let txt = press_ops::resolve_page_number_tokens(
                            &ff.text_template,
                            page_num,
                            total_pages,
                        );
                        bg_painter.text(
                            egui::pos2(
                                page_rect.left() + ff.x * zoom,
                                page_rect.bottom() - (16.0 * zoom),
                            ),
                            egui::Align2::LEFT_TOP,
                            txt,
                            m_font.clone(),
                            m_col,
                        );
                    }
                    if let Some(ref pf) = self.master_page.page_number {
                        let txt = press_ops::resolve_page_number_tokens(
                            &pf.text_template,
                            page_num,
                            total_pages,
                        );
                        bg_painter.text(
                            egui::pos2(
                                page_rect.right() - (36.0 * zoom),
                                page_rect.bottom() - (16.0 * zoom),
                            ),
                            egui::Align2::RIGHT_TOP,
                            txt,
                            m_font,
                            m_col,
                        );
                    }
                }
                if self.snap_grid && zoom >= 0.5 {
                    let step = GRID_PT * 2.0;
                    let dot_col = egui::Color32::from_rgba_unmultiplied(148, 163, 184, 90);
                    let mut gx = step;
                    while gx < pw {
                        let mut gy = step;
                        while gy < ph {
                            bg_painter.circle_filled(
                                egui::pos2(
                                    page_rect.left() + gx * zoom,
                                    page_rect.top() + gy * zoom,
                                ),
                                1.0,
                                dot_col,
                            );
                            gy += step;
                        }
                        gx += step;
                    }
                }

                let page_painter = ui.painter_at(bleed_rect);
                let sel_frame = self.sel_frame;
                let snap_grid = self.snap_grid;
                let show_guides = self.show_guides;

                if let Some(frames) = self.pub_.pages.get(self.active_page) {
                    for (i, f) in frames.iter().enumerate() {
                        let is_selected = sel_frame == Some(i);
                        let fr = egui::Rect::from_min_size(
                            egui::pos2(page_rect.left() + f.x * zoom, page_rect.top() + f.y * zoom),
                            egui::vec2(f.w * zoom, f.h * zoom),
                        );

                        // Handle bottom-right resize BEFORE body drag so resize captures cleanly
                        let handle_size = 10.0;
                        let handle_rect = egui::Rect::from_center_size(
                            fr.right_bottom(),
                            egui::vec2(handle_size, handle_size),
                        );
                        let mut resizing = false;
                        if is_selected {
                            let hresp = ui
                                .interact(
                                    handle_rect.expand(3.0),
                                    egui::Id::unique(("press_rsz", f.id)),
                                    egui::Sense::drag(),
                                )
                                .on_hover_cursor(egui::CursorIcon::ResizeSouthEast);
                            if hresp.drag_started() || hresp.dragged() {
                                resizing = true;
                                drag_resize = Some((i, hresp.drag_delta(), hresp.drag_started()));
                            }
                            if hresp.drag_stopped() {
                                end_drag = true;
                            }
                        }

                        let resp = ui.interact(
                            fr,
                            egui::Id::unique(("press_f", f.id)),
                            egui::Sense::click_and_drag(),
                        );
                        if resp.clicked() {
                            clicked_frame = Some(i);
                        }
                        if !resizing && (resp.drag_started() || resp.dragged()) {
                            drag_move = Some((i, resp.drag_delta(), resp.drag_started()));
                        }
                        if resp.drag_stopped() {
                            end_drag = true;
                        }

                        // Render frame
                        let fp = page_painter.with_clip_rect(fr.intersect(bleed_rect));
                        page_painter.rect_filled(fr, 2.0, to_egui_color(f.fill));
                        let border_col = if is_selected {
                            to_egui_color(accent)
                        } else {
                            egui::Color32::from_gray(190)
                        };
                        page_painter.rect_stroke(
                            fr,
                            2.0,
                            egui::Stroke::new(if is_selected { 2.0 } else { 1.0 }, border_col),
                            egui::StrokeKind::Inside,
                        );

                        let fg = to_egui_color(f.effective_text_color());
                        let font_sz = (f.font_size * zoom).max(7.0);
                        let font_id = egui::FontId::proportional(font_sz);

                        if f.kind == FrameKind::ImagePlaceholder {
                            let mut drew_image = false;
                            let mut img_err: Option<String> = None;
                            if let Some(path_str) = f
                                .image_path
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                match self
                                    .image_cache
                                    .get_or_load_file(&ctx, std::path::Path::new(path_str))
                                {
                                    Ok(tex) => {
                                        let sz = tex.size_vec2();
                                        let (ix, iy, iw, ih) = fit_box_preserving_aspect(
                                            fr.left(),
                                            fr.top(),
                                            fr.width(),
                                            fr.height(),
                                            sz.x,
                                            sz.y,
                                        );
                                        let dest = egui::Rect::from_min_size(
                                            egui::pos2(ix, iy),
                                            egui::vec2(iw, ih),
                                        );
                                        let uv = egui::Rect::from_min_max(
                                            egui::pos2(0.0, 0.0),
                                            egui::pos2(1.0, 1.0),
                                        );
                                        fp.image(tex.id(), dest, uv, egui::Color32::WHITE);
                                        drew_image = true;
                                    }
                                    Err(err) => {
                                        img_err = Some(err);
                                    }
                                }
                            }
                            if !drew_image {
                                let cross = egui::Stroke::new(
                                    1.0,
                                    egui::Color32::from_rgba_unmultiplied(100, 116, 139, 130),
                                );
                                fp.line_segment(
                                    [
                                        fr.left_top() + egui::vec2(4.0, 4.0),
                                        fr.right_bottom() - egui::vec2(4.0, 4.0),
                                    ],
                                    cross,
                                );
                                fp.line_segment(
                                    [
                                        fr.right_top() + egui::vec2(-4.0, 4.0),
                                        fr.left_bottom() + egui::vec2(4.0, -4.0),
                                    ],
                                    cross,
                                );
                                let (caption, text_col) = if let Some(err) = img_err {
                                    (
                                        format!(
                                            "[MISSING IMAGE] {}\n{err}",
                                            f.display_image_name()
                                        ),
                                        egui::Color32::from_rgb(185, 28, 28),
                                    )
                                } else {
                                    (
                                        format!(
                                            "[IMAGE] {}\n{}",
                                            f.content,
                                            f.display_image_name()
                                        ),
                                        egui::Color32::from_rgb(51, 65, 85),
                                    )
                                };
                                let mut job = egui::text::LayoutJob::default();
                                job.wrap.max_width = (fr.width() - 16.0).max(20.0);
                                job.halign = egui::Align::Center;
                                job.append(
                                    &caption,
                                    0.0,
                                    egui::TextFormat {
                                        font_id: egui::FontId::proportional(font_sz.min(16.0)),
                                        color: text_col,
                                        ..Default::default()
                                    },
                                );
                                let galley = fp.layout_job(job);
                                let y = fr.center().y - galley.size().y * 0.5;
                                fp.galley(egui::pos2(fr.center().x, y), galley, text_col);
                            }
                        } else {
                            let cols = f.columns.clamp(1, 3);
                            let pad = 12.0 * zoom;
                            let inner_w = (fr.width() - pad * 2.0).max(16.0);
                            let gap = if cols > 1 { 12.0 * zoom } else { 0.0 };
                            let col_w =
                                ((inner_w - gap * (cols as f32 - 1.0)) / cols as f32).max(12.0);
                            let metrics = f.typography_metrics();
                            let line_h = (metrics.line_height_pt() * zoom).max(font_sz);
                            let extra_letter_spacing = metrics.char_spacing_pt() * zoom;
                            let chunks = split_into_columns(&f.content, cols);
                            for (ci, chunk) in chunks.iter().enumerate() {
                                let col_left = fr.left() + pad + ci as f32 * (col_w + gap);
                                let mut job = egui::text::LayoutJob::default();
                                job.wrap.max_width = col_w;
                                job.halign = f.align.to_egui();
                                job.append(
                                    chunk,
                                    0.0,
                                    egui::TextFormat {
                                        font_id: font_id.clone(),
                                        color: fg,
                                        italics: f.italic,
                                        line_height: Some(line_h),
                                        extra_letter_spacing,
                                        ..Default::default()
                                    },
                                );
                                let galley = fp.layout_job(job);
                                let anchor_x = match f.align {
                                    TextAlign::Left => col_left,
                                    TextAlign::Center => col_left + col_w * 0.5,
                                    TextAlign::Right => col_left + col_w,
                                };
                                fp.galley(egui::pos2(anchor_x, fr.top() + 12.0 * zoom), galley, fg);
                                if ci > 0 && show_guides {
                                    let dx = col_left - gap * 0.5;
                                    fp.line_segment(
                                        [
                                            egui::pos2(dx, fr.top() + 10.0 * zoom),
                                            egui::pos2(dx, fr.bottom() - 10.0 * zoom),
                                        ],
                                        egui::Stroke::new(
                                            0.75,
                                            egui::Color32::from_rgba_unmultiplied(13, 148, 136, 95),
                                        ),
                                    );
                                }
                            }
                        }

                        if is_selected {
                            page_painter.rect_filled(handle_rect, 2.0, to_egui_color(accent));
                            page_painter.rect_stroke(
                                handle_rect,
                                2.0,
                                egui::Stroke::new(1.0, egui::Color32::WHITE),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                }

                if bleed > 0.0 {
                    draw_canvas_crop_marks(&bg_painter, bleed_rect, bleed_px);
                }
            });

            if let Some(i) = clicked_frame {
                self.sel_frame = Some(i);
            }
            if let Some((i, delta, started)) = drag_move {
                if started && !self.drag_snapshot_taken {
                    self.history.push(self.pub_.clone());
                    self.drag_snapshot_taken = true;
                }
                if delta.x != 0.0 || delta.y != 0.0 {
                    if let Some(page) = self.pub_.pages.get_mut(self.active_page)
                        && let Some(f) = page.get_mut(i)
                    {
                        let mut nx =
                            snap_pt((f.x + delta.x / zoom).max(0.0), self.snap_grid).max(0.0);
                        let mut ny =
                            snap_pt((f.y + delta.y / zoom).max(0.0), self.snap_grid).max(0.0);
                        if self.snap_guides {
                            let (sx, sy) =
                                press_ops::snap_point_to_guides(nx, ny, &self.custom_guides, 6.0);
                            nx = sx.max(0.0);
                            ny = sy.max(0.0);
                        }
                        f.x = nx;
                        f.y = ny;
                    }
                    self.sel_frame = Some(i);
                    self.dirty = true;
                }
            }
            if let Some((i, delta, started)) = drag_resize {
                if started && !self.drag_snapshot_taken {
                    self.history.push(self.pub_.clone());
                    self.drag_snapshot_taken = true;
                }
                if delta.x != 0.0 || delta.y != 0.0 {
                    if let Some(page) = self.pub_.pages.get_mut(self.active_page)
                        && let Some(f) = page.get_mut(i)
                    {
                        f.w = snap_pt((f.w + delta.x / zoom).max(MIN_FRAME_W), self.snap_grid)
                            .max(MIN_FRAME_W);
                        f.h = snap_pt((f.h + delta.y / zoom).max(MIN_FRAME_H), self.snap_grid)
                            .max(MIN_FRAME_H);
                    }
                    self.dirty = true;
                }
            }
            if end_drag {
                self.drag_snapshot_taken = false;
            }
        });

        if self.preflight_open {
            let mut open = self.preflight_open;
            let mut rerun = false;
            let mut jump_target: Option<(usize, Option<u64>)> = None;
            egui::Window::new("Preflight Report")
                .open(&mut open)
                .default_width(480.0)
                .default_height(320.0)
                .resizable(true)
                .show(&ctx, |ui| {
                    let (errors, warnings, infos) =
                        press_ops::preflight_summary(&self.preflight_issues);
                    ui.horizontal(|ui| {
                        ui.strong(format!(
                            "{errors} Error(s)  |  {warnings} Warning(s)  |  {infos} Info(s)"
                        ));
                        if ui.button("Re-run").clicked() {
                            rerun = true;
                        }
                    });
                    ui.separator();
                    if self.preflight_issues.is_empty() {
                        ui.colored_label(
                            egui::Color32::from_rgb(22, 163, 74),
                            "No preflight issues found. Publication is ready for print.",
                        );
                    } else {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for issue in &self.preflight_issues {
                                let (badge, color) = match issue.severity {
                                    press_ops::PreflightSeverity::Error => {
                                        ("ERROR", egui::Color32::from_rgb(220, 38, 38))
                                    }
                                    press_ops::PreflightSeverity::Warning => {
                                        ("WARN", egui::Color32::from_rgb(217, 119, 6))
                                    }
                                    press_ops::PreflightSeverity::Info => {
                                        ("INFO", egui::Color32::from_rgb(2, 132, 199))
                                    }
                                };
                                ui.horizontal_wrapped(|ui| {
                                    ui.colored_label(color, format!("[{badge}]"));
                                    ui.label(format!(
                                        "P{} {}: {}",
                                        issue.page_index + 1,
                                        issue.code,
                                        issue.message
                                    ));
                                    if ui.small_button("Go").clicked() {
                                        jump_target = Some((issue.page_index, issue.frame_id));
                                    }
                                });
                            }
                        });
                    }
                });
            self.preflight_open = open;
            if rerun {
                self.run_preflight();
            }
            if let Some((p_idx, fid)) = jump_target
                && p_idx < self.pub_.pages.len()
            {
                self.active_page = p_idx;
                self.sel_frame =
                    fid.and_then(|id| self.pub_.pages[p_idx].iter().position(|f| f.id == id));
                self.status = format!("Jumped to preflight issue on page {}", p_idx + 1);
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Press — Offline Publishing",
        [1180.0, 740.0],
        |cc| Box::new(PressApp::new(cc)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_last_page_guard_and_clamping() {
        let mut pb = Publication::template("flyer");
        let mut active = 99usize;
        let mut sel = Some(42usize);
        clamp_selection(&mut pb, &mut active, &mut sel);
        assert_eq!(active, 0);
        assert_eq!(sel, Some(2));
        // Cannot delete the only page.
        assert!(!delete_page(&mut pb, &mut active, &mut sel));
        assert_eq!(pb.pages.len(), 1);

        duplicate_page(&mut pb, &mut active, &mut sel);
        assert_eq!(pb.pages.len(), 2);
        assert_eq!(active, 1);
        assert_eq!(sel, None);

        assert!(delete_page(&mut pb, &mut active, &mut sel));
        assert_eq!(pb.pages.len(), 1);
        assert_eq!(active, 0);
    }

    #[test]
    fn brochure_template_has_three_columns() {
        let pb = Publication::template("brochure");
        assert_eq!(pb.title, "Tri-Fold Brochure");
        let text_cols: Vec<&LayoutFrame> = pb.pages[0]
            .iter()
            .filter(|f| f.kind == FrameKind::Text)
            .collect();
        assert_eq!(text_cols.len(), 3);
        assert!(text_cols[0].x < text_cols[1].x);
        assert!(text_cols[1].x < text_cols[2].x);
        assert!(text_cols[0].x + text_cols[0].w < text_cols[1].x);
        assert!(text_cols[1].x + text_cols[1].w < text_cols[2].x);
    }

    #[test]
    fn split_into_columns_distributes_words_and_paragraphs() {
        let single = split_into_columns("one two three four", 1);
        assert_eq!(single, vec!["one two three four"]);

        let three_words = split_into_columns("alpha beta gamma delta epsilon zeta", 3);
        assert_eq!(three_words.len(), 3);
        assert_eq!(three_words[0], "alpha beta");
        assert_eq!(three_words[1], "gamma delta");
        assert_eq!(three_words[2], "epsilon zeta");

        let three_paras = split_into_columns("Para 1\nPara 2\nPara 3", 3);
        assert_eq!(three_paras, vec!["Para 1", "Para 2", "Para 3"]);
    }

    #[test]
    fn pdf_export_includes_bleed_trim_cmyk_and_creator() {
        let mut pb = Publication::template("brochure");
        pb.use_cmyk = true;
        pb.bleed_pt = 9.0;
        let bytes = pb.to_pdf().to_bytes().expect("pdf bytes");
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.starts_with("%PDF-1.4"));
        assert!(pdf.contains("/BleedBox"));
        assert!(pdf.contains("/TrimBox"));
        assert!(pdf.contains("/Creator (Vellum Press)"));
        // CMYK fill operator `k` emitted for brochure rectangles.
        assert!(pdf.contains(" k "));
    }
}
