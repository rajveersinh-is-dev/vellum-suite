//! Pure-Rust rich editing operations for Vellum Write:
//! - Inline rich-span range toggling with UTF-8 char-boundary safety
//! - Style gallery presets (Normal, Title, Subtitle, Heading 1–3, Quote, Callout, Code)
//! - Table cell merge/split, shading, and row normalization helpers
//! - Print preview / pagination estimator
//! - Large-document viewport virtualization range math

use std::ops::Range;
use vellum_core::{ColorRgba, Margins, PageOrientation};
use vellum_doc::{DocBlock, DocTable, Document, Paragraph, ParagraphStyle, TextAlign, TextSpan};

/// Inline formatting operation applied to a character range inside a paragraph.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub enum SpanStyleToggle {
    Bold(bool),
    Italic(bool),
    Underline(bool),
    /// Sets paragraph-level strikethrough (since `vellum_doc::TextSpan` stores B/I/U/color/size/hyperlink).
    Strikethrough(bool),
    Color(Option<ColorRgba>),
    FontSize(Option<f32>),
    Hyperlink(Option<String>),
}

/// Converts a UTF-8 character index to a byte offset clamped to `s.len()`.
#[allow(dead_code)]
fn char_idx_to_byte(s: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

#[allow(dead_code)]
fn span_style_eq(a: &TextSpan, b: &TextSpan) -> bool {
    a.bold == b.bold
        && a.italic == b.italic
        && a.underline == b.underline
        && a.color == b.color
        && a.font_size_pt == b.font_size_pt
        && a.hyperlink == b.hyperlink
}

#[allow(dead_code)]
fn apply_toggle_to_span(span: &mut TextSpan, toggle: &SpanStyleToggle) {
    match toggle {
        SpanStyleToggle::Bold(v) => span.bold = *v,
        SpanStyleToggle::Italic(v) => span.italic = *v,
        SpanStyleToggle::Underline(v) => span.underline = *v,
        SpanStyleToggle::Strikethrough(_) => {}
        SpanStyleToggle::Color(c) => span.color = *c,
        SpanStyleToggle::FontSize(sz) => {
            span.font_size_pt = sz.filter(|v| v.is_finite() && *v >= 6.0 && *v <= 144.0);
        }
        SpanStyleToggle::Hyperlink(url) => {
            span.hyperlink = url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(str::to_string);
        }
    }
}

/// Splits and merges `TextSpan`s inside `para` to apply `toggle` over the
/// UTF-8 character range `[start_char, end_char)`.
///
/// Never panics on multi-byte UTF-8 boundaries, reversed/empty ranges, or
/// out-of-bounds indices.
#[allow(dead_code)]
pub fn apply_span_style_range(
    para: &mut Paragraph,
    start_char: usize,
    end_char: usize,
    toggle: SpanStyleToggle,
) {
    if start_char >= end_char {
        return;
    }

    let total_chars = para.effective_text().chars().count();
    if total_chars == 0 || start_char >= total_chars {
        return;
    }

    if let SpanStyleToggle::Strikethrough(v) = toggle {
        para.strikethrough = v;
        return;
    }

    if para.spans.is_empty() {
        if para.text.is_empty() {
            return;
        }
        para.spans.push(TextSpan {
            text: para.text.clone(),
            bold: para.bold,
            italic: para.italic,
            underline: para.underline,
            color: None,
            font_size_pt: None,
            hyperlink: para.hyperlink.clone(),
        });
    }

    let total_chars: usize = para.spans.iter().map(|s| s.text.chars().count()).sum();
    let clamped_start = start_char.min(total_chars);
    let clamped_end = end_char.min(total_chars);
    if clamped_start >= clamped_end {
        return;
    }

    let mut out: Vec<TextSpan> = Vec::with_capacity(para.spans.len() + 2);
    let mut cursor = 0usize;

    for sp in para.spans.drain(..) {
        let sp_len = sp.text.chars().count();
        if sp_len == 0 {
            continue;
        }
        let sp_start = cursor;
        let sp_end = cursor + sp_len;
        cursor = sp_end;

        // Disjoint span.
        if sp_end <= clamped_start || sp_start >= clamped_end {
            out.push(sp);
            continue;
        }

        let local_start = clamped_start.saturating_sub(sp_start);
        let local_end = (clamped_end - sp_start).min(sp_len);
        let b_start = char_idx_to_byte(&sp.text, local_start);
        let b_end = char_idx_to_byte(&sp.text, local_end);

        if b_start > 0 {
            let mut prefix = sp.clone();
            prefix.text = sp.text[..b_start].to_string();
            out.push(prefix);
        }

        if b_end > b_start {
            let mut middle = sp.clone();
            middle.text = sp.text[b_start..b_end].to_string();
            apply_toggle_to_span(&mut middle, &toggle);
            out.push(middle);
        }

        if b_end < sp.text.len() {
            let mut suffix = sp;
            suffix.text = suffix.text[b_end..].to_string();
            out.push(suffix);
        }
    }

    // Coalesce adjacent spans with identical styling.
    let mut merged: Vec<TextSpan> = Vec::with_capacity(out.len());
    for sp in out {
        if sp.text.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && span_style_eq(last, &sp)
        {
            last.text.push_str(&sp.text);
        } else {
            merged.push(sp);
        }
    }

    para.spans = merged;
    para.sync_text_from_spans();
}

/// Applies [`apply_span_style_range`] when `block` is a [`DocBlock::Paragraph`].
/// Returns `true` if the block was a paragraph.
#[allow(dead_code)]
pub fn apply_span_style_range_block(
    block: &mut DocBlock,
    start_char: usize,
    end_char: usize,
    toggle: SpanStyleToggle,
) -> bool {
    if let DocBlock::Paragraph(p) = block {
        apply_span_style_range(p, start_char, end_char, toggle);
        true
    } else {
        false
    }
}

/// Curated Styles Gallery presets for Vellum Write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StylePreset {
    Normal,
    Title,
    Subtitle,
    Heading1,
    Heading2,
    Heading3,
    Quote,
    Callout,
    Code,
}

impl StylePreset {
    pub fn all() -> &'static [Self] {
        &[
            Self::Normal,
            Self::Title,
            Self::Subtitle,
            Self::Heading1,
            Self::Heading2,
            Self::Heading3,
            Self::Quote,
            Self::Callout,
            Self::Code,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Title => "Title",
            Self::Subtitle => "Subtitle",
            Self::Heading1 => "Heading 1",
            Self::Heading2 => "Heading 2",
            Self::Heading3 => "Heading 3",
            Self::Quote => "Quote",
            Self::Callout => "Callout",
            Self::Code => "Code",
        }
    }

    /// Applies consistent font, size, color, emphasis, spacing, and alignment.
    pub fn apply(self, p: &mut Paragraph) {
        p.underline = false;
        p.strikethrough = false;
        match self {
            Self::Normal => {
                p.style = ParagraphStyle::Normal;
                p.font_family = "Helvetica".into();
                p.font_size_pt = 11.0;
                p.color = ColorRgba::BLACK;
                p.bold = false;
                p.italic = false;
                p.align = TextAlign::Left;
                p.space_after_pt = 8.0;
                p.line_spacing = 1.35;
            }
            Self::Title => {
                p.style = ParagraphStyle::Title;
                p.font_family = "Helvetica".into();
                p.font_size_pt = 26.0;
                p.color = ColorRgba::rgb(15, 23, 42);
                p.bold = true;
                p.italic = false;
                p.align = TextAlign::Left;
                p.space_after_pt = 6.0;
                p.line_spacing = 1.15;
            }
            Self::Subtitle => {
                p.style = ParagraphStyle::Subtitle;
                p.font_family = "Helvetica".into();
                p.font_size_pt = 15.0;
                p.color = ColorRgba::rgb(71, 85, 105);
                p.bold = false;
                p.italic = true;
                p.align = TextAlign::Left;
                p.space_after_pt = 12.0;
                p.line_spacing = 1.25;
            }
            Self::Heading1 => {
                p.style = ParagraphStyle::Heading1;
                p.font_family = "Helvetica".into();
                p.font_size_pt = 19.0;
                p.color = ColorRgba::rgb(30, 58, 138);
                p.bold = true;
                p.italic = false;
                p.align = TextAlign::Left;
                p.space_after_pt = 6.0;
                p.line_spacing = 1.2;
            }
            Self::Heading2 => {
                p.style = ParagraphStyle::Heading2;
                p.font_family = "Helvetica".into();
                p.font_size_pt = 15.0;
                p.color = ColorRgba::rgb(30, 64, 175);
                p.bold = true;
                p.italic = false;
                p.align = TextAlign::Left;
                p.space_after_pt = 5.0;
                p.line_spacing = 1.25;
            }
            Self::Heading3 => {
                p.style = ParagraphStyle::Heading3;
                p.font_family = "Helvetica".into();
                p.font_size_pt = 13.0;
                p.color = ColorRgba::rgb(51, 65, 85);
                p.bold = true;
                p.italic = false;
                p.align = TextAlign::Left;
                p.space_after_pt = 4.0;
                p.line_spacing = 1.25;
            }
            Self::Quote => {
                p.style = ParagraphStyle::Quote;
                p.font_family = "Times Roman".into();
                p.font_size_pt = 11.5;
                p.color = ColorRgba::rgb(71, 85, 105);
                p.bold = false;
                p.italic = true;
                p.align = TextAlign::Left;
                p.space_after_pt = 10.0;
                p.line_spacing = 1.4;
            }
            Self::Callout => {
                p.style = ParagraphStyle::Quote;
                p.font_family = "Helvetica".into();
                p.font_size_pt = 11.0;
                p.color = ColorRgba::rgb(30, 64, 175);
                p.bold = true;
                p.italic = false;
                p.align = TextAlign::Left;
                p.space_after_pt = 10.0;
                p.line_spacing = 1.35;
            }
            Self::Code => {
                p.style = ParagraphStyle::Code;
                p.font_family = "Courier".into();
                p.font_size_pt = 10.0;
                p.color = ColorRgba::rgb(15, 23, 42);
                p.bold = false;
                p.italic = false;
                p.align = TextAlign::Left;
                p.space_after_pt = 8.0;
                p.line_spacing = 1.3;
            }
        }
    }
}

/// Describes a rectangular cell merge anchored at `(row, col)`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct CellMerge {
    pub row: usize,
    pub col: usize,
    pub row_span: usize,
    pub col_span: usize,
}

#[allow(dead_code)]
impl CellMerge {
    pub fn contains(&self, r: usize, c: usize) -> bool {
        r >= self.row
            && r < self.row + self.row_span
            && c >= self.col
            && c < self.col + self.col_span
    }

    pub fn overlaps(&self, r0: usize, c0: usize, r1: usize, c1: usize) -> bool {
        let self_r1 = self.row + self.row_span - 1;
        let self_c1 = self.col + self.col_span - 1;
        !(r1 < self.row || r0 > self_r1 || c1 < self.col || c0 > self_c1)
    }
}

/// Formatting sidecar for a [`DocTable`] (cell merges and background shading).
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(dead_code)]
pub struct TableMeta {
    pub shading: Vec<Vec<Option<ColorRgba>>>,
    pub merges: Vec<CellMerge>,
}

/// Ensures every row in `table` has the same column count (at least 1 if non-empty).
#[allow(dead_code)]
pub fn normalize_table_rows(table: &mut DocTable) {
    let max_cols = table.rows.iter().map(Vec::len).max().unwrap_or(0);
    if max_cols == 0 {
        return;
    }
    for row in &mut table.rows {
        if row.len() < max_cols {
            row.resize(max_cols, String::new());
        }
    }
}

/// Merges the inclusive cell rectangle `(r0, c0)..=(r1, c1)` into `(r0, c0)`.
/// Non-empty cell texts are joined with `separator` and merged-over cells are cleared.
#[allow(dead_code)]
pub fn merge_table_cells(
    table: &mut DocTable,
    meta: &mut TableMeta,
    r0: usize,
    c0: usize,
    r1: usize,
    c1: usize,
    separator: &str,
) -> Result<CellMerge, &'static str> {
    normalize_table_rows(table);
    let (r_lo, r_hi) = if r0 <= r1 { (r0, r1) } else { (r1, r0) };
    let (c_lo, c_hi) = if c0 <= c1 { (c0, c1) } else { (c1, c0) };

    let row_count = table.rows.len();
    let col_count = table.rows.first().map(Vec::len).unwrap_or(0);
    if row_count == 0 || col_count == 0 {
        return Err("Table is empty");
    }
    if r_hi >= row_count || c_hi >= col_count {
        return Err("Merge range is out of bounds");
    }
    if r_lo == r_hi && c_lo == c_hi {
        return Err("Select at least two cells to merge");
    }
    if meta
        .merges
        .iter()
        .any(|m| m.overlaps(r_lo, c_lo, r_hi, c_hi))
    {
        return Err("Merge range overlaps an existing merged cell");
    }

    let mut parts = Vec::new();
    for r in r_lo..=r_hi {
        for c in c_lo..=c_hi {
            let trimmed = table.rows[r][c].trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
            if r != r_lo || c != c_lo {
                table.rows[r][c].clear();
            }
        }
    }
    table.rows[r_lo][c_lo] = parts.join(separator);

    let merge = CellMerge {
        row: r_lo,
        col: c_lo,
        row_span: r_hi - r_lo + 1,
        col_span: c_hi - c_lo + 1,
    };
    meta.merges.push(merge.clone());
    Ok(merge)
}

/// Splits a merged cell anchored at `(row, col)`. Returns `true` if a merge was removed.
#[allow(dead_code)]
pub fn split_table_cell(meta: &mut TableMeta, row: usize, col: usize) -> bool {
    let before = meta.merges.len();
    meta.merges.retain(|m| !(m.row == row && m.col == col));
    meta.merges.len() < before
}

/// Sets background shading color for `(row, col)` if within table bounds.
#[allow(dead_code)]
pub fn set_cell_shading(
    table: &DocTable,
    meta: &mut TableMeta,
    row: usize,
    col: usize,
    color: Option<ColorRgba>,
) -> bool {
    let Some(r) = table.rows.get(row) else {
        return false;
    };
    if col >= r.len() {
        return false;
    }
    if meta.shading.len() <= row {
        meta.shading.resize(row + 1, Vec::new());
    }
    if meta.shading[row].len() <= col {
        meta.shading[row].resize(col + 1, None);
    }
    meta.shading[row][col] = color;
    true
}

/// Retrieves background shading color for `(row, col)`.
#[allow(dead_code)]
pub fn get_cell_shading(meta: &TableMeta, row: usize, col: usize) -> Option<ColorRgba> {
    meta.shading
        .get(row)
        .and_then(|r| r.get(col))
        .copied()
        .flatten()
}

/// Summary of one estimated printed page for Print Preview.
#[derive(Debug, Clone, PartialEq)]
pub struct PageBreakInfo {
    pub page_number: usize,
    pub start_block: usize,
    pub end_block_exclusive: usize,
    pub used_height_pt: f32,
    pub remaining_height_pt: f32,
    pub forced_break: bool,
}

/// Estimates the rendered height (in points) of a single document block.
pub fn estimate_block_height_pt(block: &DocBlock, content_width_pt: f32) -> f32 {
    let width = content_width_pt.max(72.0);
    match block {
        DocBlock::PageBreak => 0.0,
        DocBlock::Paragraph(p) => {
            let font_size = p.font_size_pt.clamp(6.0, 72.0);
            let char_w = (font_size * 0.52).max(3.0);
            let chars_per_line = (width / char_w).floor().max(8.0) as usize;
            let text = p.effective_text();
            let mut lines = 0usize;
            for raw_line in text.split('\n') {
                let len = raw_line.chars().count();
                lines += if len == 0 {
                    1
                } else {
                    len.div_ceil(chars_per_line)
                };
            }
            let line_h = font_size * p.line_spacing.clamp(1.0, 3.0);
            lines as f32 * line_h + p.space_after_pt.max(0.0)
        }
        DocBlock::Table(t) => t.rows.len().max(1) as f32 * 22.0 + 12.0,
        DocBlock::Image(img) => img.height_pt.clamp(24.0, 600.0) + 18.0,
        DocBlock::Chart(_) => 180.0,
    }
}

/// Estimates page breaks across `doc` given a page height and margins in points.
pub fn estimate_pages(
    doc: &Document,
    page_height_pt: f32,
    margins: &Margins,
) -> Vec<PageBreakInfo> {
    let (raw_w, _) = doc.page_size.dimensions_pt();
    let page_w = if doc.orientation == PageOrientation::Landscape {
        doc.page_size.dimensions_pt().1
    } else {
        raw_w
    };
    let content_w = (page_w - margins.left_pt - margins.right_pt).max(120.0);
    let usable_h = (page_height_pt - margins.top_pt - margins.bottom_pt).max(72.0);

    if doc.blocks.is_empty() {
        return vec![PageBreakInfo {
            page_number: 1,
            start_block: 0,
            end_block_exclusive: 0,
            used_height_pt: 0.0,
            remaining_height_pt: usable_h,
            forced_break: false,
        }];
    }

    let mut pages = Vec::new();
    let mut page_num = 1usize;
    let mut start_block = 0usize;
    let mut used_h = 0.0f32;

    for (idx, block) in doc.blocks.iter().enumerate() {
        if matches!(block, DocBlock::PageBreak) {
            pages.push(PageBreakInfo {
                page_number: page_num,
                start_block,
                end_block_exclusive: idx + 1,
                used_height_pt: used_h,
                remaining_height_pt: (usable_h - used_h).max(0.0),
                forced_break: true,
            });
            page_num += 1;
            start_block = idx + 1;
            used_h = 0.0;
            continue;
        }

        let bh = estimate_block_height_pt(block, content_w);
        if used_h > 0.0 && used_h + bh > usable_h {
            pages.push(PageBreakInfo {
                page_number: page_num,
                start_block,
                end_block_exclusive: idx,
                used_height_pt: used_h,
                remaining_height_pt: (usable_h - used_h).max(0.0),
                forced_break: false,
            });
            page_num += 1;
            start_block = idx;
            used_h = bh;
        } else {
            used_h += bh;
        }
    }

    if start_block < doc.blocks.len() || pages.is_empty() {
        pages.push(PageBreakInfo {
            page_number: page_num,
            start_block,
            end_block_exclusive: doc.blocks.len(),
            used_height_pt: used_h,
            remaining_height_pt: (usable_h - used_h).max(0.0),
            forced_break: false,
        });
    }

    pages
}

/// Convenience wrapper using `doc`'s configured page size, orientation, and margins.
pub fn estimate_doc_pages(doc: &Document) -> Vec<PageBreakInfo> {
    let (w, h) = doc.page_size.dimensions_pt();
    let page_h = if doc.orientation == PageOrientation::Landscape {
        w
    } else {
        h
    };
    estimate_pages(doc, page_h, &doc.margins)
}

/// Computes the visible half-open block index range for virtualized scrolling.
///
/// Always returns a valid subrange of `0..heights.len()`.
#[allow(dead_code)]
pub fn visible_block_range(
    heights: &[f32],
    scroll_y: f32,
    viewport_h: f32,
    overscan: usize,
) -> Range<usize> {
    let n = heights.len();
    if n == 0 {
        return 0..0;
    }
    let y0 = if scroll_y.is_finite() {
        scroll_y.max(0.0)
    } else {
        0.0
    };
    let vh = if viewport_h.is_finite() {
        viewport_h.max(0.0)
    } else {
        0.0
    };
    let y1 = y0 + vh;

    let mut cursor = 0.0f32;
    let mut first_visible = None;
    let mut last_visible_excl = 0usize;

    for (i, &h) in heights.iter().enumerate() {
        let block_h = if h.is_finite() && h > 0.0 { h } else { 0.0 };
        let top = cursor;
        let bottom = cursor + block_h;
        cursor = bottom;

        if bottom > y0 && first_visible.is_none() {
            first_visible = Some(i);
        }
        if top < y1 {
            last_visible_excl = i + 1;
        }
    }

    let start = first_visible.unwrap_or(n.saturating_sub(1));
    let end = last_visible_excl.max(start + 1).min(n);

    start.saturating_sub(overscan)..end.saturating_add(overscan).min(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vellum_core::PageSize;
    use vellum_doc::{DiffSegment, diff_blocks_lcs};

    #[test]
    fn span_style_range_basic_split_and_merge() {
        let mut p = Paragraph::new("Hello World", ParagraphStyle::Normal);
        apply_span_style_range(&mut p, 6, 11, SpanStyleToggle::Bold(true));
        assert_eq!(p.spans.len(), 2);
        assert_eq!(p.spans[0].text, "Hello ");
        assert!(!p.spans[0].bold);
        assert_eq!(p.spans[1].text, "World");
        assert!(p.spans[1].bold);
        assert_eq!(p.effective_text(), "Hello World");

        // Turning Bold back off should coalesce back into a single span.
        apply_span_style_range(&mut p, 6, 11, SpanStyleToggle::Bold(false));
        assert_eq!(p.spans.len(), 1);
        assert_eq!(p.spans[0].text, "Hello World");
        assert!(!p.spans[0].bold);
    }

    #[test]
    fn span_style_range_utf8_multibyte_boundaries() {
        let mut p = Paragraph::new("Café résumé", ParagraphStyle::Normal);
        apply_span_style_range(&mut p, 5, 11, SpanStyleToggle::Italic(true));
        assert_eq!(p.spans.len(), 2);
        assert_eq!(p.spans[0].text, "Café ");
        assert!(!p.spans[0].italic);
        assert_eq!(p.spans[1].text, "résumé");
        assert!(p.spans[1].italic);
        assert_eq!(p.effective_text(), "Café résumé");
    }

    #[test]
    fn span_style_range_overlapping_and_coalescing() {
        let mut p = Paragraph::new("abcdefghij", ParagraphStyle::Normal);
        apply_span_style_range(&mut p, 2, 6, SpanStyleToggle::Bold(true));
        apply_span_style_range(&mut p, 4, 8, SpanStyleToggle::Italic(true));
        assert_eq!(p.spans.len(), 5);
        assert_eq!(p.spans[0].text, "ab");
        assert_eq!(p.spans[1].text, "cd");
        assert!(p.spans[1].bold && !p.spans[1].italic);
        assert_eq!(p.spans[2].text, "ef");
        assert!(p.spans[2].bold && p.spans[2].italic);
        assert_eq!(p.spans[3].text, "gh");
        assert!(!p.spans[3].bold && p.spans[3].italic);
        assert_eq!(p.spans[4].text, "ij");
    }

    #[test]
    fn span_style_range_empty_and_out_of_bounds() {
        let mut p = Paragraph::new("short", ParagraphStyle::Normal);
        apply_span_style_range(&mut p, 3, 3, SpanStyleToggle::Bold(true));
        apply_span_style_range(&mut p, 4, 2, SpanStyleToggle::Bold(true));
        apply_span_style_range(&mut p, 100, 200, SpanStyleToggle::Bold(true));
        assert!(p.spans.is_empty());

        apply_span_style_range(&mut p, 0, 999, SpanStyleToggle::Underline(true));
        assert_eq!(p.spans.len(), 1);
        assert!(p.spans[0].underline);
    }

    #[test]
    fn span_style_range_full_block_color_size_hyperlink_and_strike() {
        let mut block = DocBlock::Paragraph(Paragraph::new("Click here", ParagraphStyle::Normal));
        let blue = ColorRgba::rgb(37, 99, 235);
        assert!(apply_span_style_range_block(
            &mut block,
            6,
            10,
            SpanStyleToggle::Color(Some(blue))
        ));
        assert!(apply_span_style_range_block(
            &mut block,
            6,
            10,
            SpanStyleToggle::FontSize(Some(14.0))
        ));
        assert!(apply_span_style_range_block(
            &mut block,
            6,
            10,
            SpanStyleToggle::Hyperlink(Some(" https://example.com ".into()))
        ));
        assert!(apply_span_style_range_block(
            &mut block,
            0,
            10,
            SpanStyleToggle::Strikethrough(true)
        ));
        let DocBlock::Paragraph(p) = block else {
            panic!("expected paragraph");
        };
        assert!(p.strikethrough);
        assert_eq!(p.spans[1].color, Some(blue));
        assert_eq!(p.spans[1].font_size_pt, Some(14.0));
        assert_eq!(p.spans[1].hyperlink.as_deref(), Some("https://example.com"));
    }

    #[test]
    fn style_presets_apply_consistent_formatting() {
        let mut p = Paragraph::new("Sample", ParagraphStyle::Normal);
        for preset in StylePreset::all() {
            preset.apply(&mut p);
            assert!(p.font_size_pt >= 10.0);
            assert!(!p.font_family.is_empty());
            assert!(!preset.label().is_empty());
        }
        StylePreset::Title.apply(&mut p);
        assert_eq!(p.style, ParagraphStyle::Title);
        assert!(p.bold);
        StylePreset::Code.apply(&mut p);
        assert_eq!(p.font_family, "Courier");
        assert!(!p.bold);
        StylePreset::Callout.apply(&mut p);
        assert_eq!(p.style, ParagraphStyle::Quote);
        assert!(p.bold);
    }

    #[test]
    fn table_cell_merge_split_and_overlap_guard() {
        let mut table = DocTable {
            rows: vec![
                vec!["A".into(), "B".into(), "C".into()],
                vec!["D".into(), "E".into(), "F".into()],
            ],
            header_row: true,
        };
        let mut meta = TableMeta::default();

        let m = merge_table_cells(&mut table, &mut meta, 0, 0, 0, 1, " / ").unwrap();
        assert_eq!(m.row_span, 1);
        assert_eq!(m.col_span, 2);
        assert_eq!(table.rows[0][0], "A / B");
        assert_eq!(table.rows[0][1], "");

        // Overlapping merge must be rejected.
        assert!(merge_table_cells(&mut table, &mut meta, 0, 1, 1, 1, " ").is_err());
        // Single cell merge must be rejected.
        assert!(merge_table_cells(&mut table, &mut meta, 1, 2, 1, 2, " ").is_err());

        assert!(split_table_cell(&mut meta, 0, 0));
        assert!(!split_table_cell(&mut meta, 0, 0));
    }

    #[test]
    fn table_cell_shading_and_normalize_rows() {
        let mut table = DocTable {
            rows: vec![
                vec!["Only".into()],
                vec!["X".into(), "Y".into(), "Z".into()],
            ],
            header_row: false,
        };
        normalize_table_rows(&mut table);
        assert_eq!(table.rows[0].len(), 3);

        let mut meta = TableMeta::default();
        let tint = ColorRgba::rgb(219, 234, 254);
        assert!(set_cell_shading(&table, &mut meta, 1, 2, Some(tint)));
        assert!(!set_cell_shading(&table, &mut meta, 9, 0, Some(tint)));
        assert_eq!(get_cell_shading(&meta, 1, 2), Some(tint));
        assert_eq!(get_cell_shading(&meta, 0, 0), None);
    }

    #[test]
    fn estimate_pages_handles_overflow_and_forced_breaks() {
        let mut doc = Document::new("Pagination Test");
        doc.page_size = PageSize::Letter;
        doc.blocks = vec![
            DocBlock::Paragraph(Paragraph::new("First page intro", ParagraphStyle::Heading1)),
            DocBlock::PageBreak,
            DocBlock::Table(DocTable {
                rows: vec![vec!["Row".into()]; 10],
                header_row: true,
            }),
            DocBlock::Table(DocTable {
                rows: vec![vec!["Overflow".into()]; 12],
                header_row: false,
            }),
        ];
        let pages = estimate_pages(&doc, 380.0, &Margins::default());
        assert_eq!(pages.len(), 3);
        assert_eq!(pages[0].page_number, 1);
        assert!(pages[0].forced_break);
        assert_eq!(pages[1].page_number, 2);
        assert!(!pages[1].forced_break);
        assert_eq!(pages[2].page_number, 3);
    }

    #[test]
    fn visible_block_range_handles_scroll_overscan_and_edges() {
        assert_eq!(visible_block_range(&[], 0.0, 400.0, 2), 0..0);

        let heights = vec![100.0; 10];
        assert_eq!(visible_block_range(&heights, 0.0, 250.0, 0), 0..3);
        assert_eq!(visible_block_range(&heights, 250.0, 200.0, 1), 1..6);
        assert_eq!(visible_block_range(&heights, 950.0, 200.0, 2), 7..10);
        // Negative / NaN inputs must clamp safely.
        assert_eq!(visible_block_range(&heights, f32::NAN, 150.0, 0), 0..2);
        assert_eq!(visible_block_range(&heights, -50.0, 100.0, 0), 0..1);
    }

    #[test]
    fn integration_vellum_doc_lcs_diff_comments_and_bookmarks() {
        let mut doc = Document::from_template("report");
        let diff = diff_blocks_lcs("alpha beta gamma", "alpha delta gamma");
        assert!(
            diff.iter()
                .any(|s| matches!(s, DiffSegment::Delete(t) if t == "beta"))
        );
        assert!(
            diff.iter()
                .any(|s| matches!(s, DiffSegment::Insert(t) if t == "delta"))
        );

        let rev_ids = doc.apply_diff_revisions(0, "Old title", "New title");
        assert!(!rev_ids.is_empty());
        assert_eq!(doc.accept_all_revisions(), rev_ids.len());

        let cid = doc.add_comment_with_range(0, Some((0, 5)), "Tighten opening");
        assert!(doc.reply_to_comment(cid, "Reviewer", "Agreed").is_some());
        assert_eq!(doc.unresolved_comments().len(), 1);
        assert!(doc.resolve_comment(cid, true));
        assert!(doc.unresolved_comments().is_empty());

        assert!(doc.add_bookmark("summary", 0));
        let xref = doc.resolve_cross_ref("summary").unwrap();
        assert_eq!(xref.block_index, 0);
        assert!(xref.estimated_page >= 1);
    }

    #[test]
    fn integration_vellum_doc_export_html_and_compressed_pdf() {
        let mut doc = Document::from_template("report");
        doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
            "<script>alert(1)</script>",
            ParagraphStyle::Normal,
        )));
        let html = doc.export_html();
        assert!(html.contains("<!DOCTYPE html>"));
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;"));

        let pdf_bytes = doc.to_pdf_compressed().to_bytes().unwrap();
        assert!(pdf_bytes.starts_with(b"%PDF-1.4"));
        assert!(pdf_bytes.len() > 200);
    }
}
