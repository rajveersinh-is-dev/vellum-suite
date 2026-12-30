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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RevisionKind {
    Insert,
    Delete,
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
        let mut page = 1usize;
        for (idx, block) in self.blocks.iter().enumerate() {
            match block {
                DocBlock::PageBreak => page += 1,
                DocBlock::Paragraph(p) => {
                    if let Some(level) = p.style.heading_level() {
                        entries.push(TocEntry {
                            level,
                            title: p.effective_text(),
                            block_index: idx,
                            estimated_page: page + (words_seen / 350),
                        });
                    }
                    words_seen += p.effective_text().split_whitespace().count();
                }
                _ => {}
            }
        }
        entries
    }

    pub fn add_comment(&mut self, block_index: usize, text: impl Into<String>) {
        self.comments.push(Comment {
            id: vellum_core::next_id(),
            block_index,
            author: self.author.clone(),
            text: text.into(),
            resolved: false,
        });
    }

    pub fn record_revision(&mut self, block_index: usize, old_text: String, new_text: String) {
        if old_text == new_text {
            return;
        }
        self.revisions.push(Revision {
            id: vellum_core::next_id(),
            block_index,
            kind: if new_text.len() >= old_text.len() {
                RevisionKind::Insert
            } else {
                RevisionKind::Delete
            },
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

    pub fn reject_revision(&mut self, rev_id: u64) {
        let target = self
            .revisions
            .iter()
            .find(|r| r.id == rev_id)
            .map(|r| (r.block_index, r.old_text.clone()));
        if let Some((bi, old)) = target {
            if let Some(DocBlock::Paragraph(p)) = self.blocks.get_mut(bi) {
                p.text = old;
                p.spans.clear();
            }
            if let Some(rev) = self.revisions.iter_mut().find(|r| r.id == rev_id) {
                rev.accepted = Some(false);
            }
        }
    }

    /// Replaces `{{KEY}}` placeholders across all paragraphs and tables for offline mail merge.
    pub fn mail_merge(&self, fields: &[(&str, &str)]) -> Document {
        let mut merged = self.clone();
        for block in &mut merged.blocks {
            match block {
                DocBlock::Paragraph(p) => {
                    for (k, v) in fields {
                        let token = format!("{{{{{k}}}}}");
                        p.text = p.text.replace(&token, v);
                        for sp in &mut p.spans {
                            sp.text = sp.text.replace(&token, v);
                        }
                    }
                }
                DocBlock::Table(t) => {
                    for row in &mut t.rows {
                        for cell in row {
                            for (k, v) in fields {
                                *cell = cell.replace(&format!("{{{{{k}}}}}"), v);
                            }
                        }
                    }
                }
                _ => {}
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
                if pair[0].len() > 1 && pair[0].eq_ignore_ascii_case(pair[1]) {
                    issues.push(GrammarIssue {
                        block_index: bi,
                        kind: "Repeated word".into(),
                        message: format!("Repeated word '{}'.", pair[0]),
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

        for block in &self.blocks {
            match block {
                DocBlock::Paragraph(p) => {
                    let t = p.effective_text();
                    paragraphs += 1;
                    words += t.split_whitespace().count();
                    chars += t.chars().count();
                    chars_no_ws += t.chars().filter(|c| !c.is_whitespace()).count();
                }
                DocBlock::Table(t) => {
                    tables += 1;
                    for row in &t.rows {
                        for cell in row {
                            words += cell.split_whitespace().count();
                            chars += cell.chars().count();
                            chars_no_ws += cell.chars().filter(|c| !c.is_whitespace()).count();
                        }
                    }
                }
                _ => {}
            }
        }
        let estimated_pages = (words / 350) + 1;
        let reading_time_minutes = ((words as f32) / 225.0).ceil().max(1.0) as usize;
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
                for (s, e) in find_all_matches(&p.text, query, case_sensitive) {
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
                if case_sensitive {
                    let count = p.text.matches(query).count();
                    if count > 0 {
                        p.text = p.text.replace(query, replacement);
                        total += count;
                    }
                } else {
                    let matches = find_all_matches(&p.text, query, false);
                    if !matches.is_empty() {
                        let mut out = String::with_capacity(p.text.len());
                        let mut last = 0;
                        for (s, e) in matches {
                            out.push_str(&p.text[last..s]);
                            out.push_str(replacement);
                            last = e;
                            total += 1;
                        }
                        out.push_str(&p.text[last..]);
                        p.text = out;
                    }
                }
            }
        }
        total
    }

    pub fn to_docx_package(&self) -> RichDocPackage {
        let mut pkg = RichDocPackage {
            title: Some(self.title.clone()),
            author: Some(self.author.clone()),
            header_text: (!self.header_text.is_empty()).then(|| self.header_text.clone()),
            footer_text: (!self.footer_text.is_empty()).then(|| self.footer_text.clone()),
            ..Default::default()
        };
        for b in &self.blocks {
            match b {
                DocBlock::Paragraph(p) => {
                    pkg.paragraphs.push(PlainParagraph {
                        text: p.text.clone(),
                        heading_level: p.style.heading_level(),
                        bold: p.bold,
                        italic: p.italic,
                        underline: p.underline,
                        align: Some(p.align.to_ooxml().to_string()),
                        is_list_item: matches!(
                            p.style,
                            ParagraphStyle::BulletItem | ParagraphStyle::NumberedItem
                        ),
                        runs: p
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
                            .collect(),
                    });
                }
                DocBlock::Table(t) => pkg.tables.push(t.rows.clone()),
                DocBlock::Image(img) => {
                    pkg.paragraphs
                        .push(PlainParagraph::body(format!("[Image: {}]", img.caption)));
                }
                DocBlock::Chart(c) => {
                    pkg.paragraphs
                        .push(PlainParagraph::body(format!("[Chart: {}]", c.title)));
                }
                DocBlock::PageBreak => pkg.paragraphs.push(PlainParagraph::body("---")),
            }
        }
        pkg
    }

    pub fn to_plain_paragraphs(&self) -> Vec<PlainParagraph> {
        self.to_docx_package().paragraphs
    }

    pub fn from_docx_package(fallback_title: &str, pkg: RichDocPackage) -> Self {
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
                let style = if p.is_list_item {
                    ParagraphStyle::BulletItem
                } else {
                    match p.heading_level {
                        Some(1) => ParagraphStyle::Heading1,
                        Some(2) => ParagraphStyle::Heading2,
                        Some(3) => ParagraphStyle::Heading3,
                        _ => ParagraphStyle::Normal,
                    }
                };
                let mut para = Paragraph::new(p.text, style);
                para.bold = p.bold || para.bold;
                para.italic = p.italic;
                para.underline = p.underline;
                if let Some(al) = &p.align {
                    para.align = TextAlign::from_ooxml(al);
                }
                para.spans = p
                    .runs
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
        doc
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

    pub fn import_docx_bytes(title: &str, bytes: &[u8]) -> Result<Self> {
        Ok(Self::from_docx_package(title, import_docx_package(bytes)?))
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

        let mut pages = Vec::new();
        let mut page = PdfPage::new(w, h);
        let mut y = self.margins.top_pt;
        let mut num_idx = 0usize;

        for block in &self.blocks {
            match block {
                DocBlock::PageBreak => {
                    pages.push(page);
                    page = PdfPage::new(w, h);
                    y = self.margins.top_pt;
                }
                DocBlock::Paragraph(p) => {
                    if y > bottom_limit - p.font_size_pt * 2.0 {
                        pages.push(page);
                        page = PdfPage::new(w, h);
                        y = self.margins.top_pt;
                    }
                    let font = if p.style == ParagraphStyle::Code {
                        PdfFont::Courier
                    } else if p.bold {
                        PdfFont::HelveticaBold
                    } else if p.italic {
                        PdfFont::HelveticaOblique
                    } else {
                        PdfFont::Helvetica
                    };
                    let txt = p.effective_text();
                    let display_text = match p.style {
                        ParagraphStyle::BulletItem => {
                            num_idx = 0;
                            format!("* {txt}")
                        }
                        ParagraphStyle::NumberedItem => {
                            num_idx += 1;
                            format!("{num_idx}. {txt}")
                        }
                        _ => {
                            num_idx = 0;
                            txt
                        }
                    };
                    y = page.draw_wrapped_text(
                        &display_text,
                        self.margins.left_pt,
                        y,
                        content_w,
                        font,
                        p.font_size_pt,
                        p.line_spacing,
                        p.color,
                    );
                    y += p.space_after_pt;
                }
                DocBlock::Table(t) => {
                    num_idx = 0;
                    let cols = t.rows.first().map(|r| r.len()).unwrap_or(1).max(1);
                    let cw = content_w / cols as f32;
                    y = page.draw_table(
                        self.margins.left_pt,
                        y,
                        &vec![cw; cols],
                        &t.rows,
                        t.header_row,
                        9.5,
                    );
                    y += 10.0;
                }
                DocBlock::Chart(spec) => {
                    if y + 170.0 > bottom_limit {
                        pages.push(page);
                        page = PdfPage::new(w, h);
                        y = self.margins.top_pt;
                    }
                    page.draw_chart(spec, self.margins.left_pt, y, content_w.min(460.0), 160.0);
                    y += 174.0;
                }
                DocBlock::Image(img) => {
                    page.stroke_rect(
                        self.margins.left_pt,
                        y,
                        img.width_pt.min(content_w),
                        img.height_pt.min(180.0),
                        ColorRgba::rgb(160, 170, 180),
                        0.75,
                    );
                    page.draw_text(
                        &format!("[Image: {}]", img.caption),
                        self.margins.left_pt + 8.0,
                        y + 8.0,
                        PdfFont::HelveticaOblique,
                        9.0,
                        ColorRgba::rgb(100, 110, 120),
                    );
                    y += img.height_pt.min(180.0) + 12.0;
                }
            }
        }
        pages.push(page);

        let total = pages.len();
        let mut pdf = PdfDocument::new(&self.title);
        pdf.author = self.author.clone();
        for (i, mut p) in pages.into_iter().enumerate() {
            if self.show_page_numbers
                || !self.header_text.is_empty()
                || !self.footer_text.is_empty()
            {
                p.draw_header_footer(&self.header_text, &self.footer_text, i + 1, total);
            }
            pdf.add_page(p);
        }
        pdf
    }
}

/// Compact embedded English spellchecker with Levenshtein suggestions.
pub struct SpellChecker {
    dict: HashSet<&'static str>,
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
            "zip",
        ];
        Self {
            dict: WORDS.iter().copied().collect(),
        }
    }

    pub fn is_correct(&self, word: &str) -> bool {
        let clean: String = word
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .collect::<String>()
            .to_lowercase();
        clean.len() <= 1 || self.dict.contains(clean.as_str())
    }

    pub fn suggestions(&self, word: &str, max: usize) -> Vec<String> {
        let target = word.to_lowercase();
        let mut candidates: Vec<(usize, &str)> = self
            .dict
            .iter()
            .copied()
            .map(|w| (levenshtein(&target, w), w))
            .filter(|(d, _)| *d <= 2)
            .collect();
        candidates.sort_by_key(|&(d, w)| (d, w));
        candidates
            .into_iter()
            .take(max)
            .map(|(_, w)| w.to_string())
            .collect()
    }

    pub fn find_misspelled<'a>(&self, text: &'a str) -> Vec<&'a str> {
        text.split(|c: char| !c.is_ascii_alphabetic() && c != '\'')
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
        letter.record_revision(0, "Old".into(), "New".into());
        assert_eq!(letter.revisions.len(), 1);
        let rev_id = letter.revisions[0].id;
        letter.reject_revision(rev_id);
        assert_eq!(letter.revisions[0].accepted, Some(false));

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
    fn spellchecker_suggestions() {
        let sc = SpellChecker::new();
        let sugg = sc.suggestions("offlne", 3);
        assert!(sugg.contains(&"offline".to_string()));
    }
}
