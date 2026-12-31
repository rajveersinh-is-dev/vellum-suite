//! Vellum Write document engine: rich-text blocks with inline styled runs,
//! tables, images, embedded charts/diagrams, track changes, comments,
//! bookmarks, automatic Table of Contents, mail merge, document diff,
//! local grammar lint, spellcheck with Levenshtein suggestions, and
//! high-fidelity DOCX/ODT/RTF/TXT/PDF conversion.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use vellum_core::{
    ChartSpec, ColorRgba, Margins, PageOrientation, PageSize, Result, find_all_matches,
    search::levenshtein,
};
use vellum_formats::{
    PlainParagraph, RichDocPackage, RichRun, export_docx_package, export_odt, export_rtf,
    import_docx_package, import_odt, import_rtf,
};
use vellum_pdf::{PdfDocument, PdfFont, PdfPage};

pub mod export;
pub mod review;

pub use export::import_html_basic;
pub use review::{
    CommentReply, CrossRef, DiffSegment, SearchMatch, SearchOptions, diff_blocks_lcs,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextAlign {
    Left,
    Center,
    Right,
    Justify,
}

impl TextAlign {
    fn to_ooxml(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
            Self::Justify => "both",
        }
    }

    fn from_ooxml(s: &str) -> Self {
        match s {
            "center" => Self::Center,
            "right" => Self::Right,
            "both" | "justify" => Self::Justify,
            _ => Self::Left,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParagraphStyle {
    Normal,
    Heading1,
    Heading2,
    Heading3,
    Title,
    Subtitle,
    Quote,
    Code,
    BulletItem,
    NumberedItem,
}

impl ParagraphStyle {
    pub fn default_size_pt(self) -> f32 {
        match self {
            Self::Title => 24.0,
            Self::Subtitle => 15.0,
            Self::Heading1 => 19.0,
            Self::Heading2 => 15.0,
            Self::Heading3 => 13.0,
            Self::Code => 10.0,
            _ => 11.0,
        }
    }

    pub fn heading_level(self) -> Option<u8> {
        match self {
            Self::Heading1 | Self::Title => Some(1),
            Self::Heading2 => Some(2),
            Self::Heading3 => Some(3),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Heading1 => "Heading 1",
            Self::Heading2 => "Heading 2",
            Self::Heading3 => "Heading 3",
            Self::Title => "Title",
            Self::Subtitle => "Subtitle",
            Self::Quote => "Quote",
            Self::Code => "Code",
            Self::BulletItem => "Bullet List",
            Self::NumberedItem => "Numbered List",
        }
    }

    pub fn all() -> &'static [Self] {
        &[
            Self::Normal,
            Self::Title,
            Self::Subtitle,
            Self::Heading1,
            Self::Heading2,
            Self::Heading3,
            Self::Quote,
            Self::Code,
            Self::BulletItem,
            Self::NumberedItem,
        ]
    }
}

/// Inline styled run within a paragraph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub color: Option<ColorRgba>,
    pub font_size_pt: Option<f32>,
    pub hyperlink: Option<String>,
}

impl TextSpan {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            bold: false,
            italic: false,
            underline: false,
            color: None,
            font_size_pt: None,
            hyperlink: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Paragraph {
    pub text: String,
    pub style: ParagraphStyle,
    pub font_family: String,
    pub font_size_pt: f32,
    pub color: ColorRgba,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub align: TextAlign,
    pub space_after_pt: f32,
    pub line_spacing: f32,
    pub hyperlink: Option<String>,
    #[serde(default)]
    pub spans: Vec<TextSpan>,
}

impl Paragraph {
    pub fn new(text: impl Into<String>, style: ParagraphStyle) -> Self {
        let bold = matches!(
            style,
            ParagraphStyle::Title
                | ParagraphStyle::Heading1
                | ParagraphStyle::Heading2
                | ParagraphStyle::Heading3
        );
        let italic = matches!(style, ParagraphStyle::Subtitle | ParagraphStyle::Quote);
        Self {
            text: text.into(),
            style,
            font_family: if matches!(style, ParagraphStyle::Code) {
                "Courier".into()
            } else {
                "Helvetica".into()
            },
            font_size_pt: style.default_size_pt(),
            color: ColorRgba::BLACK,
            bold,
            italic,
            underline: false,
            strikethrough: false,
            align: TextAlign::Left,
            space_after_pt: 8.0,
            line_spacing: 1.35,
            hyperlink: None,
            spans: Vec::new(),
        }
    }

    pub fn effective_text(&self) -> String {
        if self.spans.is_empty() {
            self.text.clone()
        } else {
            self.spans.iter().map(|s| s.text.as_str()).collect()
        }
    }

    /// Replaces the paragraph text and clears stale inline spans so `text` and `spans` stay in sync.
    pub fn set_text(&mut self, text: String) {
        self.text = text;
        self.spans.clear();
    }

    /// Recomputes `self.text` from `self.spans` when inline spans are present.
    pub fn sync_text_from_spans(&mut self) {
        if !self.spans.is_empty() {
            self.text = self.spans.iter().map(|s| s.text.as_str()).collect();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocTable {
    pub rows: Vec<Vec<String>>,
    pub header_row: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocImage {
    pub path: String,
    pub caption: String,
    pub width_pt: f32,
    pub height_pt: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Footnote {
    pub number: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Comment {
    pub id: u64,
    pub block_index: usize,
    pub author: String,
    pub text: String,
    pub resolved: bool,
    #[serde(default)]
    pub range: Option<(usize, usize)>,
    #[serde(default)]
    pub replies: Vec<CommentReply>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RevisionKind {
    Insert,
    Delete,
    Replace,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Revision {
    pub id: u64,
    pub block_index: usize,
    pub kind: RevisionKind,
    pub author: String,
    pub old_text: String,
    pub new_text: String,
    pub accepted: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TocEntry {
    pub level: u8,
    pub title: String,
    pub block_index: usize,
    pub estimated_page: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bookmark {
    pub name: String,
    pub block_index: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DocBlock {
    Paragraph(Paragraph),
    Table(DocTable),
    Image(DocImage),
    Chart(ChartSpec),
    PageBreak,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocStats {
    pub words: usize,
    pub characters: usize,
    pub characters_no_spaces: usize,
    pub paragraphs: usize,
    pub tables: usize,
    pub estimated_pages: usize,
    pub reading_time_minutes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrammarIssue {
    pub block_index: usize,
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub title: String,
    pub author: String,
    pub page_size: PageSize,
    pub orientation: PageOrientation,
    pub margins: Margins,
    pub header_text: String,
    pub footer_text: String,
    pub show_page_numbers: bool,
    pub blocks: Vec<DocBlock>,
    pub footnotes: Vec<Footnote>,
    #[serde(default)]
    pub comments: Vec<Comment>,
    #[serde(default)]
    pub revisions: Vec<Revision>,
    #[serde(default)]
    pub bookmarks: Vec<Bookmark>,
    #[serde(default)]
    pub track_changes: bool,
}

impl Default for Document {
    fn default() -> Self {
        Self::new("Untitled Document")
    }
}

impl Document {
    pub fn new(title: &str) -> Self {
        Self {
            title: title.to_string(),
            author: "Local User".to_string(),
            page_size: PageSize::Letter,
            orientation: PageOrientation::Portrait,
            margins: Margins::default(),
            header_text: String::new(),
            footer_text: String::new(),
            show_page_numbers: true,
            blocks: vec![DocBlock::Paragraph(Paragraph::new(
                "",
                ParagraphStyle::Normal,
            ))],
            footnotes: Vec::new(),
            comments: Vec::new(),
            revisions: Vec::new(),
            bookmarks: Vec::new(),
            track_changes: false,
        }
    }

    pub fn from_template(template: &str) -> Self {
        match template {
            "report" => {
                let mut d = Self::new("Executive Report");
                d.header_text = "Executive Report — Offline Draft".into();
                d.blocks = vec![
                    DocBlock::Paragraph(Paragraph::new("Executive Summary", ParagraphStyle::Title)),
                    DocBlock::Paragraph(Paragraph::new(
                        "Prepared locally with Vellum Write",
                        ParagraphStyle::Subtitle,
                    )),
                    DocBlock::Paragraph(Paragraph::new("1. Overview", ParagraphStyle::Heading1)),
                    DocBlock::Paragraph(Paragraph::new(
                        "Summarize the objectives, key findings, and recommended actions for stakeholders.",
                        ParagraphStyle::Normal,
                    )),
                    DocBlock::Paragraph(Paragraph::new("2. Key Metrics", ParagraphStyle::Heading1)),
                    DocBlock::Table(DocTable {
                        rows: vec![
                            vec!["Metric".into(), "Target".into(), "Actual".into()],
                            vec!["Idle RAM".into(), "< 50 MB".into(), "Pending CI".into()],
                            vec!["Offline Mode".into(), "100%".into(), "100%".into()],
                        ],
                        header_row: true,
                    }),
                ];
                d
            }
            "letter" => {
                let mut d = Self::new("Business Letter");
                d.blocks = vec![
                    DocBlock::Paragraph(Paragraph::new(
                        "Sender Name\nStreet Address\nCity, State ZIP",
                        ParagraphStyle::Normal,
                    )),
                    DocBlock::Paragraph(Paragraph::new("Dear {{NAME}},", ParagraphStyle::Normal)),
                    DocBlock::Paragraph(Paragraph::new(
                        "Thank you for your interest in {{PROJECT}}. This letter was drafted offline using Vellum Write.",
                        ParagraphStyle::Normal,
                    )),
                    DocBlock::Paragraph(Paragraph::new(
                        "Sincerely,\nYour Name",
                        ParagraphStyle::Normal,
                    )),
                ];
                d
            }
            "resume" => {
                let mut d = Self::new("Resume");
                d.blocks = vec![
                    DocBlock::Paragraph(Paragraph::new("Your Name", ParagraphStyle::Title)),
                    DocBlock::Paragraph(Paragraph::new(
                        "Software Engineer  |  city@example.local",
                        ParagraphStyle::Subtitle,
                    )),
                    DocBlock::Paragraph(Paragraph::new("Experience", ParagraphStyle::Heading1)),
                    DocBlock::Paragraph(Paragraph::new(
                        "Senior Engineer — Organization (2023–Present)",
                        ParagraphStyle::Heading3,
                    )),
                    DocBlock::Paragraph(Paragraph::new(
                        "Built high-performance native Rust applications.",
                        ParagraphStyle::BulletItem,
                    )),
                    DocBlock::Paragraph(Paragraph::new("Education", ParagraphStyle::Heading1)),
                    DocBlock::Paragraph(Paragraph::new(
                        "B.S. in Computer Science",
                        ParagraphStyle::Normal,
                    )),
                ];
                d
            }
            "meeting" => {
                let mut d = Self::new("Meeting Notes");
                d.blocks = vec![
                    DocBlock::Paragraph(Paragraph::new("Team Sync Notes", ParagraphStyle::Title)),
                    DocBlock::Paragraph(Paragraph::new("Agenda", ParagraphStyle::Heading2)),
                    DocBlock::Paragraph(Paragraph::new(
                        "Review milestones and blockers",
                        ParagraphStyle::BulletItem,
                    )),
                    DocBlock::Paragraph(Paragraph::new("Action Items", ParagraphStyle::Heading2)),
                    DocBlock::Paragraph(Paragraph::new(
                        "Finalize release checklist",
                        ParagraphStyle::NumberedItem,
                    )),
                ];
                d
            }
            _ => Self::new("Untitled Document"),
        }
    }

    pub fn generate_toc(&self) -> Vec<TocEntry> {
        let mut entries = Vec::new();
        let mut words_seen = 0usize;
        let mut extra_pts = 0.0f32;
        let mut page = 1usize;
        let (_, mut h) = self.page_size.dimensions_pt();
        if self.orientation == PageOrientation::Landscape {
            h = self.page_size.dimensions_pt().0;
        }
        let usable_h = (h - self.margins.top_pt - self.margins.bottom_pt - 24.0).max(200.0);

        for (idx, block) in self.blocks.iter().enumerate() {
            match block {
                DocBlock::PageBreak => {
                    page += 1;
                    words_seen = 0;
                    extra_pts = 0.0;
                }
                DocBlock::Paragraph(p) => {
                    let est_offset = (words_seen / 350) + (extra_pts / usable_h) as usize;
                    let t = p.effective_text();
                    if let Some(level) = p.style.heading_level() {
                        entries.push(TocEntry {
                            level,
                            title: t.clone(),
                            block_index: idx,
                            estimated_page: page + est_offset,
                        });
                    }
                    words_seen += t.split_whitespace().count();
                }
                DocBlock::Table(t) => {
                    extra_pts += t.rows.len() as f32 * 19.5 + 10.0;
                }
                DocBlock::Image(img) => {
                    extra_pts += img.height_pt.min(180.0) + 12.0;
                }
                DocBlock::Chart(_) => {
                    extra_pts += 174.0;
                }
            }
        }
        entries
    }

    pub fn add_comment(&mut self, block_index: usize, text: impl Into<String>) {
        let _ = self.add_comment_with_range(block_index, None, text);
    }

    pub fn record_revision(&mut self, block_index: usize, old_text: String, new_text: String) {
        if old_text == new_text {
            return;
        }
        let kind = if new_text.len() > old_text.len() {
            RevisionKind::Insert
        } else if new_text.len() < old_text.len() {
            RevisionKind::Delete
        } else {
            RevisionKind::Replace
        };
        self.revisions.push(Revision {
            id: vellum_core::next_id(),
            block_index,
            kind,
            author: self.author.clone(),
            old_text,
            new_text,
            accepted: None,
        });
    }

    pub fn accept_revision(&mut self, rev_id: u64) {
        if let Some(rev) = self.revisions.iter_mut().find(|r| r.id == rev_id) {
            rev.accepted = Some(true);
        }
    }

    /// Rejects a revision only if the paragraph still matches `new_text`, avoiding clobbering later edits.
    /// Returns `true` when cleanly reverted, `false` if missing or superseded by later edits.
    pub fn reject_revision_safe(&mut self, rev_id: u64) -> bool {
        let target = self
            .revisions
            .iter()
            .find(|r| r.id == rev_id)
            .map(|r| (r.block_index, r.old_text.clone(), r.new_text.clone()));
        let Some((bi, old, expected_new)) = target else {
            return false;
        };
        let reverted = if let Some(DocBlock::Paragraph(p)) = self.blocks.get_mut(bi) {
            if p.effective_text() == expected_new {
                p.set_text(old);
                true
            } else {
                false
            }
        } else {
            false
        };
        if reverted && let Some(rev) = self.revisions.iter_mut().find(|r| r.id == rev_id) {
            rev.accepted = Some(false);
        }
        reverted
    }

    pub fn reject_revision(&mut self, rev_id: u64) {
        let _ = self.reject_revision_safe(rev_id);
    }

    /// Replaces `{{KEY}}` placeholders across metadata, headers, footers, footnotes,
    /// paragraphs, tables, image captions, and chart titles for offline mail merge.
    pub fn mail_merge(&self, fields: &[(&str, &str)]) -> Document {
        let apply = |s: &mut String| {
            for (k, v) in fields {
                let token = format!("{{{{{k}}}}}");
                if s.contains(&token) {
                    *s = s.replace(&token, v);
                }
            }
        };
        let mut merged = self.clone();
        apply(&mut merged.title);
        apply(&mut merged.header_text);
        apply(&mut merged.footer_text);
        for note in &mut merged.footnotes {
            apply(&mut note.text);
        }
        for block in &mut merged.blocks {
            match block {
                DocBlock::Paragraph(p) => {
                    if !p.spans.is_empty() {
                        for sp in &mut p.spans {
                            apply(&mut sp.text);
                        }
                        p.sync_text_from_spans();
                    } else {
                        apply(&mut p.text);
                    }
                }
                DocBlock::Table(t) => {
                    for row in &mut t.rows {
                        for cell in row {
                            apply(cell);
                        }
                    }
                }
                DocBlock::Image(img) => {
                    apply(&mut img.caption);
                }
                DocBlock::Chart(c) => {
                    apply(&mut c.title);
                }
                DocBlock::PageBreak => {}
            }
        }
        merged
    }

    /// Compares two documents paragraph-by-paragraph and returns differing lines.
    pub fn diff_paragraphs(&self, other: &Document) -> Vec<(usize, String, String)> {
        let max_len = self.blocks.len().max(other.blocks.len());
        let mut diffs = Vec::new();
        for i in 0..max_len {
            let a = match self.blocks.get(i) {
                Some(DocBlock::Paragraph(p)) => p.effective_text(),
                _ => String::new(),
            };
            let b = match other.blocks.get(i) {
                Some(DocBlock::Paragraph(p)) => p.effective_text(),
                _ => String::new(),
            };
            if a != b {
                diffs.push((i, a, b));
            }
        }
        diffs
    }

    /// Lightweight offline grammar & style linter.
    pub fn lint_grammar(&self) -> Vec<GrammarIssue> {
        let mut issues = Vec::new();
        for (bi, block) in self.blocks.iter().enumerate() {
            let DocBlock::Paragraph(p) = block else {
                continue;
            };
            let text = p.effective_text();
            if text.contains("  ") {
                issues.push(GrammarIssue {
                    block_index: bi,
                    kind: "Spacing".into(),
                    message: "Double space detected.".into(),
                });
            }
            let words: Vec<&str> = text.split_whitespace().collect();
            for pair in words.windows(2) {
                let a = pair[0].trim_matches(|c: char| !c.is_alphanumeric());
                let b = pair[1].trim_matches(|c: char| !c.is_alphanumeric());
                if a.len() > 1 && a.eq_ignore_ascii_case(b) {
                    issues.push(GrammarIssue {
                        block_index: bi,
                        kind: "Repeated word".into(),
                        message: format!("Repeated word '{a}'."),
                    });
                }
            }
            if words.len() > 40 {
                issues.push(GrammarIssue {
                    block_index: bi,
                    kind: "Readability".into(),
                    message: format!(
                        "Long paragraph ({} words); consider splitting.",
                        words.len()
                    ),
                });
            }
        }
        issues
    }

    pub fn stats(&self) -> DocStats {
        let mut words = 0usize;
        let mut chars = 0usize;
        let mut chars_no_ws = 0usize;
        let mut paragraphs = 0usize;
        let mut tables = 0usize;
        let mut page_breaks = 0usize;
        let mut section_words = 0usize;
        let mut section_pages = 0usize;

        for block in &self.blocks {
            match block {
                DocBlock::PageBreak => {
                    section_pages += (section_words / 350) + 1;
                    section_words = 0;
                    page_breaks += 1;
                }
                DocBlock::Paragraph(p) => {
                    let t = p.effective_text();
                    let wc = t.split_whitespace().count();
                    paragraphs += 1;
                    words += wc;
                    section_words += wc;
                    chars += t.chars().count();
                    chars_no_ws += t.chars().filter(|c| !c.is_whitespace()).count();
                }
                DocBlock::Table(t) => {
                    tables += 1;
                    for row in &t.rows {
                        for cell in row {
                            let wc = cell.split_whitespace().count();
                            words += wc;
                            section_words += wc;
                            chars += cell.chars().count();
                            chars_no_ws += cell.chars().filter(|c| !c.is_whitespace()).count();
                        }
                    }
                }
                _ => {}
            }
        }
        let estimated_pages = if words == 0 && tables == 0 && page_breaks == 0 {
            0
        } else {
            section_pages + (section_words / 350) + 1
        };
        let reading_time_minutes = if words == 0 {
            0
        } else {
            ((words as f32) / 225.0).ceil() as usize
        };
        DocStats {
            words,
            characters: chars,
            characters_no_spaces: chars_no_ws,
            paragraphs,
            tables,
            estimated_pages,
            reading_time_minutes,
        }
    }

    pub fn find(&self, query: &str, case_sensitive: bool) -> Vec<(usize, usize, usize)> {
        let mut hits = Vec::new();
        for (bi, block) in self.blocks.iter().enumerate() {
            if let DocBlock::Paragraph(p) = block {
                let text = p.effective_text();
                for (s, e) in find_all_matches(&text, query, case_sensitive) {
                    hits.push((bi, s, e));
                }
            }
        }
        hits
    }

    pub fn replace_all(&mut self, query: &str, replacement: &str, case_sensitive: bool) -> usize {
        if query.is_empty() {
            return 0;
        }
        let mut total = 0usize;
        for block in &mut self.blocks {
            if let DocBlock::Paragraph(p) = block {
                if !p.spans.is_empty() {
                    let full = p.effective_text();
                    let matches = find_all_matches(&full, query, case_sensitive);
                    if matches.is_empty() {
                        continue;
                    }
                    let mut span_ranges = Vec::with_capacity(p.spans.len());
                    let mut cursor = 0usize;
                    for sp in &p.spans {
                        let next = cursor + sp.text.len();
                        span_ranges.push((cursor, next));
                        cursor = next;
                    }
                    let crosses_boundary = matches
                        .iter()
                        .any(|&(ms, me)| !span_ranges.iter().any(|&(ss, se)| ms >= ss && me <= se));
                    if crosses_boundary {
                        p.set_text(replace_matches(&full, &matches, replacement));
                        total += matches.len();
                    } else {
                        for sp in &mut p.spans {
                            let sp_matches = find_all_matches(&sp.text, query, case_sensitive);
                            if !sp_matches.is_empty() {
                                sp.text = replace_matches(&sp.text, &sp_matches, replacement);
                                total += sp_matches.len();
                            }
                        }
                        p.sync_text_from_spans();
                    }
                } else {
                    let matches = find_all_matches(&p.text, query, case_sensitive);
                    if !matches.is_empty() {
                        p.text = replace_matches(&p.text, &matches, replacement);
                        total += matches.len();
                    }
                }
            }
        }
        total
    }

    fn paragraph_to_plain(p: &Paragraph, num_idx: &mut usize) -> PlainParagraph {
        let mut text = p.effective_text();
        let heading_level = match p.style {
            ParagraphStyle::Title => Some(0),
            ParagraphStyle::Heading1 => Some(1),
            ParagraphStyle::Heading2 => Some(2),
            ParagraphStyle::Heading3 => Some(3),
            _ => None,
        };
        let is_list_item = matches!(
            p.style,
            ParagraphStyle::BulletItem | ParagraphStyle::NumberedItem
        );
        let mut runs: Vec<RichRun> = p
            .spans
            .iter()
            .map(|s| RichRun {
                text: s.text.clone(),
                bold: s.bold,
                italic: s.italic,
                underline: s.underline,
                color: s.color,
                font_size_pt: s.font_size_pt,
                hyperlink: s.hyperlink.clone(),
            })
            .collect();
        match p.style {
            ParagraphStyle::NumberedItem => {
                *num_idx += 1;
                if strip_numbered_prefix(&text).is_none() {
                    let prefix = format!("{num_idx}. ");
                    text = format!("{prefix}{text}");
                    if !runs.is_empty() {
                        runs.insert(0, RichRun::plain(prefix));
                    }
                }
            }
            _ => {
                *num_idx = 0;
            }
        }
        PlainParagraph {
            text,
            heading_level,
            bold: p.bold,
            italic: p.italic,
            underline: p.underline,
            align: Some(p.align.to_ooxml().to_string()),
            is_list_item,
            runs,
        }
    }

    pub fn to_docx_package(&self) -> RichDocPackage {
        let mut pkg = RichDocPackage {
            title: Some(self.title.clone()),
            author: Some(self.author.clone()),
            header_text: (!self.header_text.is_empty()).then(|| self.header_text.clone()),
            footer_text: (!self.footer_text.is_empty()).then(|| self.footer_text.clone()),
            ..Default::default()
        };
        let mut num_idx = 0usize;
        for b in &self.blocks {
            match b {
                DocBlock::Paragraph(p) => {
                    pkg.paragraphs
                        .push(Self::paragraph_to_plain(p, &mut num_idx));
                }
                DocBlock::Table(t) => {
                    num_idx = 0;
                    pkg.tables.push(t.rows.clone());
                }
                DocBlock::Image(img) => {
                    num_idx = 0;
                    pkg.paragraphs
                        .push(PlainParagraph::body(format!("[Image: {}]", img.caption)));
                }
                DocBlock::Chart(c) => {
                    num_idx = 0;
                    pkg.paragraphs
                        .push(PlainParagraph::body(format!("[Chart: {}]", c.title)));
                }
                DocBlock::PageBreak => {
                    num_idx = 0;
                    pkg.paragraphs.push(PlainParagraph::body("---"));
                }
            }
        }
        pkg
    }

    /// Exports all blocks (including flattened table rows in order) for ODT/RTF/TXT export.
    pub fn to_plain_paragraphs(&self) -> Vec<PlainParagraph> {
        let mut out = Vec::new();
        let mut num_idx = 0usize;
        for b in &self.blocks {
            match b {
                DocBlock::Paragraph(p) => {
                    out.push(Self::paragraph_to_plain(p, &mut num_idx));
                }
                DocBlock::Table(t) => {
                    num_idx = 0;
                    for (ri, row) in t.rows.iter().enumerate() {
                        let mut p = PlainParagraph::body(row.join(" | "));
                        p.bold = t.header_row && ri == 0;
                        out.push(p);
                    }
                }
                DocBlock::Image(img) => {
                    num_idx = 0;
                    out.push(PlainParagraph::body(format!("[Image: {}]", img.caption)));
                }
                DocBlock::Chart(c) => {
                    num_idx = 0;
                    out.push(PlainParagraph::body(format!("[Chart: {}]", c.title)));
                }
                DocBlock::PageBreak => {
                    num_idx = 0;
                    out.push(PlainParagraph::body("---"));
                }
            }
        }
        out
    }

    /// Converts a `RichDocPackage` into a `Document` and also returns any package import warnings.
    pub fn from_docx_package_with_warnings(
        fallback_title: &str,
        pkg: RichDocPackage,
    ) -> (Self, Vec<String>) {
        let warnings = pkg.warnings;
        let mut doc = Self::new(pkg.title.as_deref().unwrap_or(fallback_title));
        if let Some(a) = pkg.author {
            doc.author = a;
        }
        if let Some(h) = pkg.header_text {
            doc.header_text = h;
        }
        if let Some(f) = pkg.footer_text {
            doc.footer_text = f;
        }
        doc.blocks = pkg
            .paragraphs
            .into_iter()
            .map(|p| {
                let mut text = p.text;
                let mut runs = p.runs;
                let style = if p.is_list_item {
                    if let Some((prefix_len, stripped)) = strip_numbered_prefix(&text) {
                        text = stripped.to_string();
                        trim_leading_bytes_from_runs(&mut runs, prefix_len);
                        ParagraphStyle::NumberedItem
                    } else {
                        ParagraphStyle::BulletItem
                    }
                } else {
                    match p.heading_level {
                        Some(0) => ParagraphStyle::Title,
                        Some(1) => ParagraphStyle::Heading1,
                        Some(2) => ParagraphStyle::Heading2,
                        Some(3) => ParagraphStyle::Heading3,
                        _ => ParagraphStyle::Normal,
                    }
                };
                let mut para = Paragraph::new(text, style);
                para.bold = p.bold || para.bold;
                para.italic = p.italic || para.italic;
                para.underline = p.underline;
                if let Some(al) = &p.align {
                    para.align = TextAlign::from_ooxml(al);
                }
                para.spans = runs
                    .into_iter()
                    .map(|r| TextSpan {
                        text: r.text,
                        bold: r.bold,
                        italic: r.italic,
                        underline: r.underline,
                        color: r.color,
                        font_size_pt: r.font_size_pt,
                        hyperlink: r.hyperlink,
                    })
                    .collect();
                para.sync_text_from_spans();
                DocBlock::Paragraph(para)
            })
            .collect();
        for rows in pkg.tables {
            doc.blocks.push(DocBlock::Table(DocTable {
                rows,
                header_row: true,
            }));
        }
        if doc.blocks.is_empty() {
            doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
                "",
                ParagraphStyle::Normal,
            )));
        }
        (doc, warnings)
    }

    pub fn from_docx_package(fallback_title: &str, pkg: RichDocPackage) -> Self {
        Self::from_docx_package_with_warnings(fallback_title, pkg).0
    }

    pub fn from_plain_paragraphs(title: &str, paras: Vec<PlainParagraph>) -> Self {
        Self::from_docx_package(
            title,
            RichDocPackage {
                paragraphs: paras,
                ..Default::default()
            },
        )
    }

    pub fn export_docx_bytes(&self) -> Result<Vec<u8>> {
        export_docx_package(&self.to_docx_package())
    }

    pub fn import_docx_bytes_with_warnings(
        title: &str,
        bytes: &[u8],
    ) -> Result<(Self, Vec<String>)> {
        Ok(Self::from_docx_package_with_warnings(
            title,
            import_docx_package(bytes)?,
        ))
    }

    pub fn import_docx_bytes(title: &str, bytes: &[u8]) -> Result<Self> {
        Ok(Self::import_docx_bytes_with_warnings(title, bytes)?.0)
    }

    pub fn export_odt_bytes(&self) -> Result<Vec<u8>> {
        export_odt(&self.to_plain_paragraphs())
    }

    pub fn import_odt_bytes(title: &str, bytes: &[u8]) -> Result<Self> {
        Ok(Self::from_plain_paragraphs(title, import_odt(bytes)?))
    }

    pub fn export_rtf_string(&self) -> String {
        export_rtf(&self.to_plain_paragraphs())
    }

    pub fn import_rtf_string(title: &str, rtf: &str) -> Self {
        Self::from_plain_paragraphs(title, import_rtf(rtf))
    }

    pub fn export_txt_string(&self) -> String {
        self.to_plain_paragraphs()
            .into_iter()
            .map(|p| p.text)
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub fn to_pdf(&self) -> PdfDocument {
        let (mut w, mut h) = self.page_size.dimensions_pt();
        if self.orientation == PageOrientation::Landscape {
            std::mem::swap(&mut w, &mut h);
        }
        let content_w = (w - self.margins.left_pt - self.margins.right_pt).max(100.0);
        let bottom_limit = h - self.margins.bottom_pt - 24.0;
        let top_y = self.margins.top_pt;
        let left_x = self.margins.left_pt;

        let mut pages = Vec::new();
        let mut page = PdfPage::new(w, h);
        let mut y = top_y;
        let mut num_idx = 0usize;
        let mut heading_bookmarks: Vec<(String, usize, f32)> = Vec::new();
        let mut pdf_links: Vec<(usize, f32, f32, f32, f32, String)> = Vec::new();

        for block in &self.blocks {
            match block {
                DocBlock::PageBreak => {
                    num_idx = 0;
                    pages.push(page);
                    page = PdfPage::new(w, h);
                    y = top_y;
                }
                DocBlock::Paragraph(p) => {
                    let is_heading = p.style.heading_level().is_some();
                    let prefix = match p.style {
                        ParagraphStyle::BulletItem => {
                            num_idx = 0;
                            "* ".to_string()
                        }
                        ParagraphStyle::NumberedItem => {
                            num_idx += 1;
                            format!("{num_idx}. ")
                        }
                        _ => {
                            num_idx = 0;
                            String::new()
                        }
                    };
                    let base_family = if p.style == ParagraphStyle::Code {
                        "Courier"
                    } else {
                        p.font_family.as_str()
                    };
                    let base_font = resolve_pdf_font(base_family, p.bold, p.italic);
                    let base_size = if p.font_size_pt.is_finite() && p.font_size_pt > 0.0 {
                        p.font_size_pt
                    } else {
                        11.0
                    };
                    let line_spacing = if p.line_spacing.is_finite() && p.line_spacing > 0.5 {
                        p.line_spacing
                    } else {
                        1.35
                    };

                    let mut fragments: Vec<StyledFragment> = Vec::new();
                    if !prefix.is_empty() {
                        fragments.push(StyledFragment {
                            text: prefix,
                            font: base_font,
                            size_pt: base_size,
                            color: p.color,
                            underline: p.underline,
                            strikethrough: p.strikethrough,
                            hyperlink: None,
                        });
                    }
                    if !p.spans.is_empty() {
                        for sp in &p.spans {
                            let sp_font = resolve_pdf_font(
                                base_family,
                                sp.bold || p.bold,
                                sp.italic || p.italic,
                            );
                            let sp_size = sp
                                .font_size_pt
                                .filter(|s| s.is_finite() && *s > 0.0)
                                .unwrap_or(base_size);
                            fragments.push(StyledFragment {
                                text: sp.text.clone(),
                                font: sp_font,
                                size_pt: sp_size,
                                color: sp.color.unwrap_or(p.color),
                                underline: sp.underline || p.underline,
                                strikethrough: p.strikethrough,
                                hyperlink: sp.hyperlink.clone().or_else(|| p.hyperlink.clone()),
                            });
                        }
                    } else {
                        fragments.push(StyledFragment {
                            text: p.effective_text(),
                            font: base_font,
                            size_pt: base_size,
                            color: p.color,
                            underline: p.underline,
                            strikethrough: p.strikethrough,
                            hyperlink: p.hyperlink.clone(),
                        });
                    }

                    let lines = wrap_styled_fragments(&fragments, content_w, base_size);
                    let max_line_step = lines
                        .iter()
                        .map(|l| l.max_size_pt * line_spacing)
                        .fold(base_size * line_spacing, f32::max);
                    // Keep headings paired with at least one following line when space is tight.
                    if is_heading && y + max_line_step * 2.0 > bottom_limit && y > top_y {
                        pages.push(page);
                        page = PdfPage::new(w, h);
                        y = top_y;
                    }
                    if is_heading {
                        let heading_title = p.effective_text();
                        if !heading_title.trim().is_empty() {
                            heading_bookmarks.push((heading_title, pages.len(), y));
                        }
                    }

                    for laid in lines {
                        let line_step = laid.max_size_pt * line_spacing;
                        if y + line_step > bottom_limit && y > top_y {
                            pages.push(page);
                            page = PdfPage::new(w, h);
                            y = top_y;
                        }
                        let page_idx = pages.len();
                        draw_styled_line(
                            &mut page,
                            &laid,
                            left_x,
                            y,
                            content_w,
                            p.align,
                            page_idx,
                            &mut pdf_links,
                        );
                        y += line_step;
                    }
                    y += p.space_after_pt.max(0.0);
                }
                DocBlock::Table(t) => {
                    num_idx = 0;
                    if t.rows.is_empty() {
                        continue;
                    }
                    let cols = t.rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                    let cw = content_w / cols as f32;
                    let col_widths = vec![cw; cols];
                    let fs = 9.5f32;
                    let row_h = fs + 10.0;
                    let mut row_cursor = 0usize;

                    // Ensure at least header + 1 row fit before starting on current page.
                    let min_rows = if t.header_row && t.rows.len() > 1 {
                        2.0
                    } else {
                        1.0
                    };
                    if y + row_h * min_rows > bottom_limit && y > top_y {
                        pages.push(page);
                        page = PdfPage::new(w, h);
                        y = top_y;
                    }

                    while row_cursor < t.rows.len() {
                        let avail_h = (bottom_limit - y).max(0.0);
                        let fit = (avail_h / row_h).floor().max(0.0) as usize;
                        if (fit == 0 || (t.header_row && row_cursor > 0 && fit < 2)) && y > top_y {
                            pages.push(page);
                            page = PdfPage::new(w, h);
                            y = top_y;
                            continue;
                        }
                        if t.header_row && row_cursor > 0 {
                            let take = fit.saturating_sub(1).max(1).min(t.rows.len() - row_cursor);
                            let mut chunk = Vec::with_capacity(take + 1);
                            chunk.push(t.rows[0].clone());
                            chunk.extend(t.rows[row_cursor..row_cursor + take].iter().cloned());
                            y = page.draw_table(left_x, y, &col_widths, &chunk, true, fs);
                            row_cursor += take;
                        } else {
                            let take = fit.max(1).min(t.rows.len() - row_cursor);
                            y = page.draw_table(
                                left_x,
                                y,
                                &col_widths,
                                &t.rows[row_cursor..row_cursor + take],
                                t.header_row && row_cursor == 0,
                                fs,
                            );
                            row_cursor += take;
                        }
                        if row_cursor < t.rows.len() && fit == 0 {
                            pages.push(page);
                            page = PdfPage::new(w, h);
                            y = top_y;
                        }
                    }
                    y += 10.0;
                }
                DocBlock::Chart(spec) => {
                    num_idx = 0;
                    if y + 174.0 > bottom_limit && y > top_y {
                        pages.push(page);
                        page = PdfPage::new(w, h);
                        y = top_y;
                    }
                    page.draw_chart(spec, left_x, y, content_w.min(460.0), 160.0);
                    y += 174.0;
                }
                DocBlock::Image(img) => {
                    num_idx = 0;
                    let img_h = img.height_pt.clamp(24.0, 180.0);
                    if y + img_h + 12.0 > bottom_limit && y > top_y {
                        pages.push(page);
                        page = PdfPage::new(w, h);
                        y = top_y;
                    }
                    page.stroke_rect(
                        left_x,
                        y,
                        img.width_pt.clamp(24.0, content_w),
                        img_h,
                        ColorRgba::rgb(160, 170, 180),
                        0.75,
                    );
                    page.draw_text(
                        &format!("[Image: {}]", img.caption),
                        left_x + 8.0,
                        y + 8.0,
                        PdfFont::HelveticaOblique,
                        9.0,
                        ColorRgba::rgb(100, 110, 120),
                    );
                    y += img_h + 12.0;
                }
            }
        }

        if !self.footnotes.is_empty() {
            let fn_header_h = 18.0f32;
            if y + fn_header_h + 14.0 > bottom_limit && y > top_y {
                pages.push(page);
                page = PdfPage::new(w, h);
                y = top_y;
            }
            y += 8.0;
            page.draw_line(
                left_x,
                y,
                left_x + (content_w * 0.35).min(180.0),
                y,
                ColorRgba::rgb(180, 188, 198),
                0.5,
            );
            y += 6.0;
            for note in &self.footnotes {
                let text = format!("{}. {}", note.number, note.text);
                let frags = [StyledFragment {
                    text,
                    font: PdfFont::Helvetica,
                    size_pt: 8.5,
                    color: ColorRgba::rgb(71, 85, 105),
                    underline: false,
                    strikethrough: false,
                    hyperlink: None,
                }];
                for laid in wrap_styled_fragments(&frags, content_w, 8.5) {
                    let step = laid.max_size_pt * 1.25;
                    if y + step > bottom_limit && y > top_y {
                        pages.push(page);
                        page = PdfPage::new(w, h);
                        y = top_y;
                    }
                    let page_idx = pages.len();
                    draw_styled_line(
                        &mut page,
                        &laid,
                        left_x,
                        y,
                        content_w,
                        TextAlign::Left,
                        page_idx,
                        &mut pdf_links,
                    );
                    y += step;
                }
            }
        }
        pages.push(page);

        let total = pages.len();
        let stats = self.stats();
        let mut pdf = PdfDocument::new(&self.title);
        pdf.author = self.author.clone();
        pdf.set_subject(format!("{} — {} words", self.title, stats.words));
        pdf.set_keywords("vellum, document, offline, write");
        pdf.set_creator("Vellum Write");
        for (i, mut p) in pages.into_iter().enumerate() {
            if self.show_page_numbers
                || !self.header_text.is_empty()
                || !self.footer_text.is_empty()
            {
                p.draw_header_footer(&self.header_text, &self.footer_text, i + 1, total);
            }
            pdf.add_page(p);
        }
        for (title, page_idx, y_top) in heading_bookmarks {
            pdf.add_bookmark(&title, page_idx, y_top);
        }
        for (page_idx, lx, ly, lw, lh, uri) in pdf_links {
            let _ = pdf.add_link(page_idx, lx, ly, lw, lh, &uri);
        }
        pdf
    }

    /// Exports the document to PDF with `FlateDecode` stream compression enabled
    /// and `/Outlines` bookmarks emitted for every heading.
    pub fn to_pdf_compressed(&self) -> PdfDocument {
        let mut pdf = self.to_pdf();
        pdf.set_compress_streams(true);
        pdf
    }
}

fn replace_matches(text: &str, matches: &[(usize, usize)], replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    for &(s, e) in matches {
        out.push_str(&text[last..s]);
        out.push_str(replacement);
        last = e;
    }
    out.push_str(&text[last..]);
    out
}

fn strip_numbered_prefix(text: &str) -> Option<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 || i + 1 >= bytes.len() {
        return None;
    }
    if (bytes[i] == b'.' || bytes[i] == b')') && bytes[i + 1] == b' ' {
        let len = i + 2;
        Some((len, &text[len..]))
    } else {
        None
    }
}

fn trim_leading_bytes_from_runs(runs: &mut Vec<RichRun>, mut to_trim: usize) {
    while to_trim > 0 && !runs.is_empty() {
        let run_len = runs[0].text.len();
        if run_len <= to_trim {
            to_trim -= run_len;
            runs.remove(0);
        } else {
            let mut cut = to_trim;
            while cut < run_len && !runs[0].text.is_char_boundary(cut) {
                cut += 1;
            }
            runs[0].text = runs[0].text[cut..].to_string();
            break;
        }
    }
}

fn resolve_pdf_font(family: &str, bold: bool, italic: bool) -> PdfFont {
    let lower = family.to_ascii_lowercase();
    if lower.contains("courier") || lower.contains("mono") {
        if bold {
            PdfFont::CourierBold
        } else if italic {
            PdfFont::CourierOblique
        } else {
            PdfFont::Courier
        }
    } else if lower.contains("times") || lower.contains("serif") {
        match (bold, italic) {
            (true, true) => PdfFont::TimesBoldItalic,
            (true, false) => PdfFont::TimesBold,
            (false, true) => PdfFont::TimesItalic,
            (false, false) => PdfFont::TimesRoman,
        }
    } else {
        match (bold, italic) {
            (true, true) => PdfFont::HelveticaBoldOblique,
            (true, false) => PdfFont::HelveticaBold,
            (false, true) => PdfFont::HelveticaOblique,
            (false, false) => PdfFont::Helvetica,
        }
    }
}

#[derive(Clone)]
struct StyledFragment {
    text: String,
    font: PdfFont,
    size_pt: f32,
    color: ColorRgba,
    underline: bool,
    strikethrough: bool,
    hyperlink: Option<String>,
}

struct StyledLine {
    fragments: Vec<StyledFragment>,
    width_pt: f32,
    max_size_pt: f32,
    ends_paragraph: bool,
}

fn split_fragment_to_width(
    frag: &StyledFragment,
    max_w: f32,
) -> (StyledFragment, Option<StyledFragment>) {
    let mut end = 0usize;
    let mut acc = 0.0f32;
    for (idx, ch) in frag.text.char_indices() {
        let mut buf = [0u8; 4];
        let cw = vellum_pdf::estimate_text_width(ch.encode_utf8(&mut buf), frag.font, frag.size_pt);
        if end > 0 && acc + cw > max_w {
            break;
        }
        acc += cw;
        end = idx + ch.len_utf8();
    }
    if end == 0 || end >= frag.text.len() {
        return (frag.clone(), None);
    }
    let (left, right) = frag.text.split_at(end);
    (
        StyledFragment {
            text: left.to_string(),
            ..frag.clone()
        },
        Some(StyledFragment {
            text: right.to_string(),
            ..frag.clone()
        }),
    )
}

fn merge_fragment(line: &mut Vec<StyledFragment>, frag: StyledFragment) {
    if let Some(last) = line.last_mut()
        && last.font == frag.font
        && (last.size_pt - frag.size_pt).abs() < 0.01
        && last.color == frag.color
        && last.underline == frag.underline
        && last.strikethrough == frag.strikethrough
        && last.hyperlink == frag.hyperlink
    {
        last.text.push_str(&frag.text);
        return;
    }
    line.push(frag);
}

fn wrap_styled_fragments(
    fragments: &[StyledFragment],
    max_width_pt: f32,
    default_size_pt: f32,
) -> Vec<StyledLine> {
    let effective_max = max_width_pt.max(default_size_pt.max(8.0));
    let mut tokens: Vec<StyledFragment> = Vec::new();
    for f in fragments {
        let mut start = 0usize;
        let bytes = f.text.as_bytes();
        while start < bytes.len() {
            if bytes[start] == b'\n' {
                tokens.push(StyledFragment {
                    text: "\n".to_string(),
                    ..f.clone()
                });
                start += 1;
            } else if bytes[start].is_ascii_whitespace() {
                let mut end = start;
                while end < bytes.len() && bytes[end].is_ascii_whitespace() && bytes[end] != b'\n' {
                    end += 1;
                }
                tokens.push(StyledFragment {
                    text: f.text[start..end].to_string(),
                    ..f.clone()
                });
                start = end;
            } else {
                let mut end = start;
                while end < bytes.len() && !bytes[end].is_ascii_whitespace() {
                    end += 1;
                }
                tokens.push(StyledFragment {
                    text: f.text[start..end].to_string(),
                    ..f.clone()
                });
                start = end;
            }
        }
    }

    let mut lines: Vec<StyledLine> = Vec::new();
    let mut cur: Vec<StyledFragment> = Vec::new();
    let mut cur_w = 0.0f32;
    let mut cur_max_sz = default_size_pt;
    let mut pending_ws: Vec<StyledFragment> = Vec::new();

    let flush_line = |lines: &mut Vec<StyledLine>,
                      cur: &mut Vec<StyledFragment>,
                      cur_w: &mut f32,
                      cur_max_sz: &mut f32,
                      ends_paragraph: bool| {
        lines.push(StyledLine {
            fragments: std::mem::take(cur),
            width_pt: *cur_w,
            max_size_pt: *cur_max_sz,
            ends_paragraph,
        });
        *cur_w = 0.0;
        *cur_max_sz = default_size_pt;
    };

    for tok in tokens {
        if tok.text == "\n" {
            pending_ws.clear();
            flush_line(&mut lines, &mut cur, &mut cur_w, &mut cur_max_sz, true);
            continue;
        }
        if tok.text.chars().all(|c| c.is_whitespace()) {
            if !cur.is_empty() {
                pending_ws.push(tok);
            }
            continue;
        }

        let ws_w: f32 = pending_ws
            .iter()
            .map(|w| vellum_pdf::estimate_text_width(&w.text, w.font, w.size_pt))
            .sum();
        let tok_w = vellum_pdf::estimate_text_width(&tok.text, tok.font, tok.size_pt);

        if !cur.is_empty() && cur_w + ws_w + tok_w > effective_max {
            pending_ws.clear();
            flush_line(&mut lines, &mut cur, &mut cur_w, &mut cur_max_sz, false);
        }

        if !cur.is_empty() && !pending_ws.is_empty() {
            for ws in pending_ws.drain(..) {
                let w = vellum_pdf::estimate_text_width(&ws.text, ws.font, ws.size_pt);
                cur_w += w;
                cur_max_sz = cur_max_sz.max(ws.size_pt);
                merge_fragment(&mut cur, ws);
            }
        } else {
            pending_ws.clear();
        }

        if tok_w <= effective_max {
            cur_w += tok_w;
            cur_max_sz = cur_max_sz.max(tok.size_pt);
            merge_fragment(&mut cur, tok);
        } else {
            let mut rem = Some(tok);
            while let Some(part) = rem {
                let avail = (effective_max - cur_w).max(part.size_pt * 0.6);
                let (head, tail) = split_fragment_to_width(&part, avail);
                let hw = vellum_pdf::estimate_text_width(&head.text, head.font, head.size_pt);
                cur_w += hw;
                cur_max_sz = cur_max_sz.max(head.size_pt);
                merge_fragment(&mut cur, head);
                if tail.is_some() {
                    flush_line(&mut lines, &mut cur, &mut cur_w, &mut cur_max_sz, false);
                }
                rem = tail;
            }
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        flush_line(&mut lines, &mut cur, &mut cur_w, &mut cur_max_sz, true);
    }
    lines
}

#[allow(clippy::too_many_arguments)]
fn draw_styled_line(
    page: &mut PdfPage,
    line: &StyledLine,
    left_x: f32,
    y_top: f32,
    content_w: f32,
    align: TextAlign,
    page_idx: usize,
    pdf_links: &mut Vec<(usize, f32, f32, f32, f32, String)>,
) {
    if line.fragments.is_empty() {
        return;
    }

    if align == TextAlign::Justify && !line.ends_paragraph && line.width_pt < content_w {
        let mut word_pieces: Vec<StyledFragment> = Vec::new();
        let mut words_total_w = 0.0f32;
        for f in &line.fragments {
            let mut start = 0usize;
            let bytes = f.text.as_bytes();
            while start < bytes.len() {
                if bytes[start].is_ascii_whitespace() {
                    start += 1;
                    continue;
                }
                let mut end = start;
                while end < bytes.len() && !bytes[end].is_ascii_whitespace() {
                    end += 1;
                }
                let piece = StyledFragment {
                    text: f.text[start..end].to_string(),
                    ..f.clone()
                };
                words_total_w +=
                    vellum_pdf::estimate_text_width(&piece.text, piece.font, piece.size_pt);
                word_pieces.push(piece);
                start = end;
            }
        }
        if word_pieces.len() >= 2 {
            let gap = ((content_w - words_total_w) / (word_pieces.len() - 1) as f32).max(0.0);
            let mut cx = left_x;
            for piece in &word_pieces {
                let pw = vellum_pdf::estimate_text_width(&piece.text, piece.font, piece.size_pt);
                page.draw_text(
                    &piece.text,
                    cx,
                    y_top,
                    piece.font,
                    piece.size_pt,
                    piece.color,
                );
                let deco_w = (piece.size_pt * 0.06).clamp(0.5, 1.5);
                if piece.underline {
                    let uy = y_top + piece.size_pt * 1.05;
                    page.draw_line(cx, uy, cx + pw, uy, piece.color, deco_w);
                }
                if piece.strikethrough {
                    let sy = y_top + piece.size_pt * 0.58;
                    page.draw_line(cx, sy, cx + pw, sy, piece.color, deco_w);
                }
                if let Some(url) = &piece.hyperlink
                    && pw > 0.0
                {
                    pdf_links.push((page_idx, cx, y_top, pw, piece.size_pt * 1.2, url.clone()));
                }
                cx += pw + gap;
            }
            return;
        }
    }

    let mut cx = match align {
        TextAlign::Left | TextAlign::Justify => left_x,
        TextAlign::Center => left_x + (content_w - line.width_pt).max(0.0) * 0.5,
        TextAlign::Right => left_x + (content_w - line.width_pt).max(0.0),
    };
    for frag in &line.fragments {
        let fw = vellum_pdf::estimate_text_width(&frag.text, frag.font, frag.size_pt);
        page.draw_text(&frag.text, cx, y_top, frag.font, frag.size_pt, frag.color);
        let deco_w = (frag.size_pt * 0.06).clamp(0.5, 1.5);
        if frag.underline {
            let uy = y_top + frag.size_pt * 1.05;
            page.draw_line(cx, uy, cx + fw, uy, frag.color, deco_w);
        }
        if frag.strikethrough {
            let sy = y_top + frag.size_pt * 0.58;
            page.draw_line(cx, sy, cx + fw, sy, frag.color, deco_w);
        }
        if let Some(url) = &frag.hyperlink
            && fw > 0.0
        {
            pdf_links.push((page_idx, cx, y_top, fw, frag.size_pt * 1.2, url.clone()));
        }
        cx += fw;
    }
}

/// Compact embedded English spellchecker with Levenshtein suggestions,
/// contraction/possessive handling, and user/ignored dictionaries.
pub struct SpellChecker {
    dict: HashSet<&'static str>,
    custom_words: HashSet<String>,
    ignored_words: HashSet<String>,
}

impl Default for SpellChecker {
    fn default() -> Self {
        Self::new()
    }
}

impl SpellChecker {
    pub fn new() -> Self {
        const WORDS: &[&str] = &[
            "a",
            "about",
            "above",
            "access",
            "account",
            "action",
            "active",
            "add",
            "address",
            "after",
            "again",
            "all",
            "allow",
            "also",
            "always",
            "an",
            "analysis",
            "and",
            "another",
            "any",
            "app",
            "application",
            "applications",
            "are",
            "area",
            "around",
            "as",
            "ask",
            "at",
            "available",
            "average",
            "back",
            "backup",
            "base",
            "basic",
            "be",
            "because",
            "been",
            "before",
            "begin",
            "below",
            "best",
            "between",
            "binary",
            "block",
            "body",
            "both",
            "build",
            "built",
            "business",
            "but",
            "by",
            "calendar",
            "call",
            "can",
            "case",
            "cell",
            "center",
            "change",
            "chart",
            "check",
            "clean",
            "clear",
            "click",
            "close",
            "cloud",
            "code",
            "color",
            "column",
            "columns",
            "common",
            "company",
            "compare",
            "complete",
            "compressed",
            "computer",
            "config",
            "content",
            "control",
            "copy",
            "core",
            "cost",
            "count",
            "cpu",
            "create",
            "created",
            "custom",
            "dark",
            "data",
            "database",
            "date",
            "day",
            "default",
            "delete",
            "design",
            "desktop",
            "detail",
            "diagram",
            "disk",
            "document",
            "documents",
            "done",
            "draft",
            "draw",
            "each",
            "edit",
            "editor",
            "email",
            "empty",
            "enable",
            "end",
            "engine",
            "error",
            "even",
            "every",
            "example",
            "export",
            "fast",
            "feature",
            "features",
            "field",
            "file",
            "files",
            "filter",
            "final",
            "find",
            "first",
            "flow",
            "folder",
            "font",
            "footer",
            "for",
            "form",
            "format",
            "formula",
            "formulas",
            "found",
            "free",
            "from",
            "full",
            "fully",
            "function",
            "general",
            "get",
            "give",
            "go",
            "goal",
            "good",
            "grid",
            "group",
            "guide",
            "has",
            "have",
            "header",
            "heading",
            "help",
            "here",
            "high",
            "history",
            "home",
            "how",
            "icon",
            "if",
            "image",
            "import",
            "in",
            "include",
            "index",
            "info",
            "input",
            "insert",
            "install",
            "into",
            "is",
            "it",
            "item",
            "items",
            "its",
            "join",
            "key",
            "know",
            "label",
            "large",
            "last",
            "layout",
            "left",
            "letter",
            "level",
            "license",
            "light",
            "like",
            "line",
            "link",
            "list",
            "load",
            "local",
            "locally",
            "log",
            "long",
            "look",
            "low",
            "mail",
            "main",
            "make",
            "manage",
            "manager",
            "many",
            "margin",
            "match",
            "max",
            "may",
            "mean",
            "measure",
            "measured",
            "meeting",
            "memory",
            "menu",
            "message",
            "metric",
            "metrics",
            "min",
            "mode",
            "model",
            "modern",
            "month",
            "more",
            "most",
            "move",
            "much",
            "multi",
            "multiple",
            "must",
            "name",
            "native",
            "need",
            "network",
            "new",
            "next",
            "no",
            "node",
            "normal",
            "not",
            "note",
            "notes",
            "now",
            "number",
            "object",
            "offline",
            "of",
            "office",
            "on",
            "one",
            "only",
            "open",
            "option",
            "options",
            "or",
            "order",
            "other",
            "our",
            "out",
            "output",
            "over",
            "overview",
            "page",
            "pages",
            "panel",
            "paragraph",
            "part",
            "path",
            "pdf",
            "people",
            "performance",
            "plan",
            "please",
            "point",
            "position",
            "power",
            "prepare",
            "prepared",
            "presentation",
            "press",
            "print",
            "privacy",
            "process",
            "product",
            "project",
            "public",
            "publish",
            "query",
            "quick",
            "ram",
            "range",
            "read",
            "ready",
            "real",
            "record",
            "records",
            "redo",
            "reference",
            "release",
            "remove",
            "rename",
            "render",
            "replace",
            "report",
            "reports",
            "request",
            "required",
            "result",
            "results",
            "resume",
            "return",
            "review",
            "right",
            "row",
            "rows",
            "rule",
            "run",
            "rust",
            "safe",
            "same",
            "save",
            "saved",
            "scale",
            "schema",
            "screen",
            "search",
            "section",
            "security",
            "see",
            "select",
            "selected",
            "send",
            "server",
            "service",
            "set",
            "settings",
            "shape",
            "share",
            "sheet",
            "short",
            "show",
            "side",
            "simple",
            "single",
            "size",
            "slide",
            "slides",
            "small",
            "so",
            "software",
            "some",
            "sort",
            "source",
            "space",
            "spell",
            "spreadsheet",
            "start",
            "state",
            "status",
            "step",
            "stop",
            "storage",
            "store",
            "stored",
            "string",
            "structure",
            "style",
            "styles",
            "suite",
            "sum",
            "summary",
            "support",
            "sync",
            "system",
            "tab",
            "table",
            "tables",
            "tag",
            "task",
            "tasks",
            "team",
            "template",
            "templates",
            "test",
            "tests",
            "text",
            "than",
            "thank",
            "that",
            "the",
            "their",
            "them",
            "theme",
            "then",
            "there",
            "these",
            "they",
            "thing",
            "this",
            "those",
            "through",
            "time",
            "title",
            "to",
            "today",
            "tool",
            "toolbar",
            "tools",
            "top",
            "total",
            "tree",
            "true",
            "try",
            "type",
            "undo",
            "unit",
            "update",
            "use",
            "used",
            "user",
            "using",
            "validation",
            "value",
            "values",
            "vellum",
            "version",
            "very",
            "view",
            "want",
            "way",
            "we",
            "web",
            "week",
            "well",
            "what",
            "when",
            "where",
            "which",
            "while",
            "who",
            "why",
            "width",
            "will",
            "window",
            "with",
            "without",
            "word",
            "words",
            "work",
            "workflow",
            "workspace",
            "write",
            "xml",
            "year",
            "yes",
            "you",
            "your",
            "zero",
            "could",
            "fail",
            "just",
            "should",
            "think",
            "would",
            "wrong",
            "zip",
            "aren't",
            "can't",
            "couldn't",
            "didn't",
            "doesn't",
            "don't",
            "hadn't",
            "hasn't",
            "haven't",
            "he'd",
            "he'll",
            "he's",
            "i'd",
            "i'll",
            "i'm",
            "i've",
            "isn't",
            "it'd",
            "it'll",
            "it's",
            "let's",
            "mustn't",
            "she'd",
            "she'll",
            "she's",
            "shouldn't",
            "that's",
            "there's",
            "they'd",
            "they'll",
            "they're",
            "they've",
            "wasn't",
            "we'd",
            "we'll",
            "we're",
            "we've",
            "weren't",
            "what's",
            "where's",
            "who's",
            "won't",
            "wouldn't",
            "you'd",
            "you'll",
            "you're",
            "you've",
        ];
        Self {
            dict: WORDS.iter().copied().collect(),
            custom_words: HashSet::new(),
            ignored_words: HashSet::new(),
        }
    }

    fn normalize_word(word: &str) -> String {
        word.replace('\u{2019}', "'")
            .trim_matches(|c: char| !c.is_ascii_alphabetic() && c != '\'')
            .to_lowercase()
    }

    pub fn add_custom_word(&mut self, word: impl Into<String>) {
        let norm = Self::normalize_word(&word.into());
        if !norm.is_empty() {
            self.ignored_words.remove(&norm);
            self.custom_words.insert(norm);
        }
    }

    pub fn ignore_word(&mut self, word: impl Into<String>) {
        let norm = Self::normalize_word(&word.into());
        if !norm.is_empty() {
            self.ignored_words.insert(norm);
        }
    }

    pub fn custom_words(&self) -> &HashSet<String> {
        &self.custom_words
    }

    fn contains_stem(&self, stem: &str, extra_custom: Option<&HashSet<String>>) -> bool {
        self.dict.contains(stem)
            || self.custom_words.contains(stem)
            || self.ignored_words.contains(stem)
            || extra_custom.is_some_and(|c| c.contains(stem))
    }

    pub fn is_correct_with_custom(&self, word: &str, custom: &HashSet<String>) -> bool {
        let clean = Self::normalize_word(word);
        let stripped = clean.trim_matches('\'');
        if stripped.len() <= 1 {
            return true;
        }
        if self.contains_stem(stripped, Some(custom)) {
            return true;
        }
        if let Some(stem) = stripped.strip_suffix("'s")
            && (stem.len() <= 1 || self.contains_stem(stem, Some(custom)))
        {
            return true;
        }
        false
    }

    pub fn is_correct(&self, word: &str) -> bool {
        let clean = Self::normalize_word(word);
        let stripped = clean.trim_matches('\'');
        if stripped.len() <= 1 {
            return true;
        }
        if self.contains_stem(stripped, None) {
            return true;
        }
        if let Some(stem) = stripped.strip_suffix("'s")
            && (stem.len() <= 1 || self.contains_stem(stem, None))
        {
            return true;
        }
        false
    }

    pub fn suggestions(&self, word: &str, max: usize) -> Vec<String> {
        let target = Self::normalize_word(word);
        let mut candidates: Vec<(usize, String)> = self
            .dict
            .iter()
            .copied()
            .map(|w| (levenshtein(&target, w), w.to_string()))
            .chain(
                self.custom_words
                    .iter()
                    .map(|w| (levenshtein(&target, w), w.clone())),
            )
            .filter(|(d, _)| *d <= 2)
            .collect();
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        candidates.dedup_by(|a, b| a.1 == b.1);
        candidates.into_iter().take(max).map(|(_, w)| w).collect()
    }

    pub fn find_misspelled<'a>(&self, text: &'a str) -> Vec<&'a str> {
        text.split(|c: char| !c.is_ascii_alphabetic() && c != '\'' && c != '\u{2019}')
            .map(|w| w.trim_matches(|c: char| c == '\'' || c == '\u{2019}'))
            .filter(|w| w.len() > 2 && !self.is_correct(w))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toc_mail_merge_revisions_comments_grammar_and_docx() {
        let doc = Document::from_template("report");
        let toc = doc.generate_toc();
        assert!(toc.len() >= 2);

        let mut letter = Document::from_template("letter");
        let merged = letter.mail_merge(&[("NAME", "Asha"), ("PROJECT", "Vellum")]);
        assert!(merged.export_txt_string().contains("Dear Asha,"));
        assert!(merged.export_txt_string().contains("Vellum"));

        letter.add_comment(1, "Verify greeting");
        assert_eq!(letter.comments.len(), 1);
        letter.blocks[0] = DocBlock::Paragraph(Paragraph::new("New", ParagraphStyle::Normal));
        letter.record_revision(0, "Old".into(), "New".into());
        assert_eq!(letter.revisions.len(), 1);
        let rev_id = letter.revisions[0].id;
        letter.reject_revision(rev_id);
        assert_eq!(letter.revisions[0].accepted, Some(false));
        if let DocBlock::Paragraph(p) = &letter.blocks[0] {
            assert_eq!(p.text, "Old");
        } else {
            panic!("expected paragraph");
        }

        letter.blocks.push(DocBlock::Paragraph(Paragraph::new(
            "the the quick  brown fox",
            ParagraphStyle::Normal,
        )));
        let lint = letter.lint_grammar();
        assert!(lint.len() >= 2);

        let docx = doc.export_docx_bytes().unwrap();
        let back = Document::import_docx_bytes("Report", &docx).unwrap();
        assert!(back.blocks.iter().any(|b| matches!(b, DocBlock::Table(_))));
    }

    #[test]
    fn text_and_spans_stay_synced_in_find_replace_and_set_text() {
        let mut doc = Document::new("Spans");
        let mut p = Paragraph::new("stale raw text", ParagraphStyle::Normal);
        p.spans = vec![
            TextSpan {
                text: "Hello ".into(),
                bold: true,
                italic: false,
                underline: false,
                color: Some(ColorRgba::ACCENT_BLUE),
                font_size_pt: None,
                hyperlink: None,
            },
            TextSpan {
                text: "World!".into(),
                bold: false,
                italic: true,
                underline: false,
                color: None,
                font_size_pt: None,
                hyperlink: None,
            },
        ];
        doc.blocks = vec![DocBlock::Paragraph(p)];

        assert_eq!(doc.find("World", false).len(), 1);
        assert!(doc.find("stale", false).is_empty());

        // Within-span replacement preserves inline formatting and syncs p.text.
        assert_eq!(doc.replace_all("World", "Vellum", false), 1);
        if let DocBlock::Paragraph(para) = &doc.blocks[0] {
            assert_eq!(para.text, "Hello Vellum!");
            assert_eq!(para.effective_text(), "Hello Vellum!");
            assert_eq!(para.spans.len(), 2);
            assert!(para.spans[0].bold);
            assert!(para.spans[1].italic);
        }

        // Cross-span replacement flattens cleanly with no desync.
        assert_eq!(doc.replace_all("Hello Vellum", "Hi Rust", true), 1);
        if let DocBlock::Paragraph(para) = &doc.blocks[0] {
            assert_eq!(para.text, "Hi Rust!");
            assert_eq!(para.effective_text(), "Hi Rust!");
            assert!(para.spans.is_empty());
        }

        if let DocBlock::Paragraph(para) = &mut doc.blocks[0] {
            para.spans.push(TextSpan::plain("extra"));
            para.set_text("Reset".into());
            assert_eq!(para.text, "Reset");
            assert_eq!(para.effective_text(), "Reset");
            assert!(para.spans.is_empty());
        }
    }

    #[test]
    fn docx_warnings_title_lists_and_plain_table_export() {
        let mut pkg = RichDocPackage {
            title: Some("Imported".into()),
            warnings: vec!["Comments skipped".into(), "Media skipped".into()],
            ..Default::default()
        };
        pkg.paragraphs.push(PlainParagraph {
            text: "Doc Title".into(),
            heading_level: Some(0),
            bold: true,
            italic: false,
            underline: false,
            align: None,
            is_list_item: false,
            runs: Vec::new(),
        });
        let (doc, warnings) = Document::from_docx_package_with_warnings("Fallback", pkg);
        assert_eq!(warnings.len(), 2);
        if let DocBlock::Paragraph(p) = &doc.blocks[0] {
            assert_eq!(p.style, ParagraphStyle::Title);
        } else {
            panic!("expected title paragraph");
        }

        // Roundtrip Title, BulletItem, NumberedItem, and styled spans through DOCX.
        let mut rich = Document::new("Roundtrip");
        let mut spanned = Paragraph::new("placeholder", ParagraphStyle::Normal);
        spanned.spans = vec![
            TextSpan {
                text: "Red".into(),
                bold: true,
                italic: false,
                underline: true,
                color: Some(ColorRgba::ACCENT_ROSE),
                font_size_pt: Some(14.0),
                hyperlink: None,
            },
            TextSpan::plain(" plain"),
        ];
        rich.blocks = vec![
            DocBlock::Paragraph(Paragraph::new("Main Title", ParagraphStyle::Title)),
            DocBlock::Paragraph(Paragraph::new("Bullet one", ParagraphStyle::BulletItem)),
            DocBlock::Paragraph(Paragraph::new("Step one", ParagraphStyle::NumberedItem)),
            DocBlock::Paragraph(Paragraph::new("Step two", ParagraphStyle::NumberedItem)),
            DocBlock::Paragraph(spanned),
            DocBlock::Table(DocTable {
                rows: vec![
                    vec!["ColA".into(), "ColB".into()],
                    vec!["Val1".into(), "Val2".into()],
                ],
                header_row: true,
            }),
        ];

        // Plain paragraphs (used for ODT/RTF/TXT) must include flattened table rows.
        let plain = rich.to_plain_paragraphs();
        assert!(plain.iter().any(|p| p.text.contains("ColA | ColB")));
        assert!(plain.iter().any(|p| p.text.contains("Val1 | Val2")));
        assert!(rich.export_txt_string().contains("Val1 | Val2"));
        assert!(rich.export_rtf_string().contains("Val1 | Val2"));

        let docx = rich.export_docx_bytes().unwrap();
        let back = Document::import_docx_bytes("Fallback", &docx).unwrap();
        let styles: Vec<_> = back
            .blocks
            .iter()
            .filter_map(|b| match b {
                DocBlock::Paragraph(p) => Some(p.style),
                _ => None,
            })
            .collect();
        assert_eq!(styles[0], ParagraphStyle::Title);
        assert_eq!(styles[1], ParagraphStyle::BulletItem);
        assert_eq!(styles[2], ParagraphStyle::NumberedItem);
        assert_eq!(styles[3], ParagraphStyle::NumberedItem);
        if let DocBlock::Paragraph(p) = &back.blocks[4] {
            assert_eq!(p.effective_text(), "Red plain");
            assert_eq!(p.spans.len(), 2);
            assert!(p.spans[0].bold);
            assert!(p.spans[0].underline);
        }
    }

    #[test]
    fn revision_replace_kind_and_safe_reject() {
        let mut doc = Document::new("Revs");
        doc.blocks = vec![DocBlock::Paragraph(Paragraph::new(
            "cat",
            ParagraphStyle::Normal,
        ))];

        // Equal-length different content => Replace
        doc.record_revision(0, "cat".into(), "dog".into());
        assert_eq!(doc.revisions[0].kind, RevisionKind::Replace);
        let id = doc.revisions[0].id;

        // If paragraph moved on to later edits, reject_revision_safe must NOT clobber it.
        if let DocBlock::Paragraph(p) = &mut doc.blocks[0] {
            p.set_text("completely different".into());
        }
        assert!(!doc.reject_revision_safe(id));
        assert_eq!(doc.revisions[0].accepted, None);
        if let DocBlock::Paragraph(p) = &doc.blocks[0] {
            assert_eq!(p.text, "completely different");
        }

        // When paragraph matches new_text, reject_revision_safe restores old_text.
        if let DocBlock::Paragraph(p) = &mut doc.blocks[0] {
            p.set_text("dog".into());
        }
        assert!(doc.reject_revision_safe(id));
        assert_eq!(doc.revisions[0].accepted, Some(false));
        if let DocBlock::Paragraph(p) = &doc.blocks[0] {
            assert_eq!(p.text, "cat");
        }

        doc.record_revision(0, "cat".into(), "cater".into());
        assert_eq!(doc.revisions[1].kind, RevisionKind::Insert);
        doc.accept_revision(doc.revisions[1].id);
        assert_eq!(doc.revisions[1].accepted, Some(true));

        doc.record_revision(0, "cater".into(), "c".into());
        assert_eq!(doc.revisions[2].kind, RevisionKind::Delete);
    }

    #[test]
    fn pdf_renders_styles_alignment_spans_metadata_and_paginates() {
        let mut doc = Document::new("Styled PDF");
        doc.author = "Tester".into();
        doc.header_text = "Header".into();
        doc.footer_text = "Footer".into();

        let mut bi = Paragraph::new("Bold Italic Center", ParagraphStyle::Normal);
        bi.bold = true;
        bi.italic = true;
        bi.underline = true;
        bi.strikethrough = true;
        bi.align = TextAlign::Center;

        let mut right = Paragraph::new("Right Aligned", ParagraphStyle::Normal);
        right.align = TextAlign::Right;

        let mut justified = Paragraph::new(
            "Justified text with enough words to wrap across multiple lines cleanly in the generated PDF document layout.",
            ParagraphStyle::Normal,
        );
        justified.align = TextAlign::Justify;

        let mut spanned = Paragraph::new("unused", ParagraphStyle::Normal);
        spanned.spans = vec![
            TextSpan {
                text: "Colored ".into(),
                bold: true,
                italic: false,
                underline: false,
                color: Some(ColorRgba::ACCENT_ROSE),
                font_size_pt: Some(12.0),
                hyperlink: None,
            },
            TextSpan {
                text: "Span".into(),
                bold: false,
                italic: true,
                underline: true,
                color: Some(ColorRgba::ACCENT_BLUE),
                font_size_pt: Some(12.0),
                hyperlink: None,
            },
        ];

        let mut big_rows = vec![vec!["Header A".into(), "Header B".into()]];
        for i in 0..55 {
            big_rows.push(vec![format!("Row {i}"), format!("Value {i}")]);
        }

        doc.blocks = vec![
            DocBlock::Paragraph(bi),
            DocBlock::Paragraph(right),
            DocBlock::Paragraph(justified),
            DocBlock::Paragraph(spanned),
            DocBlock::Paragraph(Paragraph::new("First", ParagraphStyle::NumberedItem)),
            DocBlock::Image(DocImage {
                path: String::new(),
                caption: "Reset list".into(),
                width_pt: 200.0,
                height_pt: 150.0,
            }),
            DocBlock::Paragraph(Paragraph::new("Restarted", ParagraphStyle::NumberedItem)),
            DocBlock::Table(DocTable {
                rows: big_rows,
                header_row: true,
            }),
        ];
        doc.footnotes.push(Footnote {
            number: 1,
            text: "Sample footnote".into(),
        });

        let pdf = doc.to_pdf();
        assert!(pdf.pages.len() >= 2);
        let bytes = pdf.to_bytes().unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("/Creator (Vellum Write)"));
        assert!(text.contains("/Subject (Styled PDF"));
        assert!(text.contains("/Keywords ("));
        // BoldItalic uses F7 (Helvetica-BoldOblique).
        assert!(text.contains("/F7 "));
        // List restarted after Image => "1. Restarted" appears.
        assert!(text.contains("(1. Restarted) Tj"));
    }

    #[test]
    fn toc_respects_page_breaks_and_stats_handles_empty_doc() {
        let mut empty = Document::new("Empty");
        empty.blocks.clear();
        let s = empty.stats();
        assert_eq!(s.words, 0);
        assert_eq!(s.estimated_pages, 0);
        assert_eq!(s.reading_time_minutes, 0);

        let mut blank_para = Document::new("Blank");
        blank_para.blocks = vec![DocBlock::Paragraph(Paragraph::new(
            "   ",
            ParagraphStyle::Normal,
        ))];
        let s2 = blank_para.stats();
        assert_eq!(s2.estimated_pages, 0);
        assert_eq!(s2.reading_time_minutes, 0);

        let mut doc = Document::new("TOC Test");
        let long = vec!["word"; 720].join(" ");
        doc.blocks = vec![
            DocBlock::Paragraph(Paragraph::new("Ch 1", ParagraphStyle::Heading1)),
            DocBlock::Paragraph(Paragraph::new(long, ParagraphStyle::Normal)),
            DocBlock::PageBreak,
            DocBlock::Paragraph(Paragraph::new("Ch 2", ParagraphStyle::Heading1)),
            DocBlock::Image(DocImage {
                path: String::new(),
                caption: "Pic".into(),
                width_pt: 200.0,
                height_pt: 180.0,
            }),
            DocBlock::Chart(ChartSpec {
                title: "C".into(),
                kind: vellum_core::ChartKind::Bar,
                series: vec![("A".into(), 1.0)],
                accent: ColorRgba::ACCENT_BLUE,
            }),
        ];
        let toc = doc.generate_toc();
        assert_eq!(toc.len(), 2);
        assert_eq!(toc[0].estimated_page, 1);
        // words_seen reset on PageBreak so Ch 2 lands on page 2 (not 3).
        assert_eq!(toc[1].estimated_page, 2);
        assert!(doc.stats().estimated_pages >= 4);
    }

    #[test]
    fn spellchecker_contractions_possessives_and_custom_dict() {
        let mut sc = SpellChecker::new();
        assert!(
            sc.find_misspelled("I don't think it's wrong; we can't and won't fail.")
                .is_empty()
        );
        assert!(sc.is_correct("don\u{2019}t"));
        assert!(sc.is_correct("user's"));
        assert!(!sc.is_correct("vellumxzy"));

        let mut extra = HashSet::new();
        extra.insert("vellumxzy".to_string());
        assert!(sc.is_correct_with_custom("Vellumxzy", &extra));

        sc.add_custom_word("MyTerm");
        assert!(sc.is_correct("myterm"));
        sc.ignore_word("IgnorMe");
        assert!(sc.is_correct("ignorme"));

        let sugg = sc.suggestions("offlne", 3);
        assert!(sugg.contains(&"offline".to_string()));
    }

    #[test]
    fn mail_merge_covers_all_fields_and_lint_strips_punctuation() {
        let mut doc = Document::new("Report for {{NAME}}");
        doc.header_text = "Header {{ORG}}".into();
        doc.footer_text = "Footer {{YEAR}}".into();
        doc.footnotes.push(Footnote {
            number: 1,
            text: "Prepared by {{NAME}}".into(),
        });
        doc.blocks = vec![
            DocBlock::Image(DocImage {
                path: String::new(),
                caption: "Figure for {{ORG}}".into(),
                width_pt: 200.0,
                height_pt: 100.0,
            }),
            DocBlock::Paragraph(Paragraph::new(
                "This is word, word. And another test test!",
                ParagraphStyle::Normal,
            )),
        ];
        let merged = doc.mail_merge(&[("NAME", "Asha"), ("ORG", "Vellum"), ("YEAR", "2026")]);
        assert_eq!(merged.title, "Report for Asha");
        assert_eq!(merged.header_text, "Header Vellum");
        assert_eq!(merged.footer_text, "Footer 2026");
        assert_eq!(merged.footnotes[0].text, "Prepared by Asha");
        if let DocBlock::Image(img) = &merged.blocks[0] {
            assert_eq!(img.caption, "Figure for Vellum");
        }

        let issues = doc.lint_grammar();
        assert!(issues.iter().any(|i| i.message.contains("'word'")));
        assert!(issues.iter().any(|i| i.message.contains("'test'")));
    }

    fn reconstruct_old(segs: &[DiffSegment]) -> String {
        let mut s = String::new();
        for seg in segs {
            match seg {
                DiffSegment::Equal(t) | DiffSegment::Delete(t) => s.push_str(t),
                DiffSegment::Insert(_) => {}
            }
        }
        s
    }

    fn reconstruct_new(segs: &[DiffSegment]) -> String {
        let mut s = String::new();
        for seg in segs {
            match seg {
                DiffSegment::Equal(t) | DiffSegment::Insert(t) => s.push_str(t),
                DiffSegment::Delete(_) => {}
            }
        }
        s
    }

    #[test]
    fn lcs_diff_engine_and_bulk_revisions() {
        // Empty strings
        assert!(diff_blocks_lcs("", "").is_empty());
        assert_eq!(
            diff_blocks_lcs("", "hello"),
            vec![DiffSegment::Insert("hello".into())]
        );
        assert_eq!(
            diff_blocks_lcs("hello", ""),
            vec![DiffSegment::Delete("hello".into())]
        );

        // Identical
        assert_eq!(
            diff_blocks_lcs("same text", "same text"),
            vec![DiffSegment::Equal("same text".into())]
        );

        // Insertion & deletion
        let ins = diff_blocks_lcs("the brown fox", "the quick brown fox");
        assert_eq!(reconstruct_old(&ins), "the brown fox");
        assert_eq!(reconstruct_new(&ins), "the quick brown fox");
        assert!(
            ins.iter()
                .any(|s| matches!(s, DiffSegment::Insert(t) if t.contains("quick")))
        );

        let del = diff_blocks_lcs("one two three four", "one four");
        assert_eq!(reconstruct_old(&del), "one two three four");
        assert_eq!(reconstruct_new(&del), "one four");
        assert!(
            del.iter()
                .any(|s| matches!(s, DiffSegment::Delete(t) if t.contains("two")))
        );

        // Multi-word replacement
        let rep = diff_blocks_lcs("fast native rust editor", "modern offline rust suite");
        assert_eq!(reconstruct_old(&rep), "fast native rust editor");
        assert_eq!(reconstruct_new(&rep), "modern offline rust suite");

        // Unicode / emoji
        let uni_old = "Caf\u{00e9} \u{1f680} launch day";
        let uni_new = "Caf\u{00e9} \u{2728} launch night";
        let uni = diff_blocks_lcs(uni_old, uni_new);
        assert_eq!(reconstruct_old(&uni), uni_old);
        assert_eq!(reconstruct_new(&uni), uni_new);

        // apply_diff_revisions + accept_all_revisions + reject_all_revisions
        let mut doc = Document::new("DiffRev");
        doc.blocks = vec![DocBlock::Paragraph(Paragraph::new(
            "new line",
            ParagraphStyle::Normal,
        ))];
        let ids = doc.apply_diff_revisions(0, "old text", "old line");
        assert!(!ids.is_empty());
        assert_eq!(doc.revisions.len(), ids.len());
        assert_eq!(doc.accept_all_revisions(), ids.len());
        assert!(doc.revisions.iter().all(|r| r.accepted == Some(true)));
        assert_eq!(doc.accept_all_revisions(), 0);

        // Whole-block revision rejected via reject_all_revisions
        doc.record_revision(0, "old line".into(), "new line".into());
        assert_eq!(doc.reject_all_revisions(), 1);
        if let DocBlock::Paragraph(p) = &doc.blocks[0] {
            assert_eq!(p.effective_text(), "old line");
        }
    }

    #[test]
    fn comments_crud_replies_resolve_and_serde_compat() {
        // Backwards compatibility: deserialize legacy Comment JSON lacking `range` and `replies`.
        let legacy_json =
            r#"{"id":1,"block_index":0,"author":"Alex","text":"Legacy note","resolved":false}"#;
        let legacy: Comment = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.range, None);
        assert!(legacy.replies.is_empty());

        let mut doc = Document::new("Comments");
        doc.author = "Asha".into();
        doc.blocks = vec![
            DocBlock::Paragraph(Paragraph::new("First paragraph", ParagraphStyle::Normal)),
            DocBlock::Paragraph(Paragraph::new("Second paragraph", ParagraphStyle::Normal)),
        ];

        let c1 = doc.add_comment_with_range(0, Some((0, 5)), "Clarify term");
        let c2 = doc.add_comment_with_range(1, None, "Add citation");
        assert_eq!(doc.comments_for_block(0).len(), 1);
        assert_eq!(doc.unresolved_comments().len(), 2);

        let reply_id = doc.reply_to_comment(c1, "Bob", "Updated phrasing");
        assert!(reply_id.is_some());
        assert!(doc.reply_to_comment(999_999, "Bob", "Missing").is_none());
        assert_eq!(doc.comments[0].replies.len(), 1);
        assert_eq!(doc.comments[0].range, Some((0, 5)));

        assert!(doc.resolve_comment(c1, true));
        assert!(!doc.resolve_comment(999_999, true));
        assert_eq!(doc.unresolved_comments().len(), 1);
        assert_eq!(doc.unresolved_comments()[0].id, c2);

        assert!(doc.delete_comment(c2));
        assert!(!doc.delete_comment(c2));
        assert_eq!(doc.comments.len(), 1);
    }

    #[test]
    fn bookmarks_and_cross_references() {
        let mut doc = Document::new("XRef");
        doc.blocks = vec![
            DocBlock::Paragraph(Paragraph::new("Intro", ParagraphStyle::Heading1)),
            DocBlock::Paragraph(Paragraph::new("Body paragraph.", ParagraphStyle::Normal)),
            DocBlock::PageBreak,
            DocBlock::Paragraph(Paragraph::new("Appendix A", ParagraphStyle::Heading2)),
        ];

        assert!(!doc.add_bookmark("", 0));
        assert!(!doc.add_bookmark("oob", 99));
        assert!(doc.add_bookmark("sec_intro", 0));
        assert!(doc.add_bookmark("body_note", 1));
        assert!(doc.add_bookmark("sec_app", 3));

        // Updating existing bookmark moves its anchor
        assert!(doc.add_bookmark("body_note", 3));
        assert_eq!(doc.get_bookmark("body_note").unwrap().block_index, 3);

        let xr_intro = doc.resolve_cross_ref("sec_intro").unwrap();
        assert_eq!(xr_intro.block_index, 0);
        assert_eq!(xr_intro.heading_text.as_deref(), Some("Intro"));
        assert_eq!(xr_intro.estimated_page, 1);

        let xr_app = doc.resolve_cross_ref("sec_app").unwrap();
        assert_eq!(xr_app.block_index, 3);
        assert_eq!(xr_app.heading_text.as_deref(), Some("Appendix A"));
        assert_eq!(xr_app.estimated_page, 2);

        assert!(doc.remove_bookmark("body_note"));
        assert!(!doc.remove_bookmark("body_note"));
        assert!(doc.resolve_cross_ref("missing").is_none());
    }

    #[test]
    fn search_options_case_whole_word_wildcard_and_replace_all() {
        let mut doc = Document::new("Search");
        doc.blocks = vec![
            DocBlock::Paragraph(Paragraph::new(
                "Cat catalog caterpillar CAT cat!",
                ParagraphStyle::Normal,
            )),
            DocBlock::Paragraph(Paragraph::new("color colour colr", ParagraphStyle::Normal)),
        ];

        // Case-sensitive whole-word
        let opts_cw = SearchOptions {
            case_sensitive: true,
            whole_word: true,
            wildcard: false,
        };
        let hits = doc.find_with_options("cat", &opts_cw);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].block_index, 0);
        assert_eq!(hits[0].matched_text, "cat");

        // Case-insensitive whole-word
        let opts_iw = SearchOptions {
            case_sensitive: false,
            whole_word: true,
            wildcard: false,
        };
        assert_eq!(doc.find_with_options("cat", &opts_iw).len(), 3);

        // Wildcard `?` and `*`
        let opts_wc = SearchOptions {
            case_sensitive: false,
            whole_word: true,
            wildcard: true,
        };
        let wc_hits = doc.find_with_options("col*r", &opts_wc);
        assert_eq!(wc_hits.len(), 3);
        let q_hits = doc.find_with_options("col?r", &opts_wc);
        assert_eq!(q_hits.len(), 1);

        // Replace all with whole-word
        let replaced = doc.replace_all_with_options("cat", "dog", &opts_iw);
        assert_eq!(replaced, 3);
        if let DocBlock::Paragraph(p) = &doc.blocks[0] {
            assert_eq!(p.effective_text(), "dog catalog caterpillar dog dog!");
        }
    }

    #[test]
    fn html_export_xss_escaping_and_basic_round_trip() {
        let mut doc = Document::new("XSS <script>alert(1)</script>");
        doc.author = "A&B \"Author\"".into();
        let mut para = Paragraph::new("unused", ParagraphStyle::Normal);
        para.spans = vec![
            TextSpan {
                text: "<script>alert('xss')</script>".into(),
                bold: true,
                italic: false,
                underline: true,
                color: Some(ColorRgba::ACCENT_BLUE),
                font_size_pt: None,
                hyperlink: Some("javascript:alert(1)".into()),
            },
            TextSpan {
                text: " safe link".into(),
                bold: false,
                italic: true,
                underline: false,
                color: None,
                font_size_pt: None,
                hyperlink: Some("https://example.com/a?x=1&y=2".into()),
            },
        ];
        doc.blocks = vec![
            DocBlock::Paragraph(Paragraph::new("Main Title", ParagraphStyle::Title)),
            DocBlock::Paragraph(Paragraph::new("Chapter 1", ParagraphStyle::Heading1)),
            DocBlock::Paragraph(para),
            DocBlock::Paragraph(Paragraph::new("Item A", ParagraphStyle::BulletItem)),
            DocBlock::Paragraph(Paragraph::new("Item B", ParagraphStyle::BulletItem)),
            DocBlock::Table(DocTable {
                rows: vec![
                    vec!["Key".into(), "Value".into()],
                    vec!["<b>safe</b>".into(), "42".into()],
                ],
                header_row: true,
            }),
        ];
        doc.footnotes.push(Footnote {
            number: 1,
            text: "Note <img src=x onerror=alert(1)>".into(),
        });
        doc.add_comment(1, "Comment <script>bad()</script>");

        let html = doc.export_html();
        assert!(!html.contains("<script>"));
        assert!(!html.contains("<img src=x"));
        assert!(!html.contains("javascript:alert(1)"));
        assert!(html.contains("&lt;script&gt;alert(&#39;xss&#39;)&lt;/script&gt;"));
        assert!(html.contains("href=\"https://example.com/a?x=1&amp;y=2\""));
        assert!(html.contains("<ul>"));
        assert!(html.contains("<table>"));
        assert!(html.contains("Footnotes"));
        assert!(html.contains("Comments"));

        let imported = import_html_basic(&html);
        assert!(imported.title.contains("XSS"));
        assert!(!imported.export_html().contains("<script>"));
        assert!(imported.export_html().contains("&lt;script&gt;"));
        assert!(
            imported
                .blocks
                .iter()
                .any(|b| matches!(b, DocBlock::Paragraph(p) if p.style == ParagraphStyle::Heading1 && p.effective_text().contains("Chapter 1")))
        );
        assert!(
            imported.blocks.iter().any(
                |b| matches!(b, DocBlock::Paragraph(p) if p.style == ParagraphStyle::BulletItem)
            )
        );
        assert!(
            imported
                .blocks
                .iter()
                .any(|b| matches!(b, DocBlock::Table(_)))
        );

        // Stripping <script> blocks on untrusted HTML import
        let untrusted =
            "<html><body><script>evil()</script><p>Hello <b>World</b></p></body></html>";
        let clean = import_html_basic(untrusted);
        assert!(!clean.export_txt_string().contains("evil"));
        assert!(clean.export_txt_string().contains("Hello World"));
    }

    #[test]
    fn pdf_emits_outlines_for_headings_and_compressed_export() {
        let mut doc = Document::new("Bookmarked PDF");
        doc.blocks = vec![
            DocBlock::Paragraph(Paragraph::new("Introduction", ParagraphStyle::Heading1)),
            DocBlock::Paragraph(Paragraph::new("Some body text.", ParagraphStyle::Normal)),
            DocBlock::PageBreak,
            DocBlock::Paragraph(Paragraph::new("Conclusion", ParagraphStyle::Heading2)),
        ];

        let pdf = doc.to_pdf();
        let bytes = pdf.to_bytes().unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("/Outlines"));
        assert!(text.contains("(Introduction)"));
        assert!(text.contains("(Conclusion)"));

        let compressed = doc.to_pdf_compressed();
        let c_bytes = compressed.to_bytes().unwrap();
        assert!(!c_bytes.is_empty());
        let c_text = String::from_utf8_lossy(&c_bytes);
        assert!(c_text.contains("/Outlines"));
    }

    #[test]
    fn large_document_stress_search_outline_stats_html() {
        let mut doc = Document::new("Large Doc");
        doc.blocks.clear();
        for i in 0..240usize {
            if i % 20 == 0 {
                doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
                    format!("Section {}", i / 20 + 1),
                    ParagraphStyle::Heading1,
                )));
            } else {
                doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
                    format!(
                        "Paragraph {i} contains offline Rust engineering notes and marker_{}.",
                        i % 10
                    ),
                    ParagraphStyle::Normal,
                )));
            }
        }

        let toc = doc.generate_toc();
        assert_eq!(toc.len(), 12);

        let stats = doc.stats();
        assert_eq!(stats.paragraphs, 240);
        assert!(stats.words > 1500);
        assert!(stats.estimated_pages >= 4);

        let hits = doc.find_with_options(
            "marker_5",
            &SearchOptions {
                case_sensitive: true,
                whole_word: true,
                wildcard: false,
            },
        );
        assert_eq!(hits.len(), 24);

        let html = doc.export_html();
        assert!(html.contains("Section 12"));
        assert!(html.contains("Paragraph 239"));
        assert!(!html.is_empty());
    }
}
