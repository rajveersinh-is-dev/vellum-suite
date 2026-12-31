//! Vellum Press desktop publishing operations: master pages with page-number
//! token resolution, linked multi-frame text flow with word-boundary wrapping,
//! CMYK swatch manager, draggable custom guides with snapping, preflight report
//! engine, and typography metrics calculations.

use crate::{FrameKind, Publication, wrap_pdf_lines};
use serde::{Deserialize, Serialize};
use vellum_core::ColorRgba;

// ---------------------------------------------------------------------------
// 1. Master Pages & Page Number Tokens
// ---------------------------------------------------------------------------

/// Page margin insets in typographic points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PageMargins {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Default for PageMargins {
    fn default() -> Self {
        Self::uniform(36.0)
    }
}

impl PageMargins {
    pub const fn uniform(pt: f32) -> Self {
        Self {
            top: pt,
            right: pt,
            bottom: pt,
            left: pt,
        }
    }
}

/// Shared chrome frame belonging to a [`MasterPage`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MasterFrame {
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub text_template: String,
    pub font_size: f32,
}

/// Reusable master page definition applied behind/over publication pages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MasterPage {
    pub name: String,
    pub background: ColorRgba,
    pub margins: PageMargins,
    pub header: Option<MasterFrame>,
    pub footer: Option<MasterFrame>,
    pub page_number: Option<MasterFrame>,
}

/// Replaces `{{page}}` and `{{total}}` tokens with 1-based page numbers.
pub fn resolve_page_number_tokens(
    template: &str,
    page_number: usize,
    total_pages: usize,
) -> String {
    template
        .replace("{{page}}", &page_number.to_string())
        .replace("{{total}}", &total_pages.to_string())
}

impl MasterPage {
    /// Standard US Letter master page with header, footer, and page-number frame.
    pub fn standard_letter(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            background: ColorRgba::WHITE,
            margins: PageMargins::uniform(36.0),
            header: Some(MasterFrame {
                label: "Header".into(),
                x: 36.0,
                y: 14.0,
                w: 540.0,
                h: 16.0,
                text_template: "Vellum Press Publication".into(),
                font_size: 9.0,
            }),
            footer: Some(MasterFrame {
                label: "Footer".into(),
                x: 36.0,
                y: 760.0,
                w: 380.0,
                h: 16.0,
                text_template: "Page {{page}} of {{total}}".into(),
                font_size: 9.0,
            }),
            page_number: Some(MasterFrame {
                label: "Page Number".into(),
                x: 496.0,
                y: 760.0,
                w: 80.0,
                h: 16.0,
                text_template: "{{page}} / {{total}}".into(),
                font_size: 9.0,
            }),
        }
    }

    pub fn resolved_header(&self, page_number: usize, total_pages: usize) -> Option<String> {
        self.header
            .as_ref()
            .map(|f| resolve_page_number_tokens(&f.text_template, page_number, total_pages))
    }

    pub fn resolved_footer(&self, page_number: usize, total_pages: usize) -> Option<String> {
        self.footer
            .as_ref()
            .map(|f| resolve_page_number_tokens(&f.text_template, page_number, total_pages))
    }

    pub fn resolved_page_number(&self, page_number: usize, total_pages: usize) -> Option<String> {
        self.page_number
            .as_ref()
            .map(|f| resolve_page_number_tokens(&f.text_template, page_number, total_pages))
    }

    /// Returns the usable `(x, y, w, h)` content box after subtracting margins.
    pub fn content_rect(&self, page_w: f32, page_h: f32) -> (f32, f32, f32, f32) {
        let w = (page_w - self.margins.left - self.margins.right).max(0.0);
        let h = (page_h - self.margins.top - self.margins.bottom).max(0.0);
        (self.margins.left, self.margins.top, w, h)
    }
}

// ---------------------------------------------------------------------------
// 2. Linked Text Frame Flow
// ---------------------------------------------------------------------------

/// Flows `text` across linked frames of given character capacities using
/// word-boundary wrapping. Returns `(frame_texts, overflow_chars)`.
pub fn flow_linked_text(text: &str, frame_capacities: &[usize]) -> (Vec<String>, usize) {
    if frame_capacities.is_empty() {
        let overflow = text.chars().filter(|c| !c.is_whitespace()).count();
        return (Vec::new(), overflow);
    }

    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return (vec![String::new(); frame_capacities.len()], 0);
    }

    let mut frames = Vec::with_capacity(frame_capacities.len());
    let mut word_idx = 0usize;
    let mut partial_word: Option<String> = None;

    for &cap in frame_capacities {
        if cap == 0 {
            frames.push(String::new());
            continue;
        }
        let mut buf = String::new();
        let mut used = 0usize;

        while word_idx < words.len() || partial_word.is_some() {
            let current = match partial_word.take() {
                Some(rem) => rem,
                None => words[word_idx].to_string(),
            };
            let current_len = current.chars().count();
            let sep_len = usize::from(used > 0);

            if used + sep_len + current_len <= cap {
                if sep_len == 1 {
                    buf.push(' ');
                    used += 1;
                }
                buf.push_str(&current);
                used += current_len;
                word_idx += 1;
            } else if used == 0 {
                // Word is longer than this entire frame: split on char boundary.
                let head: String = current.chars().take(cap).collect();
                let tail: String = current.chars().skip(cap).collect();
                buf.push_str(&head);
                if !tail.is_empty() {
                    partial_word = Some(tail);
                } else {
                    word_idx += 1;
                }
                break;
            } else {
                // Preserve word intact for the next linked frame.
                if partial_word.is_none() && current != words[word_idx] {
                    partial_word = Some(current);
                }
                break;
            }
        }

        frames.push(buf);
    }

    let mut overflow_chars = partial_word
        .as_deref()
        .map(|s| s.chars().count())
        .unwrap_or(0);
    let remaining_words_start = if partial_word.is_some() {
        word_idx.saturating_add(1)
    } else {
        word_idx
    };
    if remaining_words_start < words.len() {
        let tail = words[remaining_words_start..].join(" ");
        overflow_chars += tail.chars().count();
    }

    (frames, overflow_chars)
}

// ---------------------------------------------------------------------------
// 3. CMYK Swatch Manager
// ---------------------------------------------------------------------------

/// Named print CMYK color swatch with channels normalized to `[0.0, 1.0]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CmykSwatch {
    pub name: String,
    pub c: f32,
    pub m: f32,
    pub y: f32,
    pub k: f32,
}

impl CmykSwatch {
    pub fn new(name: impl Into<String>, c: f32, m: f32, y: f32, k: f32) -> Self {
        Self {
            name: name.into(),
            c: c.clamp(0.0, 1.0),
            m: m.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
            k: k.clamp(0.0, 1.0),
        }
    }

    /// Converts CMYK channels to sRGB using standard subtractive print conversion.
    pub fn to_rgb(&self) -> ColorRgba {
        let r = ((1.0 - self.c.clamp(0.0, 1.0)) * (1.0 - self.k.clamp(0.0, 1.0)) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8;
        let g = ((1.0 - self.m.clamp(0.0, 1.0)) * (1.0 - self.k.clamp(0.0, 1.0)) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8;
        let b = ((1.0 - self.y.clamp(0.0, 1.0)) * (1.0 - self.k.clamp(0.0, 1.0)) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8;
        ColorRgba::rgb(r, g, b)
    }

    /// Creates a CMYK swatch approximated from an RGB color.
    pub fn from_rgb(name: impl Into<String>, color: ColorRgba) -> Self {
        let (c, m, y, k) = color.to_pdf_cmyk();
        Self::new(name, c, m, y, k)
    }

    /// Total ink coverage percentage (`0..=400`).
    pub fn total_ink_coverage_pct(&self) -> f32 {
        (self.c + self.m + self.y + self.k) * 100.0
    }
}

/// Collection of named CMYK print swatches with CRUD helpers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SwatchLibrary {
    swatches: Vec<CmykSwatch>,
}

impl SwatchLibrary {
    /// Default print-ready palette including Rich Black, Registration,
    /// Paper White, and Brand Accent.
    pub fn default_print_palette() -> Self {
        Self {
            swatches: vec![
                CmykSwatch::new("Rich Black", 0.60, 0.40, 0.40, 1.00),
                CmykSwatch::new("Registration", 1.00, 1.00, 1.00, 1.00),
                CmykSwatch::new("Paper White", 0.00, 0.00, 0.00, 0.00),
                CmykSwatch::new("Brand Accent", 0.91, 0.00, 0.08, 0.42),
                CmykSwatch::new("Process Cyan", 1.00, 0.00, 0.00, 0.00),
                CmykSwatch::new("Process Magenta", 0.00, 1.00, 0.00, 0.00),
                CmykSwatch::new("Process Yellow", 0.00, 0.00, 1.00, 0.00),
            ],
        }
    }

    /// Adds a swatch if its name is non-empty and unique (case-insensitive).
    pub fn add(&mut self, swatch: CmykSwatch) -> bool {
        if swatch.name.trim().is_empty() || self.find(&swatch.name).is_some() {
            return false;
        }
        self.swatches.push(swatch);
        true
    }

    /// Removes a swatch by name (case-insensitive).
    pub fn remove(&mut self, name: &str) -> Option<CmykSwatch> {
        let pos = self
            .swatches
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(name))?;
        Some(self.swatches.remove(pos))
    }

    /// Renames a swatch if `old_name` exists and `new_name` is non-empty and unused.
    pub fn rename(&mut self, old_name: &str, new_name: impl Into<String>) -> bool {
        let new_name = new_name.into();
        if new_name.trim().is_empty() {
            return false;
        }
        let target_idx = self
            .swatches
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(old_name));
        let Some(idx) = target_idx else {
            return false;
        };
        let conflict = self
            .swatches
            .iter()
            .enumerate()
            .any(|(i, s)| i != idx && s.name.eq_ignore_ascii_case(&new_name));
        if conflict {
            return false;
        }
        self.swatches[idx].name = new_name;
        true
    }

    /// Looks up a swatch by name (case-insensitive).
    pub fn find(&self, name: &str) -> Option<&CmykSwatch> {
        self.swatches
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name))
    }

    pub fn all(&self) -> &[CmykSwatch] {
        &self.swatches
    }

    pub fn len(&self) -> usize {
        self.swatches.len()
    }

    pub fn is_empty(&self) -> bool {
        self.swatches.is_empty()
    }
}

// ---------------------------------------------------------------------------
// 4. Draggable Custom Guides & Snapping
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuideOrientation {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Guide {
    pub id: u64,
    pub orientation: GuideOrientation,
    pub position_pt: f32,
    pub locked: bool,
}

impl Guide {
    pub fn horizontal(id: u64, y_pt: f32) -> Self {
        Self {
            id,
            orientation: GuideOrientation::Horizontal,
            position_pt: y_pt,
            locked: false,
        }
    }

    pub fn vertical(id: u64, x_pt: f32) -> Self {
        Self {
            id,
            orientation: GuideOrientation::Vertical,
            position_pt: x_pt,
            locked: false,
        }
    }

    /// Moves the guide to `pos_pt` unless locked. Returns `true` if moved.
    pub fn move_to(&mut self, pos_pt: f32) -> bool {
        if self.locked || !pos_pt.is_finite() {
            return false;
        }
        self.position_pt = pos_pt;
        true
    }
}

/// Snaps `value` to the nearest guide of `orientation` within `tolerance`.
pub fn snap_to_guide(
    value: f32,
    guides: &[Guide],
    orientation: GuideOrientation,
    tolerance: f32,
) -> Option<f32> {
    let tol = tolerance.max(0.0);
    guides
        .iter()
        .filter(|g| g.orientation == orientation)
        .filter_map(|g| {
            let dist = (g.position_pt - value).abs();
            if dist <= tol {
                Some((dist, g.position_pt))
            } else {
                None
            }
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, pos)| pos)
}

/// Snaps a 2D point `(x, y)` independently against vertical and horizontal guides.
pub fn snap_point_to_guides(x: f32, y: f32, guides: &[Guide], tolerance: f32) -> (f32, f32) {
    let sx = snap_to_guide(x, guides, GuideOrientation::Vertical, tolerance).unwrap_or(x);
    let sy = snap_to_guide(y, guides, GuideOrientation::Horizontal, tolerance).unwrap_or(y);
    (sx, sy)
}

// ---------------------------------------------------------------------------
// 5. Preflight Report Engine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PreflightSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightIssue {
    pub severity: PreflightSeverity,
    pub page_index: usize,
    pub frame_id: Option<u64>,
    pub code: String,
    pub message: String,
}

/// Runs print preflight diagnostics across all pages and frames in `pub_`.
pub(crate) fn run_preflight_checks(pub_: &Publication) -> Vec<PreflightIssue> {
    let (pw, ph) = pub_.page_size.dimensions_pt();
    let bleed = pub_.bleed_pt.max(0.0);
    let mut issues = Vec::new();

    for (page_idx, frames) in pub_.pages.iter().enumerate() {
        for f in frames {
            // 1. Bounds check against trim and bleed boxes.
            let outside_bleed = f.x < -bleed - 0.1
                || f.y < -bleed - 0.1
                || f.x + f.w > pw + bleed + 0.1
                || f.y + f.h > ph + bleed + 0.1;
            let outside_trim =
                f.x < -0.1 || f.y < -0.1 || f.x + f.w > pw + 0.1 || f.y + f.h > ph + 0.1;

            if outside_bleed {
                issues.push(PreflightIssue {
                    severity: PreflightSeverity::Error,
                    page_index: page_idx,
                    frame_id: Some(f.id),
                    code: "BLEED_OVERFLOW".into(),
                    message: format!(
                        "Frame #{} extends outside bleed bounds ({:.0}x{:.0} pt + {:.0} pt bleed).",
                        f.id, pw, ph, bleed
                    ),
                });
            } else if outside_trim {
                issues.push(PreflightIssue {
                    severity: PreflightSeverity::Warning,
                    page_index: page_idx,
                    frame_id: Some(f.id),
                    code: "TRIM_OVERFLOW".into(),
                    message: format!(
                        "Frame #{} extends outside trim box ({:.0}x{:.0} pt).",
                        f.id, pw, ph
                    ),
                });
            }

            // 2. Tiny font size check (< 6 pt).
            if f.font_size < 6.0 {
                issues.push(PreflightIssue {
                    severity: PreflightSeverity::Warning,
                    page_index: page_idx,
                    frame_id: Some(f.id),
                    code: "TINY_FONT".into(),
                    message: format!(
                        "Frame #{} uses font size {:.1} pt (below recommended 6.0 pt minimum).",
                        f.id, f.font_size
                    ),
                });
            }

            // 3. Kind-specific checks.
            match f.kind {
                FrameKind::ImagePlaceholder => match f.image_path.as_deref().map(str::trim) {
                    None | Some("") => {
                        issues.push(PreflightIssue {
                            severity: PreflightSeverity::Error,
                            page_index: page_idx,
                            frame_id: Some(f.id),
                            code: "MISSING_IMAGE".into(),
                            message: format!("Image frame #{} has no image path assigned.", f.id),
                        });
                    }
                    Some(path) if !std::path::Path::new(path).exists() => {
                        issues.push(PreflightIssue {
                            severity: PreflightSeverity::Error,
                            page_index: page_idx,
                            frame_id: Some(f.id),
                            code: "MISSING_IMAGE".into(),
                            message: format!(
                                "Image frame #{} references missing file '{path}'.",
                                f.id
                            ),
                        });
                    }
                    Some(_) => {}
                },
                FrameKind::Text | FrameKind::Banner => {
                    if f.content.trim().is_empty() {
                        issues.push(PreflightIssue {
                            severity: PreflightSeverity::Warning,
                            page_index: page_idx,
                            frame_id: Some(f.id),
                            code: "EMPTY_FRAME".into(),
                            message: format!("Frame #{} contains no text.", f.id),
                        });
                    } else {
                        let inner_w = (f.w - 24.0).max(f.font_size.max(1.0));
                        let inner_h = (f.h - 18.0).max(0.0);
                        let lines = wrap_pdf_lines(&f.content, f.pdf_font(), f.font_size, inner_w);
                        let step = (f.font_size * 1.32).max(f.font_size + 1.0);
                        let needed_h = lines.len() as f32 * step;
                        if needed_h > inner_h + 1.0 {
                            issues.push(PreflightIssue {
                                severity: PreflightSeverity::Error,
                                page_index: page_idx,
                                frame_id: Some(f.id),
                                code: "TEXT_OVERFLOW".into(),
                                message: format!(
                                    "Frame #{} overflows vertically ({:.0} pt needed, {:.0} pt available).",
                                    f.id, needed_h, inner_h
                                ),
                            });
                        }
                    }
                }
            }
        }
    }

    issues
}

/// Counts `(errors, warnings, infos)` in a preflight report.
pub fn preflight_summary(issues: &[PreflightIssue]) -> (usize, usize, usize) {
    let mut errors = 0usize;
    let mut warnings = 0usize;
    let mut infos = 0usize;
    for issue in issues {
        match issue.severity {
            PreflightSeverity::Error => errors += 1,
            PreflightSeverity::Warning => warnings += 1,
            PreflightSeverity::Info => infos += 1,
        }
    }
    (errors, warnings, infos)
}

// ---------------------------------------------------------------------------
// 6. Typography Metrics Helper
// ---------------------------------------------------------------------------

/// Leading, tracking, and kerning math for print typography layout.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TypographyMetrics {
    pub font_size_pt: f32,
    pub leading_ratio: f32,
    pub tracking_em: f32,
    pub kerning_pt: f32,
}

impl TypographyMetrics {
    pub fn new(font_size_pt: f32) -> Self {
        Self {
            font_size_pt: font_size_pt.max(0.0),
            leading_ratio: 1.25,
            tracking_em: 0.0,
            kerning_pt: 0.0,
        }
    }

    pub fn with_leading(mut self, leading_ratio: f32) -> Self {
        self.leading_ratio = leading_ratio.max(0.8);
        self
    }

    pub fn with_tracking_em(mut self, tracking_em: f32) -> Self {
        self.tracking_em = tracking_em;
        self
    }

    pub fn with_kerning_pt(mut self, kerning_pt: f32) -> Self {
        self.kerning_pt = kerning_pt;
        self
    }

    /// Computed baseline-to-baseline line height in points.
    pub fn line_height_pt(&self) -> f32 {
        self.font_size_pt * self.leading_ratio
    }

    /// Additional inter-character spacing derived from `tracking_em`.
    pub fn char_spacing_pt(&self) -> f32 {
        self.font_size_pt * self.tracking_em
    }

    /// Advance width of a glyph pair including tracking and kerning.
    pub fn pair_advance_pt(&self, base_advance_pt: f32) -> f32 {
        base_advance_pt + self.char_spacing_pt() + self.kerning_pt
    }

    /// Total vertical block height for `line_count` lines.
    pub fn block_height_pt(&self, line_count: usize) -> f32 {
        if line_count == 0 {
            0.0
        } else {
            line_count as f32 * self.line_height_pt()
        }
    }

    /// Estimates the rendered width of `text` using an average glyph width in ems.
    pub fn estimated_line_width_pt(&self, text: &str, avg_char_em: f32) -> f32 {
        let count = text.chars().count();
        if count == 0 {
            return 0.0;
        }
        let glyphs_w = count as f32 * self.font_size_pt * avg_char_em.max(0.0);
        let spacing_w = (count.saturating_sub(1)) as f32 * self.char_spacing_pt();
        (glyphs_w + spacing_w).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::new_frame;

    #[test]
    fn master_page_resolves_page_and_total_tokens() {
        let master = MasterPage::standard_letter("Corporate");
        assert_eq!(
            resolve_page_number_tokens("{{page}} of {{total}}", 3, 12),
            "3 of 12"
        );
        assert_eq!(master.resolved_footer(2, 8).as_deref(), Some("Page 2 of 8"));
        assert_eq!(master.resolved_page_number(2, 8).as_deref(), Some("2 / 8"));
        assert_eq!(
            master.resolved_header(2, 8).as_deref(),
            Some("Vellum Press Publication")
        );
    }

    #[test]
    fn master_page_content_rect_respects_margins() {
        let master = MasterPage::standard_letter("Letter");
        let (x, y, w, h) = master.content_rect(612.0, 792.0);
        assert_eq!((x, y, w, h), (36.0, 36.0, 540.0, 720.0));
    }

    #[test]
    fn flow_linked_text_wraps_at_word_boundaries_without_overflow() {
        let text = "alpha beta gamma delta epsilon";
        let (chunks, overflow) = flow_linked_text(text, &[12, 12, 12]);
        assert_eq!(overflow, 0);
        assert_eq!(chunks, vec!["alpha beta", "gamma delta", "epsilon"]);
    }

    #[test]
    fn flow_linked_text_detects_overflow_chars_and_handles_empty_frames() {
        let text = "one two three four five";
        let (chunks, overflow) = flow_linked_text(text, &[7, 5]);
        assert_eq!(chunks, vec!["one two", "three"]);
        assert_eq!(overflow, "four five".chars().count());

        let (none, all_overflow) = flow_linked_text("hello world", &[]);
        assert!(none.is_empty());
        assert_eq!(all_overflow, 10);
    }

    #[test]
    fn flow_linked_text_splits_oversized_single_word_cleanly() {
        let (chunks, overflow) = flow_linked_text("supercalifragilistic", &[6, 6]);
        assert_eq!(chunks, vec!["superc", "alifra"]);
        assert_eq!(overflow, "gilistic".chars().count());
    }

    #[test]
    fn cmyk_swatch_library_default_palette_and_crud() {
        let mut lib = SwatchLibrary::default_print_palette();
        assert!(lib.find("Rich Black").is_some());
        assert!(lib.find("Registration").is_some());
        assert!(lib.find("Paper White").is_some());
        assert!(lib.find("Brand Accent").is_some());

        let custom = CmykSwatch::new("Coral Print", 0.0, 0.65, 0.55, 0.0);
        assert!(lib.add(custom.clone()));
        assert!(!lib.add(custom)); // Duplicate rejected.

        assert!(lib.rename("Coral Print", "Warm Coral"));
        assert!(lib.find("coral print").is_none());
        assert!(lib.find("warm coral").is_some());

        let removed = lib.remove("Warm Coral");
        assert!(removed.is_some());
        assert!(lib.find("Warm Coral").is_none());
    }

    #[test]
    fn cmyk_to_rgb_conversion_bounds_and_accuracy() {
        let white = CmykSwatch::new("Paper White", 0.0, 0.0, 0.0, 0.0);
        assert_eq!(white.to_rgb(), ColorRgba::WHITE);

        let reg = CmykSwatch::new("Registration", 1.5, 1.5, 1.5, 1.5);
        assert_eq!(reg.to_rgb(), ColorRgba::BLACK);
        assert!((reg.total_ink_coverage_pct() - 400.0).abs() < 1e-3);

        let cyan = CmykSwatch::new("Cyan", 1.0, 0.0, 0.0, 0.0);
        assert_eq!(cyan.to_rgb(), ColorRgba::rgb(0, 255, 255));
    }

    #[test]
    fn guide_snapping_within_and_outside_tolerance() {
        let guides = vec![
            Guide::vertical(1, 72.0),
            Guide::vertical(2, 144.0),
            Guide::horizontal(3, 100.0),
        ];

        assert_eq!(
            snap_to_guide(75.0, &guides, GuideOrientation::Vertical, 6.0),
            Some(72.0)
        );
        assert_eq!(
            snap_to_guide(90.0, &guides, GuideOrientation::Vertical, 6.0),
            None
        );
        assert_eq!(
            snap_to_guide(98.5, &guides, GuideOrientation::Horizontal, 4.0),
            Some(100.0)
        );
    }

    #[test]
    fn guide_locked_prevents_movement_and_snaps_2d_point() {
        let mut g = Guide::vertical(10, 50.0);
        assert!(g.move_to(80.0));
        assert_eq!(g.position_pt, 80.0);

        g.locked = true;
        assert!(!g.move_to(120.0));
        assert_eq!(g.position_pt, 80.0);

        let h = Guide::horizontal(11, 200.0);
        let (sx, sy) = snap_point_to_guides(83.0, 250.0, &[g, h], 5.0);
        assert_eq!((sx, sy), (80.0, 250.0));
    }

    #[test]
    fn preflight_detects_overflow_empty_frame_bleed_missing_image_and_tiny_font() {
        let mut pb = Publication::template("flyer");
        pb.bleed_pt = 9.0;
        pb.pages[0] = vec![
            new_frame(
                1,
                FrameKind::Text,
                40.0,
                40.0,
                120.0,
                28.0,
                "This is a deliberately very long paragraph that must overflow a short frame box.",
                ColorRgba::WHITE,
                12.0,
            ),
            new_frame(
                2,
                FrameKind::Text,
                40.0,
                90.0,
                120.0,
                40.0,
                "   ",
                ColorRgba::WHITE,
                12.0,
            ),
            new_frame(
                3,
                FrameKind::ImagePlaceholder,
                40.0,
                150.0,
                120.0,
                80.0,
                "Missing Photo",
                ColorRgba::WHITE,
                12.0,
            ),
            new_frame(
                4,
                FrameKind::Text,
                590.0,
                40.0,
                120.0,
                40.0,
                "Off bleed",
                ColorRgba::WHITE,
                5.0,
            ),
        ];

        let issues = run_preflight_checks(&pb);
        let codes: Vec<&str> = issues.iter().map(|i| i.code.as_str()).collect();
        assert!(codes.contains(&"TEXT_OVERFLOW"));
        assert!(codes.contains(&"EMPTY_FRAME"));
        assert!(codes.contains(&"MISSING_IMAGE"));
        assert!(codes.contains(&"BLEED_OVERFLOW"));
        assert!(codes.contains(&"TINY_FONT"));

        let (errors, warnings, _) = preflight_summary(&issues);
        assert!(errors >= 3);
        assert!(warnings >= 2);
    }

    #[test]
    fn preflight_clean_document_has_no_errors() {
        let mut pb = Publication::template("card");
        // Card template has no missing image frames and fits cleanly.
        let issues = run_preflight_checks(&pb);
        let (errors, _, _) = preflight_summary(&issues);
        assert_eq!(errors, 0);

        // Ensure adding a non-existent image path triggers an error.
        let mut img = new_frame(
            99,
            FrameKind::ImagePlaceholder,
            10.0,
            10.0,
            60.0,
            40.0,
            "Logo",
            ColorRgba::WHITE,
            10.0,
        );
        img.image_path = Some("Z:/definitely/missing/logo.png".into());
        pb.pages[0].push(img);
        let issues_after = run_preflight_checks(&pb);
        assert!(issues_after.iter().any(|i| i.code == "MISSING_IMAGE"));
    }

    #[test]
    fn typography_metrics_leading_tracking_kerning_calculations() {
        let metrics = TypographyMetrics::new(12.0)
            .with_leading(1.5)
            .with_tracking_em(0.05)
            .with_kerning_pt(-0.5);

        assert!((metrics.line_height_pt() - 18.0).abs() < 1e-4);
        assert!((metrics.char_spacing_pt() - 0.6).abs() < 1e-4);
        assert!((metrics.pair_advance_pt(7.0) - 7.1).abs() < 1e-4);
        assert!((metrics.block_height_pt(4) - 72.0).abs() < 1e-4);

        let w = metrics.estimated_line_width_pt("ABCD", 0.5);
        // 4 * 12 * 0.5 + 3 * 0.6 = 24.0 + 1.8 = 25.8
        assert!((w - 25.8).abs() < 1e-4);
        assert_eq!(metrics.estimated_line_width_pt("", 0.5), 0.0);
    }
}
