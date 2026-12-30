//! Pure-Rust minimal PDF 1.4 document writer.
//! Zero external PDF dependencies, supports multi-page layouts, standard 14
//! Type1 fonts (Helvetica, Bold, Italic, Courier, Times), vector shapes,
//! tables, lines, colors, margins, headers/footers, and page numbering.

use std::fmt::Write as _;
use vellum_core::{ColorRgba, Result, VellumError};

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
        let border = ColorRgba::rgb(180, 190, 200);
        for (ri, row) in rows.iter().enumerate() {
            let mut cx = x;
            for (ci, w) in col_widths.iter().enumerate() {
                if header_row && ri == 0 {
                    self.fill_rect(cx, y_top, *w, row_h, header_bg);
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

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        if self.pages.is_empty() {
            return Err(VellumError::Validation(
                "PDF must have at least one page".into(),
            ));
        }

        let mut objects: Vec<String> = Vec::new();
        // Obj 1: Catalog (placeholder, updated after we know obj numbers)
        objects.push(String::new());
        // Obj 2: Pages (placeholder)
        objects.push(String::new());
        // Obj 3: Info dict
        objects.push(format!(
            "<< /Title ({}) /Author ({}) /Producer (Vellum Suite Pure-Rust PDF 1.4) >>",
            escape_pdf_string(&self.title),
            escape_pdf_string(&self.author)
        ));

        // Obj 4..9: Standard 14 Type1 fonts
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
    fn generates_valid_pdf_header_and_trailer() {
        let mut doc = PdfDocument::new("Sample Report");
        let mut p = PdfPage::new(612.0, 792.0);
        p.draw_text(
            "Hello Vellum PDF",
            72.0,
            72.0,
            PdfFont::HelveticaBold,
            18.0,
            ColorRgba::ACCENT_TEAL,
        );
        p.draw_table(
            72.0,
            120.0,
            &[150.0, 150.0],
            &[
                vec!["Metric".into(), "Value".into()],
                vec!["RAM".into(), "18 MB".into()],
            ],
            true,
            10.0,
        );
        p.draw_header_footer("Vellum Suite", "Offline Report", 1, 1);
        doc.add_page(p);

        let bytes = doc.to_bytes().unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4\n"));
        assert!(bytes.ends_with(b"%%EOF\n"));
        let s = String::from_utf8_lossy(&bytes);
        assert!(s.contains("/Count 1"));
        assert!(s.contains("Hello Vellum PDF"));
    }
}
