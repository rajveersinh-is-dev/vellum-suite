//! Pure-Rust PDF 1.4 document writer.
//! Zero external PDF dependencies. Supports multi-page layouts, standard 14
//! Type1 fonts with WinAnsiEncoding, vector shapes (rect, rounded rect, circle,
//! ellipse, polygon, line, dashed line, arrow), CMYK fill/stroke for print-ready
//! publishing with TrimBox/BleedBox, tables with automatic pagination, embedded
//! vector charts (bar, horizontal bar, line, pie), headers/footers, page
//! numbering, FlateDecode stream compression, RGB/RGBA/JPEG Image XObjects,
//! document outlines/bookmarks, and clickable link annotations.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use vellum_core::{ChartKind, ChartSpec, ColorRgba, Result, VellumError};

const LETTER_WIDTH_PT: f32 = 612.0;
const LETTER_HEIGHT_PT: f32 = 792.0;
const TABLE_BOTTOM_MARGIN_PT: f32 = 24.0;
const BEZIER_CIRCLE_K: f32 = 0.5523;
const MAX_IMAGE_DIM: u32 = 16_384;
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

/// Compresses `data` using pure-Rust zlib (`FlateDecode`) for PDF streams.
pub fn compress_flate(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data)?;
    Ok(encoder.finish()?)
}

fn build_stream_object(raw: &[u8], extra_dict: &str, try_flate: bool) -> Vec<u8> {
    let compressed = if try_flate {
        compress_flate(raw).ok().filter(|c| c.len() < raw.len())
    } else {
        None
    };
    let (payload, filter) = match compressed.as_deref() {
        Some(c) => (c, " /Filter /FlateDecode"),
        None => (raw, ""),
    };
    let extra = if extra_dict.is_empty() {
        String::new()
    } else {
        format!(" {extra_dict}")
    };
    let header = format!("<< /Length {}{filter}{extra} >>\nstream\n", payload.len());
    let mut out = Vec::with_capacity(header.len() + payload.len() + 10);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(b"\nendstream");
    out
}

#[derive(Debug, Clone)]
enum PdfImageData {
    Rgb {
        width: u32,
        height: u32,
        rgb: Vec<u8>,
        alpha: Option<Vec<u8>>,
    },
    Jpeg {
        width: u32,
        height: u32,
        data: Vec<u8>,
    },
}

#[derive(Debug, Clone)]
struct PdfImage {
    name: String,
    data: PdfImageData,
}

#[derive(Debug, Clone)]
struct PdfBookmark {
    title: String,
    page_index: usize,
    y_top: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LinkTarget {
    Uri(String),
    InternalPage(usize),
}

#[derive(Debug, Clone)]
struct PdfLink {
    x: f32,
    y_top: f32,
    w: f32,
    h: f32,
    target: LinkTarget,
}

fn validate_image_dims(img_w: u32, img_h: u32, channels: usize) -> Result<usize> {
    if img_w == 0 || img_h == 0 || img_w > MAX_IMAGE_DIM || img_h > MAX_IMAGE_DIM {
        return Err(VellumError::Validation(format!(
            "Invalid image dimensions {img_w}x{img_h} (must be in 1..={MAX_IMAGE_DIM})"
        )));
    }
    let pixels = (img_w as usize)
        .checked_mul(img_h as usize)
        .ok_or_else(|| VellumError::Validation("Image dimensions overflow".into()))?;
    let total = pixels
        .checked_mul(channels)
        .ok_or_else(|| VellumError::Validation("Image byte size overflow".into()))?;
    if total > MAX_IMAGE_BYTES {
        return Err(VellumError::Validation(format!(
            "Image byte size {total} exceeds limit {MAX_IMAGE_BYTES}"
        )));
    }
    Ok(total)
}

fn validate_placement_rect(w: f32, h: f32) -> Result<()> {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return Err(VellumError::Validation(
            "Rectangle width and height must be finite and positive".into(),
        ));
    }
    Ok(())
}

fn sanitize_link_target(uri: &str) -> Result<LinkTarget> {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return Err(VellumError::Validation("Link URI cannot be empty".into()));
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(VellumError::Validation(
            "Link URI cannot contain control characters".into(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("javascript:")
        || lower.starts_with("vbscript:")
        || lower.starts_with("data:")
    {
        return Err(VellumError::Validation(format!(
            "Disallowed link URI scheme in '{trimmed}'"
        )));
    }
    if let Some(rest) = lower.strip_prefix("#page=") {
        let page_num: usize = rest.parse().map_err(|_| {
            VellumError::Validation(format!("Invalid internal page link '{trimmed}'"))
        })?;
        if page_num == 0 {
            return Err(VellumError::Validation(
                "Internal page link must be >= 1".into(),
            ));
        }
        return Ok(LinkTarget::InternalPage(page_num));
    }
    if lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")
    {
        return Ok(LinkTarget::Uri(trimmed.to_string()));
    }
    Err(VellumError::Validation(format!(
        "Unsupported link URI scheme in '{trimmed}'"
    )))
}
const PIE_PALETTE: [ColorRgba; 10] = [
    ColorRgba::rgb(37, 99, 235),
    ColorRgba::rgb(20, 128, 118),
    ColorRgba::rgb(217, 119, 6),
    ColorRgba::rgb(225, 29, 72),
    ColorRgba::rgb(124, 58, 237),
    ColorRgba::rgb(16, 185, 129),
    ColorRgba::rgb(14, 165, 233),
    ColorRgba::rgb(245, 158, 11),
    ColorRgba::rgb(236, 72, 153),
    ColorRgba::rgb(71, 85, 105),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfFont {
    Helvetica,
    HelveticaBold,
    HelveticaOblique,
    TimesRoman,
    TimesBold,
    Courier,
    HelveticaBoldOblique,
    TimesItalic,
    TimesBoldItalic,
    CourierBold,
    CourierOblique,
}

impl PdfFont {
    fn resource_name(self) -> &'static str {
        match self {
            Self::Helvetica => "F1",
            Self::HelveticaBold => "F2",
            Self::HelveticaOblique => "F3",
            Self::TimesRoman => "F4",
            Self::TimesBold => "F5",
            Self::Courier => "F6",
            Self::HelveticaBoldOblique => "F7",
            Self::TimesItalic => "F8",
            Self::TimesBoldItalic => "F9",
            Self::CourierBold => "F10",
            Self::CourierOblique => "F11",
        }
    }

    fn base_font(self) -> &'static str {
        match self {
            Self::Helvetica => "Helvetica",
            Self::HelveticaBold => "Helvetica-Bold",
            Self::HelveticaOblique => "Helvetica-Oblique",
            Self::TimesRoman => "Times-Roman",
            Self::TimesBold => "Times-Bold",
            Self::Courier => "Courier",
            Self::HelveticaBoldOblique => "Helvetica-BoldOblique",
            Self::TimesItalic => "Times-Italic",
            Self::TimesBoldItalic => "Times-BoldItalic",
            Self::CourierBold => "Courier-Bold",
            Self::CourierOblique => "Courier-Oblique",
        }
    }

    fn is_monospace(self) -> bool {
        matches!(
            self,
            Self::Courier | Self::CourierBold | Self::CourierOblique
        )
    }

    fn is_bold(self) -> bool {
        matches!(
            self,
            Self::HelveticaBold
                | Self::HelveticaBoldOblique
                | Self::TimesBold
                | Self::TimesBoldItalic
                | Self::CourierBold
        )
    }

    fn all() -> [Self; 11] {
        [
            Self::Helvetica,
            Self::HelveticaBold,
            Self::HelveticaOblique,
            Self::TimesRoman,
            Self::TimesBold,
            Self::Courier,
            Self::HelveticaBoldOblique,
            Self::TimesItalic,
            Self::TimesBoldItalic,
            Self::CourierBold,
            Self::CourierOblique,
        ]
    }
}

fn sanitize_page_dims(width_pt: f32, height_pt: f32) -> (f32, f32) {
    let w = if width_pt.is_finite() && width_pt > 0.0 {
        width_pt
    } else {
        LETTER_WIDTH_PT
    };
    let h = if height_pt.is_finite() && height_pt > 0.0 {
        height_pt
    } else {
        LETTER_HEIGHT_PT
    };
    (w, h)
}

fn safe_pt(v: f32) -> f32 {
    if v.is_finite() && v != 0.0 { v } else { 0.0 }
}

fn fmt_pt(v: f32) -> String {
    format!("{:.2}", safe_pt(v))
}

fn safe_color_comp(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn char_width_factor(c: char) -> f32 {
    match c {
        'i' | 'l' | 'I' | 'j' | '!' | '.' | ',' | ';' | ':' | '\'' | '|' | '`' | ' ' => 0.26,
        'W' | 'M' | 'm' | 'w' | '%' | '@' | '—' | '…' | 'Œ' | 'œ' => 0.82,
        c if c.is_uppercase() => 0.68,
        _ => 0.52,
    }
}

fn single_char_width(c: char, font: PdfFont, size_pt: f32) -> f32 {
    if !size_pt.is_finite() || size_pt <= 0.0 {
        return 0.0;
    }
    if font.is_monospace() {
        return size_pt * 0.60;
    }
    let factor = char_width_factor(c);
    let bold_scale = if font.is_bold() { 1.06 } else { 1.0 };
    factor * bold_scale * size_pt
}

/// Estimates rendered text width in typographic points using lightweight
/// per-character-class metrics for standard Type1 fonts.
pub fn estimate_text_width(text: &str, font: PdfFont, size_pt: f32) -> f32 {
    if !size_pt.is_finite() || size_pt <= 0.0 {
        return 0.0;
    }
    if font.is_monospace() {
        return text.chars().count() as f32 * size_pt * 0.60;
    }
    let bold_scale = if font.is_bold() { 1.06 } else { 1.0 };
    let total_factor: f32 = text.chars().map(char_width_factor).sum();
    total_factor * bold_scale * size_pt
}

fn truncate_to_width(text: &str, font: PdfFont, size_pt: f32, max_width_pt: f32) -> String {
    if !max_width_pt.is_finite() || max_width_pt <= 0.0 {
        return String::new();
    }
    if estimate_text_width(text, font, size_pt) <= max_width_pt {
        return text.to_string();
    }
    let ellipsis = "...";
    let ellipsis_w = estimate_text_width(ellipsis, font, size_pt);
    let mut out = String::new();
    let mut acc_w = 0.0f32;
    if ellipsis_w >= max_width_pt {
        for ch in text.chars() {
            let cw = single_char_width(ch, font, size_pt);
            if acc_w + cw > max_width_pt {
                break;
            }
            acc_w += cw;
            out.push(ch);
        }
        return out;
    }
    let target = max_width_pt - ellipsis_w;
    for ch in text.chars() {
        let cw = single_char_width(ch, font, size_pt);
        if acc_w + cw > target {
            break;
        }
        acc_w += cw;
        out.push(ch);
    }
    out.push_str(ellipsis);
    out
}

fn take_word_chunk(word: &str, font: PdfFont, size_pt: f32, max_width_pt: f32) -> (&str, &str) {
    let mut end = 0usize;
    let mut acc_w = 0.0f32;
    for (idx, ch) in word.char_indices() {
        let cw = single_char_width(ch, font, size_pt);
        if end > 0 && acc_w + cw > max_width_pt {
            break;
        }
        acc_w += cw;
        end = idx + ch.len_utf8();
    }
    if end == 0 {
        word.split_at(word.len())
    } else {
        word.split_at(end)
    }
}

fn format_chart_num(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    let v = if v.abs() < 1e-9 { 0.0 } else { v };
    let mag = v.abs();
    if mag >= 1000.0 || (v - v.round()).abs() < 0.05 {
        format!("{v:.0}")
    } else if mag < 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.1}")
    }
}

fn rounded_rect_path(x: f32, y0: f32, w: f32, h: f32, radius: f32) -> String {
    let w = safe_pt(w).max(0.0);
    let h = safe_pt(h).max(0.0);
    let rad = safe_pt(radius).min(w * 0.5).min(h * 0.5).max(0.0);
    let y1 = y0 + h;
    let k = rad * BEZIER_CIRCLE_K;
    format!(
        "{} {} m {} {} l \
        {} {} {} {} {} {} c \
        {} {} l \
        {} {} {} {} {} {} c \
        {} {} l \
        {} {} {} {} {} {} c \
        {} {} l \
        {} {} {} {} {} {} c h",
        fmt_pt(x + rad),
        fmt_pt(y0),
        fmt_pt(x + w - rad),
        fmt_pt(y0),
        fmt_pt(x + w - rad + k),
        fmt_pt(y0),
        fmt_pt(x + w),
        fmt_pt(y0 + rad - k),
        fmt_pt(x + w),
        fmt_pt(y0 + rad),
        fmt_pt(x + w),
        fmt_pt(y1 - rad),
        fmt_pt(x + w),
        fmt_pt(y1 - rad + k),
        fmt_pt(x + w - rad + k),
        fmt_pt(y1),
        fmt_pt(x + w - rad),
        fmt_pt(y1),
        fmt_pt(x + rad),
        fmt_pt(y1),
        fmt_pt(x + rad - k),
        fmt_pt(y1),
        fmt_pt(x),
        fmt_pt(y1 - rad + k),
        fmt_pt(x),
        fmt_pt(y1 - rad),
        fmt_pt(x),
        fmt_pt(y0 + rad),
        fmt_pt(x),
        fmt_pt(y0 + rad - k),
        fmt_pt(x + rad - k),
        fmt_pt(y0),
        fmt_pt(x + rad),
        fmt_pt(y0),
    )
}

fn ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32) -> String {
    let rx = safe_pt(rx).max(0.0);
    let ry = safe_pt(ry).max(0.0);
    let kx = rx * BEZIER_CIRCLE_K;
    let ky = ry * BEZIER_CIRCLE_K;
    format!(
        "{} {} m \
        {} {} {} {} {} {} c \
        {} {} {} {} {} {} c \
        {} {} {} {} {} {} c \
        {} {} {} {} {} {} c h",
        fmt_pt(cx + rx),
        fmt_pt(cy),
        fmt_pt(cx + rx),
        fmt_pt(cy + ky),
        fmt_pt(cx + kx),
        fmt_pt(cy + ry),
        fmt_pt(cx),
        fmt_pt(cy + ry),
        fmt_pt(cx - kx),
        fmt_pt(cy + ry),
        fmt_pt(cx - rx),
        fmt_pt(cy + ky),
        fmt_pt(cx - rx),
        fmt_pt(cy),
        fmt_pt(cx - rx),
        fmt_pt(cy - ky),
        fmt_pt(cx - kx),
        fmt_pt(cy - ry),
        fmt_pt(cx),
        fmt_pt(cy - ry),
        fmt_pt(cx + kx),
        fmt_pt(cy - ry),
        fmt_pt(cx + rx),
        fmt_pt(cy - ky),
        fmt_pt(cx + rx),
        fmt_pt(cy),
    )
}

/// A single PDF page whose coordinate origin is top-left (converted to PDF
/// bottom-left automatically during rendering).
#[derive(Debug, Clone)]
pub struct PdfPage {
    pub width_pt: f32,
    pub height_pt: f32,
    bleed_pt: f32,
    commands: String,
    images: Vec<PdfImage>,
}

impl PdfPage {
    pub fn new(width_pt: f32, height_pt: f32) -> Self {
        let (w, h) = sanitize_page_dims(width_pt, height_pt);
        Self {
            width_pt: w,
            height_pt: h,
            bleed_pt: 0.0,
            commands: String::new(),
            images: Vec::new(),
        }
    }

    /// Sets optional bleed margin (in points). When `> 0.0`, PDF export emits
    /// `/BleedBox` and inset `/TrimBox` alongside `/MediaBox`.
    pub fn set_bleed_pt(&mut self, bleed_pt: f32) {
        let max_bleed = (self.width_pt.min(self.height_pt) * 0.49).max(0.0);
        self.bleed_pt = safe_pt(bleed_pt).clamp(0.0, max_bleed);
    }

    pub fn bleed_pt(&self) -> f32 {
        self.bleed_pt
    }

    pub fn fill_rect(&mut self, x: f32, y_top: f32, w: f32, h: f32, color: ColorRgba) {
        let (r, g, b) = color.to_pdf_rgb();
        let x = safe_pt(x);
        let w = safe_pt(w);
        let h = safe_pt(h);
        let y = safe_pt(self.height_pt - safe_pt(y_top) - h);
        let _ = writeln!(
            self.commands,
            "{:.3} {:.3} {:.3} rg {} {} {} {} re f",
            safe_color_comp(r),
            safe_color_comp(g),
            safe_color_comp(b),
            fmt_pt(x),
            fmt_pt(y),
            fmt_pt(w),
            fmt_pt(h)
        );
    }

    pub fn fill_rect_cmyk(&mut self, x: f32, y_top: f32, w: f32, h: f32, color: ColorRgba) {
        let (c, m, y_c, k) = color.to_pdf_cmyk();
        let x = safe_pt(x);
        let w = safe_pt(w);
        let h = safe_pt(h);
        let y = safe_pt(self.height_pt - safe_pt(y_top) - h);
        let _ = writeln!(
            self.commands,
            "{:.3} {:.3} {:.3} {:.3} k {} {} {} {} re f",
            safe_color_comp(c),
            safe_color_comp(m),
            safe_color_comp(y_c),
            safe_color_comp(k),
            fmt_pt(x),
            fmt_pt(y),
            fmt_pt(w),
            fmt_pt(h)
        );
    }

    pub fn fill_rounded_rect(
        &mut self,
        x: f32,
        y_top: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: ColorRgba,
    ) {
        let (r, g, b) = color.to_pdf_rgb();
        let y0 = safe_pt(self.height_pt - safe_pt(y_top) - safe_pt(h));
        let path = rounded_rect_path(safe_pt(x), y0, w, h, radius);
        let _ = writeln!(
            self.commands,
            "{:.3} {:.3} {:.3} rg {path} f",
            safe_color_comp(r),
            safe_color_comp(g),
            safe_color_comp(b)
        );
    }

    pub fn stroke_rounded_rect(
        &mut self,
        x: f32,
        y_top: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: ColorRgba,
        line_width: f32,
    ) {
        let (r, g, b) = color.to_pdf_rgb();
        let y0 = safe_pt(self.height_pt - safe_pt(y_top) - safe_pt(h));
        let path = rounded_rect_path(safe_pt(x), y0, w, h, radius);
        let _ = writeln!(
            self.commands,
            "{:.3} {:.3} {:.3} RG {} w {path} S",
            safe_color_comp(r),
            safe_color_comp(g),
            safe_color_comp(b),
            fmt_pt(safe_pt(line_width).max(0.0))
        );
    }

    pub fn fill_circle(&mut self, cx: f32, cy_top: f32, radius: f32, color: ColorRgba) {
        self.fill_ellipse(cx, cy_top, radius, radius, color);
    }

    pub fn stroke_circle(
        &mut self,
        cx: f32,
        cy_top: f32,
        radius: f32,
        color: ColorRgba,
        line_width: f32,
    ) {
        self.stroke_ellipse(cx, cy_top, radius, radius, color, line_width);
    }

    pub fn fill_ellipse(&mut self, cx: f32, cy_top: f32, rx: f32, ry: f32, color: ColorRgba) {
        let (r, g, b) = color.to_pdf_rgb();
        let cy = safe_pt(self.height_pt - safe_pt(cy_top));
        let path = ellipse_path(safe_pt(cx), cy, rx, ry);
        let _ = writeln!(
            self.commands,
            "{:.3} {:.3} {:.3} rg {path} f",
            safe_color_comp(r),
            safe_color_comp(g),
            safe_color_comp(b)
        );
    }

    pub fn stroke_ellipse(
        &mut self,
        cx: f32,
        cy_top: f32,
        rx: f32,
        ry: f32,
        color: ColorRgba,
        line_width: f32,
    ) {
        let (r, g, b) = color.to_pdf_rgb();
        let cy = safe_pt(self.height_pt - safe_pt(cy_top));
        let path = ellipse_path(safe_pt(cx), cy, rx, ry);
        let _ = writeln!(
            self.commands,
            "{:.3} {:.3} {:.3} RG {} w {path} S",
            safe_color_comp(r),
            safe_color_comp(g),
            safe_color_comp(b),
            fmt_pt(safe_pt(line_width).max(0.0))
        );
    }

    fn build_polygon_path(&self, points: &[(f32, f32)]) -> Option<String> {
        let (first_x, first_y) = *points.first()?;
        let mut path = format!(
            "{} {} m",
            fmt_pt(first_x),
            fmt_pt(self.height_pt - safe_pt(first_y))
        );
        for &(px, py_top) in &points[1..] {
            let _ = write!(
                path,
                " {} {} l",
                fmt_pt(px),
                fmt_pt(self.height_pt - safe_pt(py_top))
            );
        }
        path.push_str(" h");
        Some(path)
    }

    pub fn fill_polygon(&mut self, points: &[(f32, f32)], color: ColorRgba) {
        if points.len() < 3 {
            return;
        }
        if let Some(path) = self.build_polygon_path(points) {
            let (r, g, b) = color.to_pdf_rgb();
            let _ = writeln!(
                self.commands,
                "{:.3} {:.3} {:.3} rg {path} f",
                safe_color_comp(r),
                safe_color_comp(g),
                safe_color_comp(b)
            );
        }
    }

    pub fn stroke_polygon(&mut self, points: &[(f32, f32)], color: ColorRgba, line_width: f32) {
        if points.len() < 2 {
            return;
        }
        if let Some(path) = self.build_polygon_path(points) {
            let (r, g, b) = color.to_pdf_rgb();
            let _ = writeln!(
                self.commands,
                "{:.3} {:.3} {:.3} RG {} w {path} S",
                safe_color_comp(r),
                safe_color_comp(g),
                safe_color_comp(b),
                fmt_pt(safe_pt(line_width).max(0.0))
            );
        }
    }

    pub fn stroke_rect(
        &mut self,
        x: f32,
        y_top: f32,
        w: f32,
        h: f32,
        color: ColorRgba,
        line_width: f32,
    ) {
        let (r, g, b) = color.to_pdf_rgb();
        let x = safe_pt(x);
        let w = safe_pt(w);
        let h = safe_pt(h);
        let y = safe_pt(self.height_pt - safe_pt(y_top) - h);
        let _ = writeln!(
            self.commands,
            "{:.3} {:.3} {:.3} RG {} w {} {} {} {} re S",
            safe_color_comp(r),
            safe_color_comp(g),
            safe_color_comp(b),
            fmt_pt(safe_pt(line_width).max(0.0)),
            fmt_pt(x),
            fmt_pt(y),
            fmt_pt(w),
            fmt_pt(h)
        );
    }

    pub fn draw_line(
        &mut self,
        x1: f32,
        y1_top: f32,
        x2: f32,
        y2_top: f32,
        color: ColorRgba,
        line_width: f32,
    ) {
        let (r, g, b) = color.to_pdf_rgb();
        let y1 = safe_pt(self.height_pt - safe_pt(y1_top));
        let y2 = safe_pt(self.height_pt - safe_pt(y2_top));
        let _ = writeln!(
            self.commands,
            "{:.3} {:.3} {:.3} RG {} w {} {} m {} {} l S",
            safe_color_comp(r),
            safe_color_comp(g),
            safe_color_comp(b),
            fmt_pt(safe_pt(line_width).max(0.0)),
            fmt_pt(x1),
            fmt_pt(y1),
            fmt_pt(x2),
            fmt_pt(y2)
        );
    }

    pub fn draw_dashed_line(
        &mut self,
        x1: f32,
        y1_top: f32,
        x2: f32,
        y2_top: f32,
        color: ColorRgba,
        line_width: f32,
        dash: f32,
    ) {
        let dash = safe_pt(dash).max(0.5);
        let _ = writeln!(self.commands, "q [{dash:.1} {dash:.1}] 0 d");
        self.draw_line(x1, y1_top, x2, y2_top, color, line_width);
        let _ = writeln!(self.commands, "Q");
    }

    pub fn draw_arrow(
        &mut self,
        x1: f32,
        y1_top: f32,
        x2: f32,
        y2_top: f32,
        color: ColorRgba,
        line_width: f32,
    ) {
        let x1 = safe_pt(x1);
        let y1_top = safe_pt(y1_top);
        let x2 = safe_pt(x2);
        let y2_top = safe_pt(y2_top);
        let lw = safe_pt(line_width).max(0.0);
        self.draw_line(x1, y1_top, x2, y2_top, color, lw);
        let dx = x2 - x1;
        let dy = y2_top - y1_top;
        let len = (dx * dx + dy * dy).sqrt().max(1.0);
        let ux = dx / len;
        let uy = dy / len;
        let sz = 7.0 + lw;
        let lx = x2 - ux * sz - uy * (sz * 0.45);
        let ly = y2_top - uy * sz + ux * (sz * 0.45);
        let rx = x2 - ux * sz + uy * (sz * 0.45);
        let ry = y2_top - uy * sz - ux * (sz * 0.45);
        self.fill_polygon(&[(x2, y2_top), (lx, ly), (rx, ry)], color);
    }

    /// Draws subtle crop/bleed marks around the trim box for print-ready PDFs.
    pub fn draw_crop_marks(&mut self, bleed_pt: f32) {
        let bleed_pt = safe_pt(bleed_pt).max(0.0);
        let c = ColorRgba::rgb(90, 90, 90);
        let m = (bleed_pt * 0.7).max(8.0);
        let w = self.width_pt;
        let h = self.height_pt;
        self.draw_line(0.0, bleed_pt, m, bleed_pt, c, 0.5);
        self.draw_line(bleed_pt, 0.0, bleed_pt, m, c, 0.5);
        self.draw_line(w - m, bleed_pt, w, bleed_pt, c, 0.5);
        self.draw_line(w - bleed_pt, 0.0, w - bleed_pt, m, c, 0.5);
        self.draw_line(0.0, h - bleed_pt, m, h - bleed_pt, c, 0.5);
        self.draw_line(bleed_pt, h - m, bleed_pt, h, c, 0.5);
        self.draw_line(w - m, h - bleed_pt, w, h - bleed_pt, c, 0.5);
        self.draw_line(w - bleed_pt, h - m, w - bleed_pt, h, c, 0.5);
    }

    pub fn draw_text(
        &mut self,
        text: &str,
        x: f32,
        y_top: f32,
        font: PdfFont,
        size_pt: f32,
        color: ColorRgba,
    ) {
        let (r, g, b) = color.to_pdf_rgb();
        let size = safe_pt(size_pt).max(0.0);
        let y = safe_pt(self.height_pt - safe_pt(y_top) - size);
        let escaped = escape_pdf_string(text);
        let _ = writeln!(
            self.commands,
            "BT {:.3} {:.3} {:.3} rg /{} {} Tf {} {} Td ({escaped}) Tj ET",
            safe_color_comp(r),
            safe_color_comp(g),
            safe_color_comp(b),
            font.resource_name(),
            fmt_pt(size),
            fmt_pt(x),
            fmt_pt(y)
        );
    }

    /// Word-wraps and draws multi-line text inside `max_width_pt`, returning
    /// the new `y_top` after the last line.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_wrapped_text(
        &mut self,
        text: &str,
        x: f32,
        mut y_top: f32,
        max_width_pt: f32,
        font: PdfFont,
        size_pt: f32,
        line_height_factor: f32,
        color: ColorRgba,
    ) -> f32 {
        let size = safe_pt(size_pt).max(0.5);
        let lh = safe_pt(line_height_factor).max(0.5);
        let line_step = size * lh;
        let effective_max = safe_pt(max_width_pt).max(size * 0.6);

        for para in text.split('\n') {
            let leading_len = para.bytes().take_while(|b| *b == b' ').count();
            let leading = &para[..leading_len];
            let rest = &para[leading_len..];
            let mut line = String::from(leading);
            let mut line_has_word = false;

            for word in rest.split_whitespace() {
                let word_w = estimate_text_width(word, font, size);
                if !line_has_word {
                    let prefix_w = estimate_text_width(&line, font, size);
                    if prefix_w + word_w <= effective_max {
                        line.push_str(word);
                        line_has_word = true;
                    } else if word_w <= effective_max {
                        line.clear();
                        line.push_str(word);
                        line_has_word = true;
                    } else {
                        if prefix_w >= effective_max * 0.5 {
                            line.clear();
                        }
                        let mut rem = word;
                        while !rem.is_empty() {
                            let avail =
                                (effective_max - estimate_text_width(&line, font, size)).max(0.0);
                            if !line.is_empty() && avail < single_char_width('m', font, size) {
                                self.draw_text(&line, x, y_top, font, size, color);
                                y_top += line_step;
                                line.clear();
                                continue;
                            }
                            let chunk_max = if line.is_empty() {
                                effective_max
                            } else {
                                avail
                            };
                            let (chunk, rest_w) = take_word_chunk(rem, font, size, chunk_max);
                            line.push_str(chunk);
                            rem = rest_w;
                            if !rem.is_empty() {
                                self.draw_text(&line, x, y_top, font, size, color);
                                y_top += line_step;
                                line.clear();
                            }
                        }
                        line_has_word = !line.is_empty();
                    }
                } else {
                    let candidate = format!("{line} {word}");
                    if estimate_text_width(&candidate, font, size) <= effective_max {
                        line = candidate;
                    } else {
                        self.draw_text(&line, x, y_top, font, size, color);
                        y_top += line_step;
                        line.clear();
                        if word_w <= effective_max {
                            line.push_str(word);
                            line_has_word = true;
                        } else {
                            let mut rem = word;
                            while !rem.is_empty() {
                                let (chunk, rest_w) =
                                    take_word_chunk(rem, font, size, effective_max);
                                if rest_w.is_empty() {
                                    line.push_str(chunk);
                                    break;
                                }
                                self.draw_text(chunk, x, y_top, font, size, color);
                                y_top += line_step;
                                rem = rest_w;
                            }
                            line_has_word = !line.is_empty();
                        }
                    }
                }
            }
            if !line.is_empty() {
                self.draw_text(&line, x, y_top, font, size, color);
            }
            y_top += line_step;
        }
        y_top
    }

    pub fn draw_table(
        &mut self,
        x: f32,
        mut y_top: f32,
        col_widths: &[f32],
        rows: &[Vec<String>],
        header_row: bool,
        font_size: f32,
    ) -> f32 {
        let fs = if font_size.is_finite() && font_size > 0.0 {
            font_size
        } else {
            9.0
        };
        let row_h = fs + 10.0;
        let header_bg = ColorRgba::rgb(235, 240, 245);
        let zebra_bg = ColorRgba::rgb(248, 250, 252);
        let border = ColorRgba::rgb(180, 190, 200);
        for (ri, row) in rows.iter().enumerate() {
            let pdf_bottom_y = self.height_pt - y_top - row_h;
            if pdf_bottom_y < TABLE_BOTTOM_MARGIN_PT {
                break;
            }
            let mut cx = safe_pt(x);
            for (ci, raw_w) in col_widths.iter().enumerate() {
                let w = safe_pt(*raw_w).max(0.0);
                if w <= 0.0 {
                    continue;
                }
                if header_row && ri == 0 {
                    self.fill_rect(cx, y_top, w, row_h, header_bg);
                } else if ri % 2 == 0 {
                    self.fill_rect(cx, y_top, w, row_h, zebra_bg);
                }
                self.stroke_rect(cx, y_top, w, row_h, border, 0.5);
                if let Some(cell) = row.get(ci) {
                    let font = if header_row && ri == 0 {
                        PdfFont::HelveticaBold
                    } else {
                        PdfFont::Helvetica
                    };
                    let clipped = truncate_to_width(cell, font, fs, (w - 8.0).max(0.0));
                    if !clipped.is_empty() {
                        self.draw_text(&clipped, cx + 4.0, y_top + 3.0, font, fs, ColorRgba::BLACK);
                    }
                }
                cx += w;
            }
            y_top += row_h;
        }
        y_top
    }

    fn draw_pie_chart(&mut self, spec: &ChartSpec, x: f32, y_top: f32, w: f32, h: f32) {
        let top = y_top + 28.0;
        let avail_h = (h - 38.0).max(20.0);
        let positive: Vec<(&str, f64)> = spec
            .series
            .iter()
            .filter_map(|(lbl, v)| {
                if v.is_finite() && *v > 0.0 {
                    Some((lbl.as_str(), *v))
                } else {
                    None
                }
            })
            .collect();
        let sum: f64 = positive.iter().map(|(_, v)| *v).sum();

        if sum <= 0.0 || !sum.is_finite() {
            let radius = (w.min(avail_h) * 0.30).max(10.0);
            let cx = x + w * 0.5;
            let cy = top + avail_h * 0.44;
            let ring_color = ColorRgba::rgb(203, 213, 225);
            self.stroke_circle(cx, cy, radius, ring_color, (radius * 0.28).max(3.0));
            let msg = "No positive data";
            let msg_w = estimate_text_width(msg, PdfFont::Helvetica, 8.0);
            self.draw_text(
                msg,
                (x + (w - msg_w) * 0.5).max(x + 4.0),
                cy + radius + 8.0,
                PdfFont::Helvetica,
                8.0,
                ColorRgba::rgb(100, 116, 139),
            );
            return;
        }

        let show_legend = w >= 160.0;
        let (pie_area_w, legend_x, legend_w) = if show_legend {
            let lw = (w * 0.44).clamp(72.0, 170.0);
            let pw = (w - lw - 20.0).max(24.0);
            (pw, x + 12.0 + pw + 8.0, lw)
        } else {
            ((w - 16.0).max(24.0), 0.0, 0.0)
        };
        let radius = (pie_area_w.min(avail_h) * 0.44).max(8.0);
        let cx = x + 12.0 + pie_area_w * 0.5;
        let cy_top = top + avail_h * 0.5;
        let segments: usize = 24;
        let mut angle = -std::f64::consts::FRAC_PI_2;
        let multi = positive.len() > 1;

        for (i, &(_, val)) in positive.iter().enumerate() {
            let sweep = (val / sum) * std::f64::consts::TAU;
            let mut wedge = format!("{} {} m", fmt_pt(cx), fmt_pt(self.height_pt - cy_top));
            for s in 0..=segments {
                let a = angle + sweep * (s as f64 / segments as f64);
                let px = cx + radius * (a.cos() as f32);
                let py_top = cy_top + radius * (a.sin() as f32);
                let _ = write!(
                    wedge,
                    " {} {} l",
                    fmt_pt(px),
                    fmt_pt(self.height_pt - py_top)
                );
            }
            wedge.push_str(" h");
            let slice_color = PIE_PALETTE[i % PIE_PALETTE.len()];
            let (r, g, b) = slice_color.to_pdf_rgb();
            let _ = writeln!(
                self.commands,
                "{:.3} {:.3} {:.3} rg {wedge} f",
                safe_color_comp(r),
                safe_color_comp(g),
                safe_color_comp(b)
            );
            if multi {
                let _ = writeln!(self.commands, "1.000 1.000 1.000 RG 0.80 w {wedge} S");
            }
            angle += sweep;
        }

        if show_legend {
            let row_h = 12.5f32;
            let max_rows = ((avail_h - 4.0) / row_h).floor().max(0.0) as usize;
            if max_rows > 0 {
                let truncated = positive.len() > max_rows;
                let shown = if truncated {
                    max_rows.saturating_sub(1)
                } else {
                    positive.len()
                };
                let text_max_w = (legend_w - 14.0).max(16.0);
                let mut ly = top + 4.0;
                for (i, &(lbl, val)) in positive.iter().take(shown).enumerate() {
                    let pct = (val / sum) * 100.0;
                    let swatch = PIE_PALETTE[i % PIE_PALETTE.len()];
                    self.fill_rect(legend_x, ly + 1.5, 7.0, 7.0, swatch);
                    let suffix = format!(" ({pct:.1}%)");
                    let suffix_w = estimate_text_width(&suffix, PdfFont::Helvetica, 7.2);
                    let short_lbl = truncate_to_width(
                        lbl,
                        PdfFont::Helvetica,
                        7.2,
                        (text_max_w - suffix_w).max(12.0),
                    );
                    let entry = format!("{short_lbl}{suffix}");
                    let clipped = truncate_to_width(&entry, PdfFont::Helvetica, 7.2, text_max_w);
                    self.draw_text(
                        &clipped,
                        legend_x + 10.0,
                        ly,
                        PdfFont::Helvetica,
                        7.2,
                        ColorRgba::BLACK,
                    );
                    ly += row_h;
                }
                if truncated {
                    let remaining = positive.len() - shown;
                    let more_txt = format!("+{remaining} more");
                    self.draw_text(
                        &more_txt,
                        legend_x + 10.0,
                        ly,
                        PdfFont::HelveticaOblique,
                        7.2,
                        ColorRgba::rgb(100, 116, 139),
                    );
                }
            }
        }
    }

    fn draw_chart_grid_and_y_ticks(
        &mut self,
        x: f32,
        left_pad: f32,
        cw: f32,
        top: f32,
        ch: f32,
        min_v: f64,
        max_v: f64,
        span: f64,
    ) {
        let grid_color = ColorRgba::rgb(226, 232, 240);
        let zero_color = ColorRgba::rgb(100, 112, 128);
        let tick_color = ColorRgba::rgb(71, 85, 105);
        let y_for = |v: f64| -> f32 { top + ((max_v - v) / span) as f32 * ch };
        let plot_x = x + left_pad;

        let mut ticks = vec![max_v];
        if min_v < 0.0 && max_v > 0.0 {
            ticks.push(0.0);
        }
        if (max_v - min_v).abs() > 1e-9 {
            ticks.push(min_v);
        }
        for tv in ticks {
            let ty = y_for(tv);
            if tv == 0.0 {
                self.draw_line(plot_x, ty, plot_x + cw, ty, zero_color, 0.9);
            } else {
                self.draw_line(plot_x, ty, plot_x + cw, ty, grid_color, 0.5);
            }
            let lbl = format_chart_num(tv);
            let lbl_w = estimate_text_width(&lbl, PdfFont::Helvetica, 6.8);
            let lx = (plot_x - 4.0 - lbl_w).max(x + 2.0);
            self.draw_text(&lbl, lx, ty - 3.4, PdfFont::Helvetica, 6.8, tick_color);
        }
    }

    /// Renders a vector chart (Bar, Horizontal Bar, Line, or Pie) directly into PDF.
    pub fn draw_chart(&mut self, spec: &ChartSpec, x: f32, y_top: f32, w: f32, h: f32) {
        let x = safe_pt(x);
        let y_top = safe_pt(y_top);
        let w = safe_pt(w).max(0.0);
        let h = safe_pt(h).max(0.0);
        self.fill_rect(x, y_top, w, h, ColorRgba::rgb(248, 250, 252));
        self.stroke_rect(x, y_top, w, h, ColorRgba::rgb(210, 218, 226), 0.75);
        let title_clipped = truncate_to_width(
            &spec.title,
            PdfFont::HelveticaBold,
            11.0,
            (w - 24.0).max(0.0),
        );
        self.draw_text(
            &title_clipped,
            x + 12.0,
            y_top + 8.0,
            PdfFont::HelveticaBold,
            11.0,
            ColorRgba::BLACK,
        );
        if spec.series.is_empty() {
            return;
        }

        if matches!(spec.kind, ChartKind::Pie) {
            self.draw_pie_chart(spec, x, y_top, w, h);
            return;
        }

        let (raw_min, raw_max) = spec
            .series
            .iter()
            .map(|(_, v)| if v.is_finite() { *v } else { 0.0 })
            .fold((0.0f64, 0.0f64), |(lo, hi), v| (lo.min(v), hi.max(v)));
        let min_v = raw_min.min(0.0);
        let max_v = raw_max.max(0.0);
        let span = if (max_v - min_v).abs() < f64::EPSILON {
            1.0
        } else {
            max_v - min_v
        };

        let left_pad = 38.0;
        let right_pad = 14.0;
        let cw = (w - left_pad - right_pad).max(20.0);
        let ch = (h - 54.0).max(20.0);
        let top = y_top + 30.0;

        match spec.kind {
            ChartKind::Bar => {
                self.draw_chart_grid_and_y_ticks(x, left_pad, cw, top, ch, min_v, max_v, span);
                let y_for = |v: f64| -> f32 { top + ((max_v - v) / span) as f32 * ch };
                let zero_y = y_for(0.0);
                let step = cw / spec.series.len() as f32;
                let bw = (step * 0.62).clamp(2.0, 48.0).min((step - 1.0).max(1.0));
                let plot_x = x + left_pad;
                for (i, (lbl, raw_val)) in spec.series.iter().enumerate() {
                    let val = if raw_val.is_finite() { *raw_val } else { 0.0 };
                    let vy = y_for(val);
                    let bx = plot_x + i as f32 * step + (step - bw) * 0.5;
                    let (by, bh, bar_color) = if val >= 0.0 {
                        let bh = (zero_y - vy).max(if val > 0.0 { 1.0 } else { 0.0 });
                        (vy, bh, spec.accent)
                    } else {
                        let bh = (vy - zero_y).max(1.0);
                        (zero_y, bh, ColorRgba::ACCENT_ROSE)
                    };
                    if bh > 0.0 {
                        self.fill_rect(bx, by, bw, bh, bar_color);
                    }
                    if step >= 20.0 {
                        let vtxt = format_chart_num(val);
                        let vw = estimate_text_width(&vtxt, PdfFont::Helvetica, 6.2);
                        let vx = (bx + (bw - vw) * 0.5).max(plot_x);
                        if val >= 0.0 && by - 8.0 >= top - 8.0 {
                            self.draw_text(
                                &vtxt,
                                vx,
                                by - 8.0,
                                PdfFont::Helvetica,
                                6.2,
                                ColorRgba::rgb(51, 65, 85),
                            );
                        } else if val < 0.0 && by + bh + 7.5 <= top + ch + 3.0 {
                            self.draw_text(
                                &vtxt,
                                vx,
                                by + bh + 1.0,
                                PdfFont::Helvetica,
                                6.2,
                                ColorRgba::rgb(51, 65, 85),
                            );
                        }
                    }
                    let short =
                        truncate_to_width(lbl, PdfFont::Helvetica, 6.8, (step - 2.0).max(8.0));
                    let short_w = estimate_text_width(&short, PdfFont::Helvetica, 6.8);
                    let lx = (bx + (bw - short_w) * 0.5).max(plot_x);
                    self.draw_text(
                        &short,
                        lx,
                        top + ch + 6.0,
                        PdfFont::Helvetica,
                        6.8,
                        ColorRgba::BLACK,
                    );
                }
            }
            ChartKind::HorizontalBar => {
                let lo = (w * 0.20).min(85.0);
                let hi = (w * 0.35).min(85.0);
                let label_margin = (w * 0.28).clamp(lo, hi);
                let plot_x = x + label_margin + 6.0;
                let plot_w = (w - label_margin - 6.0 - right_pad).max(20.0);
                let htop = y_top + 28.0;
                let hch = (h - 48.0).max(20.0);
                let x_for = |v: f64| -> f32 { plot_x + ((v - min_v) / span) as f32 * plot_w };
                let zero_x = x_for(0.0);

                let grid_color = ColorRgba::rgb(226, 232, 240);
                let zero_color = ColorRgba::rgb(100, 112, 128);
                let tick_color = ColorRgba::rgb(71, 85, 105);
                let mut x_ticks = vec![min_v];
                if min_v < 0.0 && max_v > 0.0 {
                    x_ticks.push(0.0);
                }
                if (max_v - min_v).abs() > 1e-9 {
                    x_ticks.push(max_v);
                }
                for tv in x_ticks {
                    let tx = x_for(tv);
                    if tv == 0.0 {
                        self.draw_line(tx, htop, tx, htop + hch, zero_color, 0.9);
                    } else {
                        self.draw_line(tx, htop, tx, htop + hch, grid_color, 0.5);
                    }
                    let tlbl = format_chart_num(tv);
                    let tw = estimate_text_width(&tlbl, PdfFont::Helvetica, 6.5);
                    self.draw_text(
                        &tlbl,
                        (tx - tw * 0.5).clamp(x + 2.0, (x + w - tw - 2.0).max(x + 2.0)),
                        htop + hch + 4.0,
                        PdfFont::Helvetica,
                        6.5,
                        tick_color,
                    );
                }

                let step = hch / spec.series.len() as f32;
                let bh = (step * 0.62).clamp(2.0, 28.0).min((step - 1.0).max(1.0));
                for (i, (lbl, raw_val)) in spec.series.iter().enumerate() {
                    let val = if raw_val.is_finite() { *raw_val } else { 0.0 };
                    let vx = x_for(val);
                    let by = htop + i as f32 * step + (step - bh) * 0.5;
                    let (bx, bw, bar_color) = if val >= 0.0 {
                        let bw = (vx - zero_x).max(if val > 0.0 { 1.0 } else { 0.0 });
                        (zero_x, bw, spec.accent)
                    } else {
                        let bw = (zero_x - vx).max(1.0);
                        (vx, bw, ColorRgba::ACCENT_ROSE)
                    };
                    let short = truncate_to_width(
                        lbl,
                        PdfFont::Helvetica,
                        7.0,
                        (label_margin - 8.0).max(8.0),
                    );
                    self.draw_text(
                        &short,
                        x + 6.0,
                        by + (bh - 7.0) * 0.5,
                        PdfFont::Helvetica,
                        7.0,
                        ColorRgba::BLACK,
                    );
                    if bw > 0.0 {
                        self.fill_rect(bx, by, bw, bh, bar_color);
                    }
                    if step >= 9.0 {
                        let vtxt = format_chart_num(val);
                        let vw = estimate_text_width(&vtxt, PdfFont::Helvetica, 6.2);
                        if val >= 0.0 && bx + bw + 3.0 + vw <= x + w - 3.0 {
                            self.draw_text(
                                &vtxt,
                                bx + bw + 3.0,
                                by + (bh - 6.2) * 0.5,
                                PdfFont::Helvetica,
                                6.2,
                                ColorRgba::rgb(51, 65, 85),
                            );
                        } else if val < 0.0 && bx - 3.0 - vw >= plot_x {
                            self.draw_text(
                                &vtxt,
                                bx - 3.0 - vw,
                                by + (bh - 6.2) * 0.5,
                                PdfFont::Helvetica,
                                6.2,
                                ColorRgba::rgb(51, 65, 85),
                            );
                        }
                    }
                }
            }
            ChartKind::Line => {
                self.draw_chart_grid_and_y_ticks(x, left_pad, cw, top, ch, min_v, max_v, span);
                let y_for = |v: f64| -> f32 { top + ((max_v - v) / span) as f32 * ch };
                let n = spec.series.len();
                let plot_x = x + left_pad;
                let step = if n > 1 { cw / (n - 1) as f32 } else { cw };
                let label_stride = ((n as f32) / (cw / 32.0).max(1.0)).ceil().max(1.0) as usize;
                let mut prev = None;
                for (i, (lbl, raw_val)) in spec.series.iter().enumerate() {
                    let val = if raw_val.is_finite() { *raw_val } else { 0.0 };
                    let px = if n > 1 {
                        plot_x + i as f32 * step
                    } else {
                        plot_x + cw * 0.5
                    };
                    let py = y_for(val);
                    if let Some((lx, ly)) = prev {
                        self.draw_line(lx, ly, px, py, spec.accent, 1.75);
                    }
                    self.fill_circle(px, py, 2.5, spec.accent);
                    if i % label_stride == 0 || i + 1 == n {
                        let max_lbl_w = if n > 1 {
                            (step * label_stride as f32 - 2.0).max(12.0)
                        } else {
                            cw
                        };
                        let short = truncate_to_width(lbl, PdfFont::Helvetica, 6.8, max_lbl_w);
                        let short_w = estimate_text_width(&short, PdfFont::Helvetica, 6.8);
                        let lx =
                            (px - short_w * 0.5).clamp(plot_x, (plot_x + cw - short_w).max(plot_x));
                        self.draw_text(
                            &short,
                            lx,
                            top + ch + 6.0,
                            PdfFont::Helvetica,
                            6.8,
                            ColorRgba::BLACK,
                        );
                    }
                    prev = Some((px, py));
                }
            }
            ChartKind::Pie => unreachable!("pie charts handled above"),
        }
    }

    /// Embeds a raw 24-bit RGB image XObject (3 bytes/pixel) and draws it at
    /// `(x, y_top, w, h)` in top-left page coordinates.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image_rgb(
        &mut self,
        x: f32,
        y_top: f32,
        w: f32,
        h: f32,
        img_w: u32,
        img_h: u32,
        rgb_bytes: &[u8],
    ) -> Result<()> {
        validate_placement_rect(w, h)?;
        let expected = validate_image_dims(img_w, img_h, 3)?;
        if rgb_bytes.len() != expected {
            return Err(VellumError::Validation(format!(
                "RGB byte length mismatch: expected {expected}, got {}",
                rgb_bytes.len()
            )));
        }
        let name = format!("Im{}", self.images.len() + 1);
        self.images.push(PdfImage {
            name: name.clone(),
            data: PdfImageData::Rgb {
                width: img_w,
                height: img_h,
                rgb: rgb_bytes.to_vec(),
                alpha: None,
            },
        });
        let px = safe_pt(x);
        let pw = safe_pt(w);
        let ph = safe_pt(h);
        let py = safe_pt(self.height_pt - safe_pt(y_top) - ph);
        let _ = writeln!(
            self.commands,
            "q {} 0 0 {} {} {} cm /{name} Do Q",
            fmt_pt(pw),
            fmt_pt(ph),
            fmt_pt(px),
            fmt_pt(py)
        );
        Ok(())
    }

    /// Embeds a raw 32-bit RGBA image XObject (4 bytes/pixel) with a separate
    /// `/SMask` soft-mask alpha stream and draws it at `(x, y_top, w, h)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image_rgba(
        &mut self,
        x: f32,
        y_top: f32,
        w: f32,
        h: f32,
        img_w: u32,
        img_h: u32,
        rgba_bytes: &[u8],
    ) -> Result<()> {
        validate_placement_rect(w, h)?;
        let expected = validate_image_dims(img_w, img_h, 4)?;
        if rgba_bytes.len() != expected {
            return Err(VellumError::Validation(format!(
                "RGBA byte length mismatch: expected {expected}, got {}",
                rgba_bytes.len()
            )));
        }
        let pixel_count = expected / 4;
        let mut rgb = Vec::with_capacity(pixel_count * 3);
        let mut alpha = Vec::with_capacity(pixel_count);
        for chunk in rgba_bytes.chunks_exact(4) {
            rgb.extend_from_slice(&chunk[..3]);
            alpha.push(chunk[3]);
        }
        let name = format!("Im{}", self.images.len() + 1);
        self.images.push(PdfImage {
            name: name.clone(),
            data: PdfImageData::Rgb {
                width: img_w,
                height: img_h,
                rgb,
                alpha: Some(alpha),
            },
        });
        let px = safe_pt(x);
        let pw = safe_pt(w);
        let ph = safe_pt(h);
        let py = safe_pt(self.height_pt - safe_pt(y_top) - ph);
        let _ = writeln!(
            self.commands,
            "q {} 0 0 {} {} {} cm /{name} Do Q",
            fmt_pt(pw),
            fmt_pt(ph),
            fmt_pt(px),
            fmt_pt(py)
        );
        Ok(())
    }

    /// Embeds a JPEG byte stream via `/DCTDecode` pass-through and draws it at
    /// `(x, y_top, w, h)` in top-left page coordinates.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image_jpeg(
        &mut self,
        x: f32,
        y_top: f32,
        w: f32,
        h: f32,
        img_w: u32,
        img_h: u32,
        jpeg_bytes: &[u8],
    ) -> Result<()> {
        validate_placement_rect(w, h)?;
        let _ = validate_image_dims(img_w, img_h, 1)?;
        if jpeg_bytes.len() < 2 || jpeg_bytes[0] != 0xFF || jpeg_bytes[1] != 0xD8 {
            return Err(VellumError::Validation(
                "Invalid JPEG stream: missing SOI marker".into(),
            ));
        }
        if jpeg_bytes.len() > MAX_IMAGE_BYTES {
            return Err(VellumError::Validation(format!(
                "JPEG byte size {} exceeds limit {MAX_IMAGE_BYTES}",
                jpeg_bytes.len()
            )));
        }
        let name = format!("Im{}", self.images.len() + 1);
        self.images.push(PdfImage {
            name: name.clone(),
            data: PdfImageData::Jpeg {
                width: img_w,
                height: img_h,
                data: jpeg_bytes.to_vec(),
            },
        });
        let px = safe_pt(x);
        let pw = safe_pt(w);
        let ph = safe_pt(h);
        let py = safe_pt(self.height_pt - safe_pt(y_top) - ph);
        let _ = writeln!(
            self.commands,
            "q {} 0 0 {} {} {} cm /{name} Do Q",
            fmt_pt(pw),
            fmt_pt(ph),
            fmt_pt(px),
            fmt_pt(py)
        );
        Ok(())
    }

    pub fn draw_header_footer(
        &mut self,
        header: &str,
        footer: &str,
        page_num: usize,
        total: usize,
    ) {
        let muted = ColorRgba::rgb(110, 118, 129);
        if !header.is_empty() {
            self.draw_text(header, 48.0, 24.0, PdfFont::Helvetica, 8.5, muted);
            self.draw_line(
                48.0,
                38.0,
                self.width_pt - 48.0,
                38.0,
                ColorRgba::rgb(220, 224, 230),
                0.5,
            );
        }
        let footer_text = if footer.is_empty() {
            format!("Page {page_num} of {total}")
        } else {
            format!("{footer}   |   Page {page_num} of {total}")
        };
        self.draw_line(
            48.0,
            self.height_pt - 36.0,
            self.width_pt - 48.0,
            self.height_pt - 36.0,
            ColorRgba::rgb(220, 224, 230),
            0.5,
        );
        self.draw_text(
            &footer_text,
            48.0,
            self.height_pt - 30.0,
            PdfFont::Helvetica,
            8.5,
            muted,
        );
    }
}

/// Complete multi-page PDF document.
#[derive(Debug, Clone)]
pub struct PdfDocument {
    pub title: String,
    pub author: String,
    pub subject: String,
    pub keywords: String,
    pub creator: String,
    pub pages: Vec<PdfPage>,
    compress_streams: bool,
    bookmarks: Vec<PdfBookmark>,
    links: Vec<(usize, PdfLink)>,
}

impl PdfDocument {
    pub fn new(title: &str) -> Self {
        Self {
            title: title.to_string(),
            author: "Vellum Suite".to_string(),
            subject: String::new(),
            keywords: String::new(),
            creator: "Vellum Suite".to_string(),
            pages: Vec::new(),
            compress_streams: false,
            bookmarks: Vec::new(),
            links: Vec::new(),
        }
    }

    /// Enables or disables `FlateDecode` compression for page content streams.
    /// Defaults to `false` so existing callers receive readable PDF streams;
    /// embedded RGB/SMask image streams are always compressed when beneficial.
    pub fn set_compress_streams(&mut self, compress: bool) {
        self.compress_streams = compress;
    }

    /// Adds a PDF outline/bookmark pointing to `page_index` at top-left offset `y`.
    pub fn add_bookmark(&mut self, title: &str, page_index: usize, y: f32) {
        self.bookmarks.push(PdfBookmark {
            title: title.to_string(),
            page_index,
            y_top: safe_pt(y).max(0.0),
        });
    }

    /// Adds a clickable link annotation to `page_index` at `(x, y, w, h)` in
    /// top-left page coordinates. Allows `https://`, `http://`, `mailto:`, and
    /// internal `#page=N` targets; rejects disallowed schemes and control chars.
    pub fn add_link(
        &mut self,
        page_index: usize,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        uri: &str,
    ) -> Result<()> {
        validate_placement_rect(w, h)?;
        let target = sanitize_link_target(uri)?;
        self.links.push((
            page_index,
            PdfLink {
                x: safe_pt(x),
                y_top: safe_pt(y),
                w: safe_pt(w),
                h: safe_pt(h),
                target,
            },
        ));
        Ok(())
    }

    pub fn set_subject(&mut self, subject: impl Into<String>) {
        self.subject = subject.into();
    }

    pub fn set_keywords(&mut self, keywords: impl Into<String>) {
        self.keywords = keywords.into();
    }

    pub fn set_creator(&mut self, creator: impl Into<String>) {
        self.creator = creator.into();
    }

    pub fn add_page(&mut self, page: PdfPage) {
        self.pages.push(page);
    }

    /// Automatically paginates a large table across multiple pages with repeating headers.
    #[allow(clippy::too_many_arguments)]
    pub fn add_paginated_table(
        &mut self,
        heading: &str,
        col_widths: &[f32],
        headers: &[String],
        rows: &[Vec<String>],
        page_w: f32,
        page_h: f32,
        font_size: f32,
    ) {
        let (pw, ph) = sanitize_page_dims(page_w, page_h);
        let fs = if font_size.is_finite() && font_size > 0.0 {
            font_size
        } else {
            9.0
        };
        let row_h = (fs + 10.0).max(1.0);
        let usable_h = (ph - 150.0).max(row_h * 2.0);
        let total_rows_fit = (usable_h / row_h).floor().max(2.0) as usize;
        let rows_per_page = (total_rows_fit - 1).max(1);
        let chunks: Vec<&[Vec<String>]> = if rows.is_empty() {
            vec![&[]]
        } else {
            rows.chunks(rows_per_page).collect()
        };
        let header_title = if self.title.trim().is_empty() {
            "Vellum Document".to_string()
        } else {
            self.title.clone()
        };
        let total = chunks.len();
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let mut page = PdfPage::new(pw, ph);
            page.draw_text(
                heading,
                48.0,
                44.0,
                PdfFont::HelveticaBold,
                14.0,
                ColorRgba::ACCENT_TEAL,
            );
            let mut tbl = Vec::with_capacity(chunk.len() + 1);
            tbl.push(headers.to_vec());
            tbl.extend(chunk.iter().cloned());
            page.draw_table(48.0, 72.0, col_widths, &tbl, true, fs);
            page.draw_header_footer(&header_title, heading, idx + 1, total);
            self.add_page(page);
        }
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if self.pages.is_empty() {
            return Err(VellumError::Validation(
                "PDF must have at least one page".into(),
            ));
        }

        let mut objects: Vec<Vec<u8>> = Vec::new();
        // Reserve 1: Catalog, 2: Pages
        objects.push(Vec::new());
        objects.push(Vec::new());

        let mut info = format!(
            "<< /Title ({}) /Author ({}) /Producer (Vellum Suite Pure-Rust PDF 1.4)",
            escape_pdf_string(&self.title),
            escape_pdf_string(&self.author)
        );
        if !self.subject.is_empty() {
            let _ = write!(info, " /Subject ({})", escape_pdf_string(&self.subject));
        }
        if !self.keywords.is_empty() {
            let _ = write!(info, " /Keywords ({})", escape_pdf_string(&self.keywords));
        }
        if !self.creator.is_empty() {
            let _ = write!(info, " /Creator ({})", escape_pdf_string(&self.creator));
        }
        info.push_str(" >>");
        objects.push(info.into_bytes());

        let mut font_refs = String::new();
        for (i, font) in PdfFont::all().iter().enumerate() {
            let obj_num = 4 + i;
            objects.push(
                format!(
                    "<< /Type /Font /Subtype /Type1 /BaseFont /{} /Encoding /WinAnsiEncoding >>",
                    font.base_font()
                )
                .into_bytes(),
            );
            let _ = write!(font_refs, "/{} {obj_num} 0 R ", font.resource_name());
        }

        // Pre-allocate page object numbers so internal `#page=N` links can reference them.
        let mut page_obj_nums = Vec::with_capacity(self.pages.len());
        for _ in &self.pages {
            objects.push(Vec::new());
            page_obj_nums.push(objects.len());
        }

        for (page_idx, page) in self.pages.iter().enumerate() {
            let content_obj_num = objects.len() + 1;
            objects.push(build_stream_object(
                page.commands.as_bytes(),
                "",
                self.compress_streams,
            ));

            let mut xobject_refs = String::new();
            for img in &page.images {
                match &img.data {
                    PdfImageData::Rgb {
                        width,
                        height,
                        rgb,
                        alpha,
                    } => {
                        let smask_entry = if let Some(alpha_bytes) = alpha {
                            let smask_obj_num = objects.len() + 1;
                            let smask_dict = format!(
                                "/Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceGray /BitsPerComponent 8"
                            );
                            objects.push(build_stream_object(alpha_bytes, &smask_dict, true));
                            format!(" /SMask {smask_obj_num} 0 R")
                        } else {
                            String::new()
                        };
                        let img_obj_num = objects.len() + 1;
                        let img_dict = format!(
                            "/Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8{smask_entry}"
                        );
                        objects.push(build_stream_object(rgb, &img_dict, true));
                        let _ = write!(xobject_refs, "/{} {img_obj_num} 0 R ", img.name);
                    }
                    PdfImageData::Jpeg {
                        width,
                        height,
                        data,
                    } => {
                        let img_obj_num = objects.len() + 1;
                        let img_dict = format!(
                            "/Filter /DCTDecode /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8"
                        );
                        objects.push(build_stream_object(data, &img_dict, false));
                        let _ = write!(xobject_refs, "/{} {img_obj_num} 0 R ", img.name);
                    }
                }
            }

            let (pw, ph) = sanitize_page_dims(page.width_pt, page.height_pt);
            let mut annot_refs = String::new();
            for (link_page_idx, link) in &self.links {
                if *link_page_idx != page_idx {
                    continue;
                }
                let x0 = safe_pt(link.x);
                let x1 = safe_pt(x0 + safe_pt(link.w));
                let y1 = safe_pt(ph - safe_pt(link.y_top));
                let y0 = safe_pt(y1 - safe_pt(link.h));
                let rect = format!(
                    "[{} {} {} {}]",
                    fmt_pt(x0),
                    fmt_pt(y0),
                    fmt_pt(x1),
                    fmt_pt(y1)
                );
                let annot_dict = match &link.target {
                    LinkTarget::Uri(uri) => {
                        let escaped = escape_pdf_string(uri);
                        format!(
                            "<< /Type /Annot /Subtype /Link /Rect {rect} /Border [0 0 0] /A << /S /URI /URI ({escaped}) >> >>"
                        )
                    }
                    LinkTarget::InternalPage(target_page_num) => {
                        if let Some(&target_obj_num) = target_page_num
                            .checked_sub(1)
                            .and_then(|i| page_obj_nums.get(i))
                        {
                            format!(
                                "<< /Type /Annot /Subtype /Link /Rect {rect} /Border [0 0 0] /Dest [{target_obj_num} 0 R /Fit] >>"
                            )
                        } else {
                            continue;
                        }
                    }
                };
                objects.push(annot_dict.into_bytes());
                let annot_obj_num = objects.len();
                let _ = write!(annot_refs, "{annot_obj_num} 0 R ");
            }

            let boxes = if page.bleed_pt > 0.0 {
                let b = safe_pt(page.bleed_pt).min(pw * 0.49).min(ph * 0.49);
                format!(
                    "/MediaBox [0 0 {} {}] /BleedBox [0 0 {} {}] /TrimBox [{} {} {} {}]",
                    fmt_pt(pw),
                    fmt_pt(ph),
                    fmt_pt(pw),
                    fmt_pt(ph),
                    fmt_pt(b),
                    fmt_pt(b),
                    fmt_pt(pw - b),
                    fmt_pt(ph - b)
                )
            } else {
                format!("/MediaBox [0 0 {} {}]", fmt_pt(pw), fmt_pt(ph))
            };
            let xobj_entry = if xobject_refs.is_empty() {
                String::new()
            } else {
                format!(" /XObject << {xobject_refs}>>")
            };
            let annots_entry = if annot_refs.is_empty() {
                String::new()
            } else {
                format!(" /Annots [{}]", annot_refs.trim_end())
            };
            let page_obj_num = page_obj_nums[page_idx];
            objects[page_obj_num - 1] = format!(
                "<< /Type /Page /Parent 2 0 R {boxes} /Resources << /Font << {font_refs}>>{xobj_entry} >>{annots_entry} /Contents {content_obj_num} 0 R >>"
            )
            .into_bytes();
        }

        let valid_bookmarks: Vec<&PdfBookmark> = self
            .bookmarks
            .iter()
            .filter(|bm| bm.page_index < self.pages.len())
            .collect();
        let outlines_entry = if valid_bookmarks.is_empty() {
            String::new()
        } else {
            objects.push(Vec::new());
            let outlines_obj_num = objects.len();
            let mut bm_obj_nums = Vec::with_capacity(valid_bookmarks.len());
            for _ in &valid_bookmarks {
                objects.push(Vec::new());
                bm_obj_nums.push(objects.len());
            }
            for (i, bm) in valid_bookmarks.iter().enumerate() {
                let target_page_obj = page_obj_nums[bm.page_index];
                let (_, ph) = sanitize_page_dims(
                    self.pages[bm.page_index].width_pt,
                    self.pages[bm.page_index].height_pt,
                );
                let pdf_y = safe_pt(ph - safe_pt(bm.y_top)).clamp(0.0, ph);
                let prev_entry = if i > 0 {
                    format!(" /Prev {} 0 R", bm_obj_nums[i - 1])
                } else {
                    String::new()
                };
                let next_entry = if i + 1 < bm_obj_nums.len() {
                    format!(" /Next {} 0 R", bm_obj_nums[i + 1])
                } else {
                    String::new()
                };
                objects[bm_obj_nums[i] - 1] = format!(
                    "<< /Title ({}) /Parent {outlines_obj_num} 0 R /Dest [{target_page_obj} 0 R /XYZ null {} null]{prev_entry}{next_entry} >>",
                    escape_pdf_string(&bm.title),
                    fmt_pt(pdf_y)
                )
                .into_bytes();
            }
            objects[outlines_obj_num - 1] = format!(
                "<< /Type /Outlines /First {} 0 R /Last {} 0 R /Count {} >>",
                bm_obj_nums[0],
                bm_obj_nums[bm_obj_nums.len() - 1],
                bm_obj_nums.len()
            )
            .into_bytes();
            format!(" /Outlines {outlines_obj_num} 0 R")
        };

        let kids = page_obj_nums
            .iter()
            .map(|n| format!("{n} 0 R"))
            .collect::<Vec<_>>()
            .join(" ");
        objects[0] = format!("<< /Type /Catalog /Pages 2 0 R{outlines_entry} >>").into_bytes();
        objects[1] = format!(
            "<< /Type /Pages /Kids [{kids}] /Count {} >>",
            page_obj_nums.len()
        )
        .into_bytes();

        let mut pdf = Vec::with_capacity(4096);
        pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
        let mut offsets = Vec::with_capacity(objects.len());
        for (idx, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            let header = format!("{} 0 obj\n", idx + 1);
            pdf.extend_from_slice(header.as_bytes());
            pdf.extend_from_slice(body);
            pdf.extend_from_slice(b"\nendobj\n");
        }

        let xref_offset = pdf.len();
        let xref_header = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
        pdf.extend_from_slice(xref_header.as_bytes());
        for off in offsets {
            let line = format!("{off:010} 00000 n \n");
            pdf.extend_from_slice(line.as_bytes());
        }
        let trailer = format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        );
        pdf.extend_from_slice(trailer.as_bytes());
        Ok(pdf)
    }

    /// Atomically writes the PDF document via a unique sibling temp file,
    /// `sync_all()`, and rename, cleaning up the temp file on any error.
    pub fn save(&self, path: &Path) -> Result<()> {
        let bytes = self.to_bytes()?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("output.pdf");
        let tmp_path = parent.join(format!(
            ".{file_name}.tmp.{}.{}",
            std::process::id(),
            vellum_core::next_id()
        ));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let write_result = (|| -> std::io::Result<()> {
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp_path, path)?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        Ok(())
    }
}

fn unicode_to_winansi(c: char) -> Option<u8> {
    let code = c as u32;
    if (0x20..=0x7E).contains(&code) || (0xA0..=0xFF).contains(&code) {
        return Some(code as u8);
    }
    match c {
        '€' => Some(0x80),
        '‚' => Some(0x82),
        'ƒ' => Some(0x83),
        '„' => Some(0x84),
        '…' => Some(0x85),
        '†' => Some(0x86),
        '‡' => Some(0x87),
        'ˆ' => Some(0x88),
        '‰' => Some(0x89),
        'Š' => Some(0x8A),
        '‹' => Some(0x8B),
        'Œ' => Some(0x8C),
        'Ž' => Some(0x8E),
        '‘' => Some(0x91),
        '’' => Some(0x92),
        '“' => Some(0x93),
        '”' => Some(0x94),
        '•' => Some(0x95),
        '–' => Some(0x96),
        '—' => Some(0x97),
        '˜' => Some(0x98),
        '™' => Some(0x99),
        'š' => Some(0x9A),
        '›' => Some(0x9B),
        'œ' => Some(0x9C),
        'ž' => Some(0x9E),
        'Ÿ' => Some(0x9F),
        _ => None,
    }
}

fn escape_pdf_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\\' => out.push_str("\\\\"),
            '\r' | '\n' | '\t' => out.push(' '),
            ' '..='~' => out.push(c),
            other => match unicode_to_winansi(other) {
                Some(byte) => {
                    let _ = write!(out, "\\{byte:03o}");
                }
                None => out.push('?'),
            },
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_vector_shapes_charts_and_multipage_table() {
        let mut doc = PdfDocument::new("Rich Report");
        let mut p = PdfPage::new(612.0, 792.0);
        p.fill_rounded_rect(48.0, 48.0, 200.0, 40.0, 8.0, ColorRgba::ACCENT_TEAL);
        p.fill_rect_cmyk(260.0, 48.0, 120.0, 40.0, ColorRgba::ACCENT_AMBER);
        p.draw_arrow(48.0, 110.0, 248.0, 110.0, ColorRgba::BLACK, 1.5);
        p.draw_dashed_line(48.0, 130.0, 380.0, 130.0, ColorRgba::ACCENT_SLATE, 1.0, 4.0);
        p.draw_crop_marks(18.0);
        p.draw_chart(
            &ChartSpec {
                title: "Quarterly".into(),
                kind: ChartKind::Bar,
                series: vec![("Q1".into(), 10.0), ("Q2".into(), 25.0)],
                accent: ColorRgba::ACCENT_BLUE,
            },
            48.0,
            160.0,
            320.0,
            150.0,
        );
        doc.add_page(p);

        let rows: Vec<Vec<String>> = (0..60)
            .map(|i| vec![format!("Row {i}"), format!("{i}")])
            .collect();
        doc.add_paginated_table(
            "Data Dump",
            &[200.0, 120.0],
            &["Name".into(), "Val".into()],
            &rows,
            612.0,
            792.0,
            9.0,
        );
        assert!(doc.pages.len() >= 2);
        let bytes = doc.to_bytes().unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4\n"));
        assert!(bytes.ends_with(b"%%EOF\n"));
    }

    #[test]
    fn pie_chart_emits_polygon_wedges_and_handles_non_positive() {
        let mut p = PdfPage::new(612.0, 792.0);
        let series: Vec<(String, f64)> = (1..=12)
            .map(|i| (format!("Slice {i}"), i as f64 * 5.0))
            .collect();
        p.draw_chart(
            &ChartSpec {
                title: "Share".into(),
                kind: ChartKind::Pie,
                series,
                accent: ColorRgba::ACCENT_BLUE,
            },
            40.0,
            40.0,
            320.0,
            120.0,
        );
        assert!(p.commands.contains(" h f\n"));
        assert!(p.commands.contains("1.000 1.000 1.000 RG 0.80 w"));
        assert!(p.commands.contains("%\\)) Tj"));
        assert!(p.commands.contains("more) Tj"));

        let mut bar = PdfPage::new(612.0, 792.0);
        bar.draw_chart(
            &ChartSpec {
                title: "Share".into(),
                kind: ChartKind::Bar,
                series: vec![("A".into(), 10.0), ("B".into(), 20.0)],
                accent: ColorRgba::ACCENT_BLUE,
            },
            40.0,
            40.0,
            320.0,
            120.0,
        );
        assert!(!bar.commands.contains(" h f\n"));

        let mut empty = PdfPage::new(612.0, 792.0);
        empty.draw_chart(
            &ChartSpec {
                title: "Empty".into(),
                kind: ChartKind::Pie,
                series: vec![("Zero".into(), 0.0), ("Neg".into(), -5.0)],
                accent: ColorRgba::ACCENT_BLUE,
            },
            40.0,
            40.0,
            260.0,
            140.0,
        );
        assert!(empty.commands.contains("(No positive data) Tj"));
    }

    #[test]
    fn negative_values_render_around_zero_baseline_in_bar_hbar_and_line() {
        let spec_bar = ChartSpec {
            title: "Profit".into(),
            kind: ChartKind::Bar,
            series: vec![
                ("Q1".into(), -20.0),
                ("Q2".into(), 0.0),
                ("Q3".into(), 40.0),
            ],
            accent: ColorRgba::ACCENT_TEAL,
        };
        let mut p = PdfPage::new(612.0, 792.0);
        p.draw_chart(&spec_bar, 40.0, 40.0, 300.0, 160.0);
        assert!(p.commands.contains("(-20) Tj"));
        assert!(p.commands.contains("(0) Tj"));
        assert!(p.commands.contains("(40) Tj"));
        // Negative bar uses rose color and sits below the zero baseline (smaller PDF y).
        let rose_prefix = format!(
            "{:.3} {:.3} {:.3} rg ",
            ColorRgba::ACCENT_ROSE.to_pdf_rgb().0,
            ColorRgba::ACCENT_ROSE.to_pdf_rgb().1,
            ColorRgba::ACCENT_ROSE.to_pdf_rgb().2
        );
        let teal_prefix = format!(
            "{:.3} {:.3} {:.3} rg ",
            ColorRgba::ACCENT_TEAL.to_pdf_rgb().0,
            ColorRgba::ACCENT_TEAL.to_pdf_rgb().1,
            ColorRgba::ACCENT_TEAL.to_pdf_rgb().2
        );
        let parse_rect_y = |prefix: &str| -> f32 {
            let line = p
                .commands
                .lines()
                .find(|l| l.starts_with(prefix) && l.ends_with(" re f"))
                .expect("expected bar rect");
            let nums: Vec<f32> = line[prefix.len()..line.len() - 5]
                .split_whitespace()
                .map(|t| t.parse::<f32>().unwrap())
                .collect();
            nums[1]
        };
        assert!(parse_rect_y(&rose_prefix) < parse_rect_y(&teal_prefix));

        let mut hbar = PdfPage::new(612.0, 792.0);
        hbar.draw_chart(
            &ChartSpec {
                kind: ChartKind::HorizontalBar,
                ..spec_bar.clone()
            },
            20.0,
            40.0,
            140.0,
            140.0,
        );
        assert!(hbar.commands.contains("(-20) Tj"));
        assert!(hbar.commands.contains("(40) Tj"));

        let mut line_page = PdfPage::new(612.0, 792.0);
        line_page.draw_chart(
            &ChartSpec {
                kind: ChartKind::Line,
                ..spec_bar
            },
            40.0,
            40.0,
            300.0,
            160.0,
        );
        assert!(line_page.commands.contains("(-20) Tj"));
        assert!(line_page.commands.contains("(0) Tj"));
        assert!(line_page.commands.contains("(40) Tj"));
    }

    #[test]
    fn winansi_encoding_and_all_standard_fonts() {
        let mut doc = PdfDocument::new("Café €100 — “Quote”");
        let mut p = PdfPage::new(612.0, 792.0);
        p.draw_text(
            "Price: €99 — “café” ™",
            48.0,
            48.0,
            PdfFont::HelveticaBoldOblique,
            12.0,
            ColorRgba::BLACK,
        );
        p.draw_text(
            "日本語😀",
            48.0,
            72.0,
            PdfFont::TimesItalic,
            10.0,
            ColorRgba::BLACK,
        );
        doc.add_page(p);

        let bytes = doc.to_bytes().unwrap();
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.contains("/Encoding /WinAnsiEncoding"));
        for base in [
            "/Helvetica-BoldOblique",
            "/Times-Italic",
            "/Times-BoldItalic",
            "/Courier-Bold",
            "/Courier-Oblique",
        ] {
            assert!(pdf.contains(base), "missing font {base}");
        }
        let escaped = escape_pdf_string("€é—“”");
        assert_eq!(escaped, "\\200\\351\\227\\223\\224");
        assert_eq!(escape_pdf_string("日本語😀"), "????");
    }

    #[test]
    fn proportional_metrics_and_smart_wrapping() {
        let narrow = estimate_text_width("iiii", PdfFont::Helvetica, 10.0);
        let wide = estimate_text_width("WWWW", PdfFont::Helvetica, 10.0);
        assert!(narrow < wide);

        let mono_i = estimate_text_width("iiii", PdfFont::Courier, 10.0);
        let mono_w = estimate_text_width("WWWW", PdfFont::Courier, 10.0);
        assert!((mono_i - mono_w).abs() < 0.001);

        let mut p = PdfPage::new(612.0, 792.0);
        let end_y = p.draw_wrapped_text(
            "  Indented\n\nSupercalifragilisticexpialidocious",
            48.0,
            48.0,
            60.0,
            PdfFont::Helvetica,
            10.0,
            1.2,
            ColorRgba::BLACK,
        );
        assert!(end_y > 48.0 + 12.0 * 4.0);
        assert!(p.commands.contains("(  Indented) Tj"));
        let tj_count = p.commands.matches(") Tj ET").count();
        assert!(
            tj_count >= 3,
            "expected long word to wrap, got {tj_count} lines"
        );
    }

    #[test]
    fn paginated_table_uses_document_title_and_validates_font_size() {
        let mut doc = PdfDocument::new("Quarterly Financial Plan");
        let rows: Vec<Vec<String>> = (0..80)
            .map(|i| vec![format!("Item {i}"), format!("{i}")])
            .collect();
        doc.add_paginated_table(
            "Ledger",
            &[200.0, 120.0],
            &["Item".into(), "Amount".into()],
            &rows,
            612.0,
            792.0,
            0.0,
        );
        assert!(doc.pages.len() >= 2);
        let bytes = doc.to_bytes().unwrap();
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.contains("(Quarterly Financial Plan) Tj"));
        assert!(!pdf.contains("(Vellum Suite) Tj"));

        let mut untitled = PdfDocument::new("   ");
        untitled.add_paginated_table(
            "Summary",
            &[150.0],
            &["Col".into()],
            &[],
            612.0,
            792.0,
            f32::NAN,
        );
        let ubytes = untitled.to_bytes().unwrap();
        let updf = String::from_utf8_lossy(&ubytes);
        assert!(updf.contains("(Vellum Document) Tj"));
    }

    #[test]
    fn draw_table_truncates_wide_cells_and_stops_at_bottom_margin() {
        let mut p = PdfPage::new(612.0, 160.0);
        let rows: Vec<Vec<String>> = (0..20)
            .map(|i| {
                vec![format!(
                    "Row {i} with an extremely long cell description that overflows"
                )]
            })
            .collect();
        let end_y = p.draw_table(48.0, 20.0, &[100.0], &rows, true, 10.0);
        assert!(p.commands.contains("...) Tj"));
        assert!(160.0 - end_y >= TABLE_BOTTOM_MARGIN_PT);
        for line in p.commands.lines() {
            if line.ends_with(" re f") || line.ends_with(" re S") {
                let parts: Vec<&str> = line.split_whitespace().collect();
                let rect_idx = parts.iter().position(|t| *t == "re").unwrap();
                let pdf_y: f32 = parts[rect_idx - 3].parse().unwrap();
                assert!(
                    pdf_y >= TABLE_BOTTOM_MARGIN_PT,
                    "row crossed bottom margin: {pdf_y}"
                );
            }
        }
    }

    #[test]
    fn page_validation_and_non_finite_sanitization() {
        let mut p = PdfPage::new(f32::NAN, -10.0);
        assert_eq!(p.width_pt, LETTER_WIDTH_PT);
        assert_eq!(p.height_pt, LETTER_HEIGHT_PT);
        p.draw_text(
            "Safe",
            f32::NAN,
            f32::INFINITY,
            PdfFont::Helvetica,
            f32::NAN,
            ColorRgba::BLACK,
        );
        p.fill_rect(
            f32::NEG_INFINITY,
            10.0,
            f32::NAN,
            20.0,
            ColorRgba::ACCENT_BLUE,
        );
        p.stroke_rect(
            10.0,
            f32::NAN,
            20.0,
            f32::INFINITY,
            ColorRgba::BLACK,
            f32::NAN,
        );
        p.fill_circle(f32::NAN, f32::INFINITY, f32::NAN, ColorRgba::ACCENT_TEAL);
        p.draw_line(
            f32::NAN,
            0.0,
            10.0,
            f32::INFINITY,
            ColorRgba::BLACK,
            f32::INFINITY,
        );
        assert!(!p.commands.contains("NaN"));
        assert!(!p.commands.contains("inf"));
    }

    #[test]
    fn bleed_box_trim_box_and_vector_helpers() {
        let mut doc = PdfDocument::new("Print Ready");
        let mut p = PdfPage::new(612.0, 792.0);
        p.set_bleed_pt(9.0);
        p.stroke_rounded_rect(48.0, 48.0, 100.0, 40.0, 6.0, ColorRgba::BLACK, 1.0);
        p.stroke_circle(200.0, 70.0, 18.0, ColorRgba::ACCENT_BLUE, 1.2);
        p.fill_ellipse(260.0, 70.0, 28.0, 14.0, ColorRgba::ACCENT_AMBER);
        p.stroke_ellipse(260.0, 70.0, 28.0, 14.0, ColorRgba::BLACK, 0.8);
        p.fill_polygon(
            &[(320.0, 50.0), (350.0, 90.0), (290.0, 90.0)],
            ColorRgba::ACCENT_PLUM,
        );
        p.stroke_polygon(
            &[(320.0, 50.0), (350.0, 90.0), (290.0, 90.0)],
            ColorRgba::BLACK,
            1.0,
        );
        assert!(p.commands.contains(" h S\n"));
        assert!(p.commands.contains(" h f\n"));
        doc.add_page(p);

        let bytes = doc.to_bytes().unwrap();
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.contains("/MediaBox [0 0 612.00 792.00]"));
        assert!(pdf.contains("/BleedBox [0 0 612.00 792.00]"));
        assert!(pdf.contains("/TrimBox [9.00 9.00 603.00 783.00]"));
    }

    #[test]
    fn metadata_and_atomic_save() {
        let mut doc = PdfDocument::new("Meta Report");
        doc.set_subject("Annual Metrics");
        doc.set_keywords("rust, pdf, vellum");
        doc.set_creator("Vellum Studio");
        doc.add_page(PdfPage::new(612.0, 792.0));

        let bytes = doc.to_bytes().unwrap();
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.contains("/Subject (Annual Metrics)"));
        assert!(pdf.contains("/Keywords (rust, pdf, vellum)"));
        assert!(pdf.contains("/Creator (Vellum Studio)"));

        let dir = std::env::temp_dir().join(format!(
            "vellum_pdf_test_{}_{}",
            std::process::id(),
            vellum_core::next_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("out.pdf");
        doc.save(&target).unwrap();
        doc.save(&target).unwrap();
        let saved = std::fs::read(&target).unwrap();
        assert!(saved.starts_with(b"%PDF-1.4\n"));
        assert!(saved.ends_with(b"%%EOF\n"));
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(
            entries.len(),
            1,
            "unexpected leftover temp files: {entries:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flate_decode_compresses_content_streams_and_matches_length() {
        use std::io::Read as _;

        let sample = "Vellum PDF FlateDecode stream compression test line. ".repeat(40);
        let compressed = compress_flate(sample.as_bytes()).unwrap();
        assert!(compressed.len() < sample.len());
        let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
        let mut roundtrip = String::new();
        decoder.read_to_string(&mut roundtrip).unwrap();
        assert_eq!(roundtrip, sample);

        let mut doc = PdfDocument::new("Compressed");
        doc.set_compress_streams(true);
        let mut p = PdfPage::new(612.0, 792.0);
        for i in 0..30 {
            p.draw_text(
                "Repeated compressible content line",
                48.0,
                48.0 + i as f32 * 14.0,
                PdfFont::Helvetica,
                10.0,
                ColorRgba::BLACK,
            );
        }
        let raw_len = p.commands.len();
        doc.add_page(p);

        let bytes = doc.to_bytes().unwrap();
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.contains("/Filter /FlateDecode"));
        assert!(bytes.len() < raw_len + 2048);

        let marker = b"/Filter /FlateDecode >>\nstream\n";
        let pos = bytes
            .windows(marker.len())
            .position(|w| w == marker)
            .expect("expected FlateDecode stream");
        let stream_start = pos + marker.len();
        let end_pos = bytes[stream_start..]
            .windows(b"\nendstream".len())
            .position(|w| w == b"\nendstream")
            .expect("expected endstream");
        let stream_slice = &bytes[stream_start..stream_start + end_pos];
        let mut dec = flate2::read::ZlibDecoder::new(stream_slice);
        let mut decoded = String::new();
        dec.read_to_string(&mut decoded).unwrap();
        assert!(decoded.contains("(Repeated compressible content line) Tj"));
    }

    #[test]
    fn image_xobjects_rgb_rgba_jpeg_and_dimension_guards() {
        let mut p = PdfPage::new(612.0, 792.0);
        // 2x2 RGB image
        let rgb = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0];
        p.draw_image_rgb(48.0, 48.0, 100.0, 80.0, 2, 2, &rgb)
            .unwrap();
        // 2x2 RGBA image (emits /SMask)
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 64, 255, 255, 0, 0,
        ];
        p.draw_image_rgba(180.0, 48.0, 100.0, 80.0, 2, 2, &rgba)
            .unwrap();
        // Minimal fake JPEG header pass-through
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0xFF, 0xD9];
        p.draw_image_jpeg(312.0, 48.0, 80.0, 60.0, 16, 16, &jpeg)
            .unwrap();

        // Guards reject invalid dimensions, byte lengths, placement rects, and bad JPEG magic
        assert!(p.draw_image_rgb(0.0, 0.0, 10.0, 10.0, 0, 2, &[]).is_err());
        assert!(
            p.draw_image_rgb(0.0, 0.0, 10.0, 10.0, MAX_IMAGE_DIM + 1, 1, &[])
                .is_err()
        );
        assert!(
            p.draw_image_rgb(0.0, 0.0, 10.0, 10.0, 2, 2, &[0; 3])
                .is_err()
        );
        assert!(
            p.draw_image_rgba(0.0, 0.0, 10.0, 10.0, 2, 2, &[0; 4])
                .is_err()
        );
        assert!(
            p.draw_image_rgb(0.0, 0.0, f32::NAN, 10.0, 2, 2, &rgb)
                .is_err()
        );
        assert!(
            p.draw_image_jpeg(0.0, 0.0, 10.0, 10.0, 2, 2, &[0x00, 0x00, 0x00])
                .is_err()
        );

        let mut doc = PdfDocument::new("Images");
        doc.add_page(p);
        let bytes = doc.to_bytes().unwrap();
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.contains("/XObject << /Im1 "));
        assert!(pdf.contains("/Im2 "));
        assert!(pdf.contains("/Im3 "));
        assert!(pdf.contains("/Subtype /Image"));
        assert!(pdf.contains("/ColorSpace /DeviceRGB"));
        assert!(pdf.contains("/ColorSpace /DeviceGray"));
        assert!(pdf.contains("/SMask "));
        assert!(pdf.contains("/Filter /DCTDecode"));
        assert!(pdf.contains("/Im1 Do Q"));
        assert!(pdf.contains("/Im2 Do Q"));
        assert!(pdf.contains("/Im3 Do Q"));
    }

    #[test]
    fn bookmarks_outlines_tree_and_bounds_handling() {
        let mut doc = PdfDocument::new("Bookmarked");
        doc.add_page(PdfPage::new(612.0, 792.0));
        doc.add_page(PdfPage::new(612.0, 792.0));
        doc.add_bookmark("Chapter 1", 0, 48.0);
        doc.add_bookmark("Chapter 2 (Details)", 1, 120.0);
        doc.add_bookmark("Appendix", 1, 400.0);
        // Out-of-range page index should be ignored safely
        doc.add_bookmark("Ignored", 99, 0.0);

        let bytes = doc.to_bytes().unwrap();
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.contains("/Outlines "));
        assert!(pdf.contains("/Type /Outlines"));
        assert!(pdf.contains("/Count 3"));
        assert!(pdf.contains("/Title (Chapter 1)"));
        assert!(pdf.contains("/Title (Chapter 2 \\(Details\\))"));
        assert!(pdf.contains("/Title (Appendix)"));
        assert!(pdf.contains("/Prev "));
        assert!(pdf.contains("/Next "));
        assert!(!pdf.contains("/Title (Ignored)"));
    }

    #[test]
    fn link_annotations_and_uri_sanitization() {
        let mut doc = PdfDocument::new("Links");
        doc.add_page(PdfPage::new(612.0, 792.0));
        doc.add_page(PdfPage::new(612.0, 792.0));

        doc.add_link(0, 48.0, 48.0, 140.0, 18.0, "https://example.com/a(b)")
            .unwrap();
        doc.add_link(0, 48.0, 72.0, 140.0, 18.0, "http://rust-lang.org")
            .unwrap();
        doc.add_link(0, 48.0, 96.0, 140.0, 18.0, "mailto:hi@example.com")
            .unwrap();
        doc.add_link(0, 48.0, 120.0, 140.0, 18.0, "#page=2")
            .unwrap();

        // Rejected URIs
        assert!(
            doc.add_link(0, 0.0, 0.0, 10.0, 10.0, "javascript:alert(1)")
                .is_err()
        );
        assert!(
            doc.add_link(0, 0.0, 0.0, 10.0, 10.0, "JavaScript:void(0)")
                .is_err()
        );
        assert!(
            doc.add_link(0, 0.0, 0.0, 10.0, 10.0, "data:text/html,<script>")
                .is_err()
        );
        assert!(
            doc.add_link(0, 0.0, 0.0, 10.0, 10.0, "https://example.com/\r\nInject")
                .is_err()
        );
        assert!(
            doc.add_link(0, 0.0, 0.0, 10.0, 10.0, "https://example.com/\x00null")
                .is_err()
        );
        assert!(doc.add_link(0, 0.0, 0.0, 10.0, 10.0, "#page=0").is_err());
        assert!(doc.add_link(0, 0.0, 0.0, 10.0, 10.0, "ftp://x").is_err());
        assert!(doc.add_link(0, 0.0, 0.0, 0.0, 10.0, "https://x").is_err());

        let bytes = doc.to_bytes().unwrap();
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.contains("/Annots ["));
        assert!(pdf.contains("/Subtype /Link"));
        assert!(pdf.contains("/URI (https://example.com/a\\(b\\))"));
        assert!(pdf.contains("/URI (http://rust-lang.org)"));
        assert!(pdf.contains("/URI (mailto:hi@example.com)"));
        assert!(pdf.contains("/Dest ["));
        assert!(!pdf.contains("javascript:"));
    }

    #[test]
    fn panic_resistance_empty_page_huge_coords_and_extreme_unicode() {
        let mut doc = PdfDocument::new("🔥🚀\u{0000}Title\u{202E}");
        let mut empty = PdfPage::new(612.0, 792.0);
        empty.draw_text(
            "漢字 العربية 😀👨‍👩‍👧‍👦 \u{0007}\u{001B}",
            1e30,
            -1e30,
            PdfFont::Helvetica,
            1e20,
            ColorRgba::BLACK,
        );
        empty.fill_rect(-1e25, 1e25, 1e25, 1e25, ColorRgba::ACCENT_BLUE);
        empty.draw_wrapped_text(
            "😀".repeat(200).as_str(),
            1e10,
            -1e10,
            0.0,
            PdfFont::TimesRoman,
            10.0,
            1.2,
            ColorRgba::BLACK,
        );
        doc.add_page(empty);
        doc.add_page(PdfPage::new(612.0, 792.0));
        doc.add_bookmark("🚀🔥 Section", 0, 1e20);

        let bytes = doc.to_bytes().unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4\n"));
        assert!(bytes.ends_with(b"%%EOF\n"));
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(!pdf.contains("NaN"));
        assert!(!pdf.contains("inf"));
    }
}
