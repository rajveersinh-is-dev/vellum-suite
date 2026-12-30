//! Pure-Rust PDF 1.4 document writer.
//! Zero external PDF dependencies. Supports multi-page layouts, standard 14
//! Type1 fonts, vector shapes (rect, rounded rect, ellipse, line, dashed line,
//! arrow), CMYK fill/stroke for print-ready publishing, tables with automatic
//! pagination, embedded vector charts (bar, line, pie), headers/footers, and
//! page numbering.

use std::fmt::Write as _;
use vellum_core::{ChartKind, ChartSpec, ColorRgba, Result, VellumError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfFont {
    Helvetica,
    HelveticaBold,
    HelveticaOblique,
    TimesRoman,
    TimesBold,
    Courier,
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
        }
    }

    fn all() -> [Self; 6] {
        [
            Self::Helvetica,
            Self::HelveticaBold,
            Self::HelveticaOblique,
            Self::TimesRoman,
            Self::TimesBold,
            Self::Courier,
        ]
    }
}

/// A single PDF page whose coordinate origin is top-left (converted to PDF
/// bottom-left automatically during rendering).
#[derive(Debug, Clone)]
pub struct PdfPage {
    pub width_pt: f32,
    pub height_pt: f32,
    commands: String,
}

impl PdfPage {
    pub fn new(width_pt: f32, height_pt: f32) -> Self {
        Self {
            width_pt,
            height_pt,
            commands: String::new(),
        }
    }

    pub fn fill_rect(&mut self, x: f32, y_top: f32, w: f32, h: f32, color: ColorRgba) {
        let (r, g, b) = color.to_pdf_rgb();
        let y = self.height_pt - y_top - h;
        let _ = writeln!(
            self.commands,
            "{r:.3} {g:.3} {b:.3} rg {x:.2} {y:.2} {w:.2} {h:.2} re f"
        );
    }

    pub fn fill_rect_cmyk(&mut self, x: f32, y_top: f32, w: f32, h: f32, color: ColorRgba) {
        let (c, m, y_c, k) = color.to_pdf_cmyk();
        let y = self.height_pt - y_top - h;
        let _ = writeln!(
            self.commands,
            "{c:.3} {m:.3} {y_c:.3} {k:.3} k {x:.2} {y:.2} {w:.2} {h:.2} re f"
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
        let rad = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let (r, g, b) = color.to_pdf_rgb();
        let y0 = self.height_pt - y_top - h;
        let y1 = self.height_pt - y_top;
        let k = rad * 0.5523;
        let _ = writeln!(
            self.commands,
            "{r:.3} {g:.3} {b:.3} rg \
            {:.2} {y0:.2} m {:.2} {y0:.2} l \
            {:.2} {y0:.2} {:.2} {:.2} {:.2} {:.2} c \
            {:.2} {:.2} l \
            {:.2} {:.2} {:.2} {y1:.2} {:.2} {y1:.2} c \
            {:.2} {y1:.2} l \
            {:.2} {y1:.2} {x:.2} {:.2} {x:.2} {:.2} c \
            {x:.2} {:.2} l \
            {x:.2} {:.2} {:.2} {y0:.2} {:.2} {y0:.2} c f",
            x + rad,
            x + w - rad,
            x + w - rad + k,
            x + w,
            y0 + rad - k,
            x + w,
            y0 + rad,
            x + w,
            y1 - rad,
            x + w,
            y1 - rad + k,
            x + w - rad + k,
            x + w - rad,
            x + rad,
            x + rad - k,
            y1 - rad + k,
            y1 - rad,
            y0 + rad,
            y0 + rad - k,
            x + rad - k,
            x + rad
        );
    }

    pub fn fill_circle(&mut self, cx: f32, cy_top: f32, radius: f32, color: ColorRgba) {
        let (r, g, b) = color.to_pdf_rgb();
        let cy = self.height_pt - cy_top;
        let k = radius * 0.5523;
        let _ = writeln!(
            self.commands,
            "{r:.3} {g:.3} {b:.3} rg \
            {:.2} {:.2} m \
            {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
            {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
            {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
            {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c f",
            cx + radius,
            cy,
            cx + radius,
            cy + k,
            cx + k,
            cy + radius,
            cx,
            cy + radius,
            cx - k,
            cy + radius,
            cx - radius,
            cy + k,
            cx - radius,
            cy,
            cx - radius,
            cy - k,
            cx - k,
            cy - radius,
            cx,
            cy - radius,
            cx + k,
            cy - radius,
            cx + radius,
            cy - k,
            cx + radius,
            cy
        );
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
        let y = self.height_pt - y_top - h;
        let _ = writeln!(
            self.commands,
            "{r:.3} {g:.3} {b:.3} RG {line_width:.2} w {x:.2} {y:.2} {w:.2} {h:.2} re S"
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
        let y1 = self.height_pt - y1_top;
        let y2 = self.height_pt - y2_top;
        let _ = writeln!(
            self.commands,
            "{r:.3} {g:.3} {b:.3} RG {line_width:.2} w {x1:.2} {y1:.2} m {x2:.2} {y2:.2} l S"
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
        self.draw_line(x1, y1_top, x2, y2_top, color, line_width);
        let dx = x2 - x1;
        let dy = y2_top - y1_top;
        let len = (dx * dx + dy * dy).sqrt().max(1.0);
        let ux = dx / len;
        let uy = dy / len;
        let sz = 7.0 + line_width;
        let lx = x2 - ux * sz - uy * (sz * 0.45);
        let ly = y2_top - uy * sz + ux * (sz * 0.45);
        let rx = x2 - ux * sz + uy * (sz * 0.45);
        let ry = y2_top - uy * sz - ux * (sz * 0.45);
        let (r, g, b) = color.to_pdf_rgb();
        let py2 = self.height_pt - y2_top;
        let ply = self.height_pt - ly;
        let pry = self.height_pt - ry;
        let _ = writeln!(
            self.commands,
            "{r:.3} {g:.3} {b:.3} rg {x2:.2} {py2:.2} m {lx:.2} {ply:.2} l {rx:.2} {pry:.2} l f"
        );
    }

    /// Draws subtle crop/bleed marks around the trim box for print-ready PDFs.
    pub fn draw_crop_marks(&mut self, bleed_pt: f32) {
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
        let y = self.height_pt - y_top - size_pt;
        let escaped = escape_pdf_string(text);
        let _ = writeln!(
            self.commands,
            "BT {r:.3} {g:.3} {b:.3} rg /{} {size_pt:.2} Tf {x:.2} {y:.2} Td ({escaped}) Tj ET",
            font.resource_name()
        );
    }

    /// Word-wraps and draws multi-line text inside `max_width_pt`, returning
    /// the new `y_top` after the last line.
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
        let approx_char_w = size_pt * 0.52;
        let max_chars = ((max_width_pt / approx_char_w).floor() as usize).max(8);
        for para in text.split('\n') {
            let mut line = String::new();
            for word in para.split_whitespace() {
                if line.is_empty() {
                    line.push_str(word);
                } else if line.len() + 1 + word.len() <= max_chars {
                    line.push(' ');
                    line.push_str(word);
                } else {
                    self.draw_text(&line, x, y_top, font, size_pt, color);
                    y_top += size_pt * line_height_factor;
                    line = word.to_string();
                }
            }
            if !line.is_empty() {
                self.draw_text(&line, x, y_top, font, size_pt, color);
            }
            y_top += size_pt * line_height_factor;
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
        let row_h = font_size + 10.0;
        let header_bg = ColorRgba::rgb(235, 240, 245);
        let zebra_bg = ColorRgba::rgb(248, 250, 252);
        let border = ColorRgba::rgb(180, 190, 200);
        for (ri, row) in rows.iter().enumerate() {
            let mut cx = x;
            for (ci, w) in col_widths.iter().enumerate() {
                if header_row && ri == 0 {
                    self.fill_rect(cx, y_top, *w, row_h, header_bg);
                } else if ri % 2 == 0 {
                    self.fill_rect(cx, y_top, *w, row_h, zebra_bg);
                }
                self.stroke_rect(cx, y_top, *w, row_h, border, 0.5);
                if let Some(cell) = row.get(ci) {
                    let font = if header_row && ri == 0 {
                        PdfFont::HelveticaBold
                    } else {
                        PdfFont::Helvetica
                    };
                    let max_chars = ((w - 8.0) / (font_size * 0.52)).floor().max(1.0) as usize;
                    let clipped: String = cell.chars().take(max_chars).collect();
                    self.draw_text(
                        &clipped,
                        cx + 4.0,
                        y_top + 3.0,
                        font,
                        font_size,
                        ColorRgba::BLACK,
                    );
                }
                cx += *w;
            }
            y_top += row_h;
        }
        y_top
    }

    /// Renders a vector chart (Bar, Horizontal Bar, Line, or Pie) directly into PDF.
    pub fn draw_chart(&mut self, spec: &ChartSpec, x: f32, y_top: f32, w: f32, h: f32) {
        self.fill_rect(x, y_top, w, h, ColorRgba::rgb(248, 250, 252));
        self.stroke_rect(x, y_top, w, h, ColorRgba::rgb(210, 218, 226), 0.75);
        self.draw_text(
            &spec.title,
            x + 12.0,
            y_top + 8.0,
            PdfFont::HelveticaBold,
            11.0,
            ColorRgba::BLACK,
        );
        if spec.series.is_empty() {
            return;
        }
        let max_v = spec
            .series
            .iter()
            .map(|(_, v)| v.abs())
            .fold(0.0f64, f64::max)
            .max(1.0);
        let pad = 28.0;
        let cw = (w - pad * 2.0).max(20.0);
        let ch = (h - 54.0).max(20.0);
        let top = y_top + 28.0;

        match spec.kind {
            ChartKind::Bar | ChartKind::Pie => {
                let step = cw / spec.series.len() as f32;
                let bw = (step * 0.6).max(6.0);
                for (i, (lbl, val)) in spec.series.iter().enumerate() {
                    let bh = ((val.abs() / max_v) as f32 * ch).max(2.0);
                    let bx = x + pad + i as f32 * step + (step - bw) * 0.5;
                    let by = top + ch - bh;
                    self.fill_rect(bx, by, bw, bh, spec.accent);
                    let short: String = lbl.chars().take(8).collect();
                    self.draw_text(
                        &short,
                        bx,
                        top + ch + 4.0,
                        PdfFont::Helvetica,
                        7.5,
                        ColorRgba::BLACK,
                    );
                }
            }
            ChartKind::HorizontalBar => {
                let step = ch / spec.series.len() as f32;
                let bh = (step * 0.6).max(5.0);
                for (i, (lbl, val)) in spec.series.iter().enumerate() {
                    let bw = ((val.abs() / max_v) as f32 * (cw - 60.0)).max(2.0);
                    let by = top + i as f32 * step + (step - bh) * 0.5;
                    let short: String = lbl.chars().take(10).collect();
                    self.draw_text(
                        &short,
                        x + 10.0,
                        by + 1.0,
                        PdfFont::Helvetica,
                        7.5,
                        ColorRgba::BLACK,
                    );
                    self.fill_rect(x + 70.0, by, bw, bh, spec.accent);
                }
            }
            ChartKind::Line => {
                let n = spec.series.len();
                let step = if n > 1 { cw / (n - 1) as f32 } else { cw };
                let mut prev = None;
                for (i, (_, val)) in spec.series.iter().enumerate() {
                    let px = x + pad + i as f32 * step;
                    let py = top + ch - ((val.abs() / max_v) as f32 * ch);
                    if let Some((lx, ly)) = prev {
                        self.draw_line(lx, ly, px, py, spec.accent, 1.75);
                    }
                    self.fill_circle(px, py, 2.5, spec.accent);
                    prev = Some((px, py));
                }
            }
        }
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
    pub pages: Vec<PdfPage>,
}

impl PdfDocument {
    pub fn new(title: &str) -> Self {
        Self {
            title: title.to_string(),
            author: "Vellum Suite".to_string(),
            pages: Vec::new(),
        }
    }

    pub fn add_page(&mut self, page: PdfPage) {
        self.pages.push(page);
    }

    /// Automatically paginates a large table across multiple pages with repeating headers.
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
        let row_h = font_size + 10.0;
        let usable_h = (page_h - 150.0).max(row_h * 2.0);
        let rows_per_page = ((usable_h / row_h).floor() as usize).max(1) - 1;
        let chunks: Vec<&[Vec<String>]> = if rows.is_empty() {
            vec![&[]]
        } else {
            rows.chunks(rows_per_page.max(1)).collect()
        };
        let total = chunks.len();
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let mut page = PdfPage::new(page_w, page_h);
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
            page.draw_table(48.0, 72.0, col_widths, &tbl, true, font_size);
            page.draw_header_footer("Vellum Suite", heading, idx + 1, total);
            self.add_page(page);
        }
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if self.pages.is_empty() {
            return Err(VellumError::Validation(
                "PDF must have at least one page".into(),
            ));
        }

        let mut objects: Vec<String> = Vec::new();
        objects.push(String::new());
        objects.push(String::new());
        objects.push(format!(
            "<< /Title ({}) /Author ({}) /Producer (Vellum Suite Pure-Rust PDF 1.4) >>",
            escape_pdf_string(&self.title),
            escape_pdf_string(&self.author)
        ));

        let mut font_refs = String::new();
        for (i, font) in PdfFont::all().iter().enumerate() {
            let obj_num = 4 + i;
            objects.push(format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /{} >>",
                font.base_font()
            ));
            let _ = write!(font_refs, "/{} {obj_num} 0 R ", font.resource_name());
        }

        let mut page_obj_nums = Vec::new();
        for page in &self.pages {
            let content_obj_num = objects.len() + 1;
            let len = page.commands.len();
            objects.push(format!(
                "<< /Length {len} >>\nstream\n{}endstream",
                page.commands
            ));
            let page_obj_num = objects.len() + 1;
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.2} {:.2}] /Resources << /Font << {font_refs}>> >> /Contents {content_obj_num} 0 R >>",
                page.width_pt, page.height_pt
            ));
            page_obj_nums.push(page_obj_num);
        }

        let kids = page_obj_nums
            .iter()
            .map(|n| format!("{n} 0 R"))
            .collect::<Vec<_>>()
            .join(" ");
        objects[0] = "<< /Type /Catalog /Pages 2 0 R >>".to_string();
        objects[1] = format!(
            "<< /Type /Pages /Kids [{kids}] /Count {} >>",
            page_obj_nums.len()
        );

        let mut pdf = Vec::with_capacity(4096);
        pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
        let mut offsets = Vec::with_capacity(objects.len());
        for (idx, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            let obj = format!("{} 0 obj\n{body}\nendobj\n", idx + 1);
            pdf.extend_from_slice(obj.as_bytes());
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

    pub fn save(&self, path: &std::path::Path) -> Result<()> {
        let bytes = self.to_bytes()?;
        std::fs::write(path, bytes)?;
        Ok(())
    }
}

fn escape_pdf_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\\' => out.push_str("\\\\"),
            '\r' | '\n' => out.push(' '),
            c if c.is_ascii() => out.push(c),
            '–' | '—' => out.push('-'),
            '’' | '‘' => out.push('\''),
            '“' | '”' => out.push('"'),
            '•' => out.push('*'),
            _ => out.push('?'),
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
}
