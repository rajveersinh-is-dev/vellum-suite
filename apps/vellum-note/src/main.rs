//! Vellum Note — Offline Notebooks with `[[WikiLink]]` forward links &
//! backlinks, cached inverted full-text search with snippets, tag filtering,
//! checklists with progress, page/section management, templates, Markdown
//! export, undo/redo, and local attachment references.

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;
use vellum_core::search::{InvertedIndex, extract_snippet};
use vellum_core::{ColorRgba, HistoryStack, SuitePreferences};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    ImageTextureCache, apply_vellum_theme, draw_app_header, draw_command_palette,
    draw_toast_or_status, pick_open_file, pick_save_file, run_vellum_app,
};

mod note_ops;

const ATTACHMENT_EXTENSIONS: &[&str] = &[
    "pdf", "txt", "md", "png", "jpg", "jpeg", "csv", "vwrt", "vgrd", "vdck", "vdb",
];

const INK_COLORS: &[(&str, &str)] = &[
    ("Ink", "#111827"),
    ("Blue", "#2563eb"),
    ("Red", "#dc2626"),
    ("Green", "#16a34a"),
    ("Purple", "#7c3aed"),
    ("Amber", "#d97706"),
];

fn parse_hex_to_color32(hex: &str) -> egui::Color32 {
    let t = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    if t.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&t[0..2], 16),
            u8::from_str_radix(&t[2..4], 16),
            u8::from_str_radix(&t[4..6], 16),
        )
    {
        return egui::Color32::from_rgb(r, g, b);
    }
    if t.len() == 3
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&t[0..1], 16),
            u8::from_str_radix(&t[1..2], 16),
            u8::from_str_radix(&t[2..3], 16),
        )
    {
        return egui::Color32::from_rgb(r * 17, g * 17, b * 17);
    }
    egui::Color32::from_rgb(17, 24, 39)
}

fn render_inline_spans_ui(
    ui: &mut egui::Ui,
    spans: &[note_ops::InlineSpan],
    base_size: f32,
    clicked_wikilink: &mut Option<String>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for sp in spans {
            match sp {
                note_ops::InlineSpan::Text(t) => {
                    ui.label(egui::RichText::new(t).size(base_size));
                }
                note_ops::InlineSpan::Bold(t) => {
                    ui.label(egui::RichText::new(t).size(base_size).strong());
                }
                note_ops::InlineSpan::Italic(t) => {
                    ui.label(egui::RichText::new(t).size(base_size).italics());
                }
                note_ops::InlineSpan::Code(t) => {
                    let bg = if ui.visuals().dark_mode {
                        egui::Color32::from_rgb(30, 41, 59)
                    } else {
                        egui::Color32::from_rgb(241, 245, 249)
                    };
                    ui.label(
                        egui::RichText::new(t)
                            .size((base_size - 1.0).max(10.0))
                            .monospace()
                            .background_color(bg),
                    );
                }
                note_ops::InlineSpan::WikiLink(target) => {
                    if ui
                        .link(egui::RichText::new(format!("[[{target}]]")).size(base_size))
                        .on_hover_text(format!("Open or create '{target}'"))
                        .clicked()
                    {
                        *clicked_wikilink = Some(target.clone());
                    }
                }
            }
        }
    });
}

fn render_md_preview(ui: &mut egui::Ui, body: &str, clicked_wikilink: &mut Option<String>) {
    let blocks = note_ops::parse_note_blocks(body);
    if blocks.is_empty() {
        ui.weak("(empty note)");
        return;
    }
    let dark = ui.visuals().dark_mode;
    for (bi, block) in blocks.iter().enumerate() {
        match block {
            note_ops::NoteBlock::Heading { level, spans } => {
                let sz = match level {
                    1 => 22.0,
                    2 => 18.0,
                    3 => 16.0,
                    _ => 14.0,
                };
                render_inline_spans_ui(ui, spans, sz, clicked_wikilink);
                if *level <= 2 {
                    ui.separator();
                }
            }
            note_ops::NoteBlock::Paragraph { spans } => {
                render_inline_spans_ui(ui, spans, 13.5, clicked_wikilink);
            }
            note_ops::NoteBlock::BulletItem { spans } => {
                ui.horizontal_wrapped(|ui| {
                    ui.label("•");
                    render_inline_spans_ui(ui, spans, 13.5, clicked_wikilink);
                });
            }
            note_ops::NoteBlock::NumberedItem { number, spans } => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("{number}."));
                    render_inline_spans_ui(ui, spans, 13.5, clicked_wikilink);
                });
            }
            note_ops::NoteBlock::ChecklistItem { done, spans } => {
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(if *done { "[x]" } else { "[ ]" });
                    render_inline_spans_ui(ui, spans, 13.5, clicked_wikilink);
                });
            }
            note_ops::NoteBlock::CodeFence { language, code } => {
                let bg = if dark {
                    egui::Color32::from_rgb(24, 30, 42)
                } else {
                    egui::Color32::from_rgb(248, 250, 252)
                };
                egui::Frame::new()
                    .fill(bg)
                    .stroke(egui::Stroke::new(1.0, ui.visuals().weak_text_color()))
                    .corner_radius(egui::CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        if !language.is_empty() {
                            ui.small(egui::RichText::new(language).weak().monospace());
                        }
                        ui.label(egui::RichText::new(code).monospace().size(12.0));
                    });
            }
            note_ops::NoteBlock::Callout { kind, lines } => {
                let (accent, bg) = match kind {
                    note_ops::CalloutKind::Warning => (
                        egui::Color32::from_rgb(217, 119, 6),
                        if dark {
                            egui::Color32::from_rgba_unmultiplied(217, 119, 6, 30)
                        } else {
                            egui::Color32::from_rgb(255, 251, 235)
                        },
                    ),
                    note_ops::CalloutKind::Tip => (
                        egui::Color32::from_rgb(22, 163, 74),
                        if dark {
                            egui::Color32::from_rgba_unmultiplied(22, 163, 74, 30)
                        } else {
                            egui::Color32::from_rgb(240, 253, 244)
                        },
                    ),
                    note_ops::CalloutKind::Important => (
                        egui::Color32::from_rgb(124, 58, 237),
                        if dark {
                            egui::Color32::from_rgba_unmultiplied(124, 58, 237, 30)
                        } else {
                            egui::Color32::from_rgb(245, 243, 255)
                        },
                    ),
                    note_ops::CalloutKind::Note => (
                        egui::Color32::from_rgb(37, 99, 235),
                        if dark {
                            egui::Color32::from_rgba_unmultiplied(37, 99, 235, 30)
                        } else {
                            egui::Color32::from_rgb(239, 246, 255)
                        },
                    ),
                };
                egui::Frame::new()
                    .fill(bg)
                    .stroke(egui::Stroke::new(1.5, accent))
                    .corner_radius(egui::CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.colored_label(accent, kind.label());
                        for line_spans in lines {
                            render_inline_spans_ui(ui, line_spans, 13.0, clicked_wikilink);
                        }
                    });
            }
            note_ops::NoteBlock::Table { headers, rows } => {
                egui::Grid::new(("md_preview_tbl", bi))
                    .striped(true)
                    .show(ui, |ui| {
                        for h in headers {
                            ui.strong(note_ops::spans_to_plain(h));
                        }
                        ui.end_row();
                        for row in rows {
                            for cell in row {
                                render_inline_spans_ui(ui, cell, 12.5, clicked_wikilink);
                            }
                            ui.end_row();
                        }
                    });
            }
            note_ops::NoteBlock::HorizontalRule => {
                ui.separator();
            }
        }
        ui.add_space(3.0);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CheckItem {
    done: bool,
    text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct NotePage {
    title: String,
    body: String,
    tags: Vec<String>,
    checklist: Vec<CheckItem>,
    #[serde(default)]
    attachments: Vec<String>,
    updated: String,
}

impl NotePage {
    fn to_markdown(&self) -> String {
        let mut out = format!("# {}\n", self.title.trim());
        if !self.tags.is_empty() {
            let tag_line = self
                .tags
                .iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(" ");
            out.push_str(&format!("\n{tag_line}\n"));
        }
        if !self.body.trim().is_empty() {
            out.push_str(&format!("\n{}\n", self.body));
        }
        if !self.checklist.is_empty() {
            out.push_str("\n## Checklist\n\n");
            for item in &self.checklist {
                let mark = if item.done { "x" } else { " " };
                out.push_str(&format!("- [{mark}] {}\n", item.text));
            }
        }
        if !self.attachments.is_empty() {
            out.push_str("\n## Attachments\n\n");
            for a in &self.attachments {
                out.push_str(&format!("- {a}\n"));
            }
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Section {
    name: String,
    pages: Vec<NotePage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Notebook {
    title: String,
    sections: Vec<Section>,
}

/// Extracts unique, trimmed, non-empty `[[WikiLink]]` targets in order of appearance.
fn extract_wikilinks(body: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut seen = BTreeSet::new();
    let mut rest = body;
    while let Some(open) = rest.find("[[") {
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("]]") else {
            break;
        };
        let raw = after_open[..close].trim();
        if !raw.is_empty() && !raw.contains('\n') {
            let key = raw.to_lowercase();
            if seen.insert(key) {
                links.push(raw.to_string());
            }
        }
        rest = &after_open[close + 2..];
    }
    links
}

fn clamp_note_selection(nb: &Notebook, sel_sec: &mut usize, sel_page: &mut usize) {
    if nb.sections.is_empty() {
        *sel_sec = 0;
        *sel_page = 0;
        return;
    }
    if *sel_sec >= nb.sections.len() {
        *sel_sec = nb.sections.len() - 1;
    }
    let page_count = nb.sections[*sel_sec].pages.len();
    if page_count == 0 {
        *sel_page = 0;
    } else if *sel_page >= page_count {
        *sel_page = page_count - 1;
    }
}

impl Notebook {
    fn build_index(&self) -> (InvertedIndex, Vec<(usize, usize)>) {
        let mut idx = InvertedIndex::new();
        let mut map = Vec::new();
        for (si, sec) in self.sections.iter().enumerate() {
            for (pi, p) in sec.pages.iter().enumerate() {
                let id = map.len();
                let combined = format!(
                    "{} {} {}",
                    p.body,
                    p.tags.join(" "),
                    p.attachments.join(" ")
                );
                idx.index_document(id, &p.title, &combined);
                map.push((si, pi));
            }
        }
        (idx, map)
    }

    fn all_tags(&self) -> Vec<String> {
        let mut tags = BTreeSet::new();
        for sec in &self.sections {
            for p in &sec.pages {
                for t in &p.tags {
                    let clean = t.trim();
                    if !clean.is_empty() {
                        tags.insert(clean.to_lowercase());
                    }
                }
            }
        }
        tags.into_iter().collect()
    }

    fn find_page_by_title(&self, title: &str) -> Option<(usize, usize)> {
        let target = title.trim();
        if target.is_empty() {
            return None;
        }
        for (si, sec) in self.sections.iter().enumerate() {
            for (pi, p) in sec.pages.iter().enumerate() {
                if p.title.trim().eq_ignore_ascii_case(target) {
                    return Some((si, pi));
                }
            }
        }
        None
    }

    /// Case-insensitive, whitespace-trimmed backlinks matching `[[ target_title ]]`.
    fn backlinks_to(&self, target_title: &str) -> Vec<(usize, usize, String)> {
        let target = target_title.trim();
        if target.is_empty() {
            return Vec::new();
        }
        let target_lower = target.to_lowercase();
        let mut hits = Vec::new();
        for (si, sec) in self.sections.iter().enumerate() {
            for (pi, p) in sec.pages.iter().enumerate() {
                if p.title.trim().eq_ignore_ascii_case(target) {
                    continue;
                }
                if extract_wikilinks(&p.body)
                    .iter()
                    .any(|lnk| lnk.to_lowercase() == target_lower)
                {
                    hits.push((si, pi, p.title.clone()));
                }
            }
        }
        hits
    }
}

#[derive(Clone, Copy)]
enum PageTemplate {
    Blank,
    Meeting,
    DailyLog,
    ProjectSpec,
    ResearchNote,
}

impl PageTemplate {
    fn build(self) -> NotePage {
        let today = vellum_core::now_iso();
        let date_short: String = today.chars().take(10).collect();
        match self {
            Self::Blank => NotePage {
                title: "Untitled Page".into(),
                body: String::new(),
                tags: vec![],
                checklist: vec![],
                attachments: vec![],
                updated: today,
            },
            Self::Meeting => NotePage {
                title: format!("Meeting Note ({date_short})"),
                body: "Attendees:\n- \n\nAgenda:\n- \n\nNotes:\n\nDecisions:\n- \n\nNext Steps:\n- ".into(),
                tags: vec!["meeting".into()],
                checklist: vec![CheckItem {
                    done: false,
                    text: "Send local recap".into(),
                }],
                attachments: vec![],
                updated: today,
            },
            Self::DailyLog => NotePage {
                title: format!("Daily Log — {date_short}"),
                body: "Top Priorities:\n- \n\nProgress:\n- \n\nBlockers / Questions:\n- \n\nEnd-of-Day Reflection:\n".into(),
                tags: vec!["daily".into()],
                checklist: vec![
                    CheckItem {
                        done: false,
                        text: "Review active tasks".into(),
                    },
                    CheckItem {
                        done: false,
                        text: "Capture key takeaways".into(),
                    },
                ],
                attachments: vec![],
                updated: today,
            },
            Self::ProjectSpec => NotePage {
                title: "Project Specification".into(),
                body: "Summary:\n\nGoals:\n- \n\nNon-Goals:\n- \n\nArchitecture / Approach:\n\nRisks & Mitigations:\n- \n\nMilestones:\n- ".into(),
                tags: vec!["spec".into(), "project".into()],
                checklist: vec![
                    CheckItem {
                        done: false,
                        text: "Define success criteria".into(),
                    },
                    CheckItem {
                        done: false,
                        text: "Review scope and timeline".into(),
                    },
                ],
                attachments: vec![],
                updated: today,
            },
            Self::ResearchNote => NotePage {
                title: "Research Note".into(),
                body: "Topic / Question:\n\nKey Findings:\n- \n\nSources / References:\n- \n\nSynthesis & Open Questions:\n- ".into(),
                tags: vec!["research".into()],
                checklist: vec![CheckItem {
                    done: false,
                    text: "Verify primary sources".into(),
                }],
                attachments: vec![],
                updated: today,
            },
        }
    }
}

struct NoteApp {
    nb: Notebook,
    history: HistoryStack<Notebook>,
    path: Option<PathBuf>,
    dirty: bool,
    status: String,
    status_is_error: bool,
    prefs: SuitePreferences,
    sel_sec: usize,
    sel_page: usize,
    search: String,
    search_focus_req: bool,
    tag_filter: Option<String>,
    new_task: String,
    new_tag: String,
    new_section: String,
    rename_section_buf: String,
    renaming_section: bool,
    palette_open: bool,
    palette_query: String,
    pending_undo_nb: Option<Notebook>,
    text_edit_pushed: bool,
    // Cached search index and backlinks/tags invalidated on mutation or selection change.
    index: InvertedIndex,
    id_map: Vec<(usize, usize)>,
    all_tags: Vec<String>,
    cached_backlinks: Vec<(usize, usize, String)>,
    cached_forward_links: Vec<(String, Option<(usize, usize)>)>,
    index_dirty: bool,
    cached_sel: (usize, usize),
    // Raster image cache, live Markdown preview, and Freehand Ink sketch state.
    image_cache: ImageTextureCache,
    show_md_preview: bool,
    show_ink_panel: bool,
    ink_canvas: note_ops::InkCanvas,
    ink_color_hex: String,
    ink_width: f32,
    ink_erase_mode: bool,
    active_ink_stroke: Option<note_ops::InkStroke>,
    next_ink_id: u64,
    preview_image_path: Option<String>,
    preview_image_error: Option<String>,
}

impl NoteApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, ColorRgba::rgb(124, 58, 237));
        let nb = Notebook {
            title: "Personal Notebook".into(),
            sections: vec![
                Section {
                    name: "Quick Notes".into(),
                    pages: vec![NotePage {
                        title: "Welcome".into(),
                        body: "Organize notebooks, sections, pages, checklists, tags, and [[Ideas]] completely offline with instant ranked search.".into(),
                        tags: vec!["welcome".into(), "offline".into()],
                        checklist: vec![
                            CheckItem {
                                done: true,
                                text: "Zero cloud required".into(),
                            },
                            CheckItem {
                                done: false,
                                text: "Link notes with [[Page Title]]".into(),
                            },
                        ],
                        attachments: vec![],
                        updated: vellum_core::now_iso(),
                    }],
                },
                Section {
                    name: "Projects".into(),
                    pages: vec![NotePage {
                        title: "Ideas".into(),
                        body: "Linked from [[Welcome]]. Add roadmap thoughts here.".into(),
                        tags: vec!["roadmap".into()],
                        checklist: vec![],
                        attachments: vec![],
                        updated: vellum_core::now_iso(),
                    }],
                },
            ],
        };
        let (index, id_map) = nb.build_index();
        let all_tags = nb.all_tags();
        let mut app = Self {
            nb,
            history: HistoryStack::new(40),
            path: None,
            dirty: false,
            status: "Ready (offline inverted index active)".into(),
            status_is_error: false,
            prefs,
            sel_sec: 0,
            sel_page: 0,
            search: String::new(),
            search_focus_req: false,
            tag_filter: None,
            new_task: String::new(),
            new_tag: String::new(),
            new_section: String::new(),
            rename_section_buf: String::new(),
            renaming_section: false,
            palette_open: false,
            palette_query: String::new(),
            pending_undo_nb: None,
            text_edit_pushed: false,
            index,
            id_map,
            all_tags,
            cached_backlinks: Vec::new(),
            cached_forward_links: Vec::new(),
            index_dirty: true,
            cached_sel: (0, 0),
            image_cache: ImageTextureCache::new(),
            show_md_preview: false,
            show_ink_panel: false,
            ink_canvas: note_ops::InkCanvas::new(560.0, 220.0),
            ink_color_hex: "#111827".into(),
            ink_width: 2.5,
            ink_erase_mode: false,
            active_ink_stroke: None,
            next_ink_id: 1,
            preview_image_path: None,
            preview_image_error: None,
        };
        app.ensure_cache();
        app
    }

    fn set_ok(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_is_error = false;
    }

    fn set_err(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_is_error = true;
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.index_dirty = true;
    }

    fn push_undo(&mut self) {
        self.history.push(self.nb.clone());
    }

    fn ensure_cache(&mut self) {
        clamp_note_selection(&self.nb, &mut self.sel_sec, &mut self.sel_page);
        let cur_sel = (self.sel_sec, self.sel_page);
        if self.index_dirty {
            let (idx, map) = self.nb.build_index();
            self.index = idx;
            self.id_map = map;
            self.all_tags = self.nb.all_tags();
            if let Some(tf) = &self.tag_filter
                && !self.all_tags.iter().any(|t| t == tf)
            {
                self.tag_filter = None;
            }
            self.index_dirty = false;
            self.cached_sel = (usize::MAX, usize::MAX);
        }
        if self.cached_sel != cur_sel {
            if let Some(page) = self
                .nb
                .sections
                .get(self.sel_sec)
                .and_then(|s| s.pages.get(self.sel_page))
            {
                self.cached_backlinks = self.nb.backlinks_to(&page.title);
                self.cached_forward_links = extract_wikilinks(&page.body)
                    .into_iter()
                    .map(|lnk| {
                        let target = self.nb.find_page_by_title(&lnk);
                        (lnk, target)
                    })
                    .collect();
            } else {
                self.cached_backlinks.clear();
                self.cached_forward_links.clear();
            }
            self.cached_sel = cur_sel;
        }
    }

    fn open_notebook(&mut self) {
        let Some(p) = pick_open_file("Vellum Notebook", &["vnot", "json"]) else {
            return;
        };
        match read_json::<Notebook>(&p) {
            Ok(nb) => {
                self.nb = nb;
                self.path = Some(p.clone());
                self.dirty = false;
                self.sel_sec = 0;
                self.sel_page = 0;
                self.search.clear();
                self.tag_filter = None;
                self.renaming_section = false;
                self.pending_undo_nb = None;
                self.text_edit_pushed = false;
                self.history.clear();
                self.history.mark_saved();
                self.index_dirty = true;
                clamp_note_selection(&self.nb, &mut self.sel_sec, &mut self.sel_page);
                self.set_ok(format!("Opened {}", p.display()));
            }
            Err(e) => self.set_err(format!("Open failed: {e}")),
        }
    }

    fn save_notebook(&mut self) {
        let target = self
            .path
            .clone()
            .or_else(|| pick_save_file("Vellum Notebook", &["vnot"], "notebook.vnot"));
        let Some(p) = target else {
            return;
        };
        match atomic_write_json(&p, &self.nb, self.prefs.max_backups) {
            Ok(()) => {
                self.path = Some(p.clone());
                self.dirty = false;
                self.history.mark_saved();
                self.set_ok(format!("Saved {}", p.display()));
            }
            Err(e) => self.set_err(format!("Save failed: {e}")),
        }
    }

    fn add_page_with_template(&mut self, template: PageTemplate) {
        if self.nb.sections.is_empty() {
            self.push_undo();
            self.nb.sections.push(Section {
                name: "Quick Notes".into(),
                pages: vec![],
            });
            self.sel_sec = 0;
        } else {
            self.push_undo();
        }
        clamp_note_selection(&self.nb, &mut self.sel_sec, &mut self.sel_page);
        let page = template.build();
        let title = page.title.clone();
        if let Some(sec) = self.nb.sections.get_mut(self.sel_sec) {
            sec.pages.push(page);
            self.sel_page = sec.pages.len() - 1;
            self.tag_filter = None;
            self.search.clear();
            self.mark_dirty();
            self.set_ok(format!("Created page '{title}'"));
        }
    }

    fn create_and_jump_wikilink(&mut self, title: String) {
        if let Some((si, pi)) = self.nb.find_page_by_title(&title) {
            self.sel_sec = si;
            self.sel_page = pi;
            self.set_ok(format!("Jumped to '{title}'"));
            return;
        }
        self.push_undo();
        if self.nb.sections.is_empty() {
            self.nb.sections.push(Section {
                name: "Quick Notes".into(),
                pages: vec![],
            });
            self.sel_sec = 0;
        }
        if let Some(sec) = self.nb.sections.get_mut(self.sel_sec) {
            sec.pages.push(NotePage {
                title: title.clone(),
                body: String::new(),
                tags: vec![],
                checklist: vec![],
                attachments: vec![],
                updated: vellum_core::now_iso(),
            });
            self.sel_page = sec.pages.len() - 1;
            self.tag_filter = None;
            self.search.clear();
            self.mark_dirty();
            self.set_ok(format!("Created and opened '{title}'"));
        }
    }

    fn attach_file(&mut self) {
        let Some(p) = pick_open_file("Local file", ATTACHMENT_EXTENSIONS) else {
            return;
        };
        let path_str = p.to_string_lossy().to_string();
        if let Some(page) = self
            .nb
            .sections
            .get(self.sel_sec)
            .and_then(|s| s.pages.get(self.sel_page))
            && page.attachments.contains(&path_str)
        {
            self.set_ok("File is already attached to this page");
            return;
        }
        self.push_undo();
        if let Some(page) = self
            .nb
            .sections
            .get_mut(self.sel_sec)
            .and_then(|s| s.pages.get_mut(self.sel_page))
        {
            page.attachments.push(path_str.clone());
            page.updated = vellum_core::now_iso();
            self.mark_dirty();
            self.set_ok(format!("Attached {path_str}"));
        } else {
            self.set_err("Select or create a page first");
        }
    }

    fn export_active_markdown(&mut self) {
        let Some(page) = self
            .nb
            .sections
            .get(self.sel_sec)
            .and_then(|s| s.pages.get(self.sel_page))
        else {
            self.set_err("No active page to export");
            return;
        };
        let default_name = format!(
            "{}.md",
            page.title
                .trim()
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect::<String>()
        );
        let md = page.to_markdown();
        let Some(p) = pick_save_file("Markdown", &["md"], &default_name) else {
            return;
        };
        match std::fs::write(&p, md) {
            Ok(()) => self.set_ok(format!("Exported Markdown to {}", p.display())),
            Err(e) => self.set_err(format!("Markdown export failed: {e}")),
        }
    }

    fn export_active_html(&mut self) {
        let Some(page) = self
            .nb
            .sections
            .get(self.sel_sec)
            .and_then(|s| s.pages.get(self.sel_page))
        else {
            self.set_err("No active page to export");
            return;
        };
        let default_name = format!(
            "{}.html",
            note_ops::sanitize_attachment_filename(&page.title)
        );
        let ink_opt = if self.ink_canvas.strokes.is_empty() {
            None
        } else {
            Some(&self.ink_canvas)
        };
        let html = note_ops::export_note_html(&page.title, &page.body, &page.tags, ink_opt);
        let Some(p) = pick_save_file("HTML", &["html"], &default_name) else {
            return;
        };
        match std::fs::write(&p, html) {
            Ok(()) => self.set_ok(format!("Exported HTML to {}", p.display())),
            Err(e) => self.set_err(format!("HTML export failed: {e}")),
        }
    }

    fn export_active_pdf(&mut self) {
        let Some(page) = self
            .nb
            .sections
            .get(self.sel_sec)
            .and_then(|s| s.pages.get(self.sel_page))
        else {
            self.set_err("No active page to export");
            return;
        };
        let default_name = format!(
            "{}.pdf",
            note_ops::sanitize_attachment_filename(&page.title)
        );
        let bytes = match note_ops::export_note_pdf_bytes(&page.title, &page.body, &page.tags) {
            Ok(b) => b,
            Err(e) => {
                self.set_err(format!("PDF export failed: {e}"));
                return;
            }
        };
        let Some(p) = pick_save_file("PDF", &["pdf"], &default_name) else {
            return;
        };
        match std::fs::write(&p, bytes) {
            Ok(()) => self.set_ok(format!("Exported PDF to {}", p.display())),
            Err(e) => self.set_err(format!("PDF export failed: {e}")),
        }
    }

    fn undo(&mut self) {
        let current = self.nb.clone();
        if let Some(prev) = self.history.undo(current) {
            self.nb = prev;
            self.dirty = self.history.is_dirty_since_save();
            self.index_dirty = true;
            self.pending_undo_nb = None;
            self.text_edit_pushed = false;
            clamp_note_selection(&self.nb, &mut self.sel_sec, &mut self.sel_page);
            self.set_ok("Undid last change");
        } else {
            self.set_ok("Nothing to undo");
        }
    }

    fn redo(&mut self) {
        let current = self.nb.clone();
        if let Some(next) = self.history.redo(current) {
            self.nb = next;
            self.dirty = self.history.is_dirty_since_save();
            self.index_dirty = true;
            self.pending_undo_nb = None;
            self.text_edit_pushed = false;
            clamp_note_selection(&self.nb, &mut self.sel_sec, &mut self.sel_page);
            self.set_ok("Redid change");
        } else {
            self.set_ok("Nothing to redo");
        }
    }
}

impl eframe::App for NoteApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(124, 58, 237);
        let ctx = ui.ctx().clone();

        // Global shortcuts when Command Palette is closed.
        if !self.palette_open {
            let (do_save, do_open, do_undo, do_redo, do_find) = ctx.input(|i| {
                (
                    i.modifiers.command && i.key_pressed(egui::Key::S),
                    i.modifiers.command && i.key_pressed(egui::Key::O),
                    i.modifiers.command && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                    i.modifiers.command
                        && (i.key_pressed(egui::Key::Y)
                            || (i.modifiers.shift && i.key_pressed(egui::Key::Z))),
                    i.modifiers.command && i.key_pressed(egui::Key::F),
                )
            });
            if do_save {
                self.save_notebook();
            } else if do_open {
                self.open_notebook();
            } else if do_undo {
                self.undo();
            } else if do_redo {
                self.redo();
            } else if do_find {
                self.search_focus_req = true;
            }
        }

        let cmds = [
            ("New Blank Page", ""),
            ("New Meeting Notes Template", ""),
            ("New Daily Log Template", ""),
            ("New Project Spec Template", ""),
            ("New Research Note Template", ""),
            ("Open .vnot Notebook", "Ctrl+O"),
            ("Save .vnot Notebook", "Ctrl+S"),
            ("Search Notes", "Ctrl+F"),
            ("Undo", "Ctrl+Z"),
            ("Redo", "Ctrl+Y"),
            ("Attach Local File Reference", ""),
            ("Export Active Page as Markdown (.md)", ""),
            ("Export Active Page as HTML (.html)", ""),
            ("Export Active Page as PDF (.pdf)", ""),
        ];
        if let Some(i) =
            draw_command_palette(&ctx, &mut self.palette_open, &mut self.palette_query, &cmds)
        {
            match i {
                0 => self.add_page_with_template(PageTemplate::Blank),
                1 => self.add_page_with_template(PageTemplate::Meeting),
                2 => self.add_page_with_template(PageTemplate::DailyLog),
                3 => self.add_page_with_template(PageTemplate::ProjectSpec),
                4 => self.add_page_with_template(PageTemplate::ResearchNote),
                5 => self.open_notebook(),
                6 => self.save_notebook(),
                7 => self.search_focus_req = true,
                8 => self.undo(),
                9 => self.redo(),
                10 => self.attach_file(),
                11 => self.export_active_markdown(),
                12 => self.export_active_html(),
                13 => self.export_active_pdf(),
                _ => {}
            }
        }

        egui::Panel::top("note_top").show(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Note",
                &self.nb.title,
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vnot... (Ctrl+O)").clicked() {
                        self.open_notebook();
                        ui.close();
                    }
                    if ui.button("Save .vnot... (Ctrl+S)").clicked() {
                        self.save_notebook();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Export Active Page as Markdown...").clicked() {
                        self.export_active_markdown();
                        ui.close();
                    }
                    if ui.button("Export Active Page as HTML...").clicked() {
                        self.export_active_html();
                        ui.close();
                    }
                    if ui.button("Export Active Page as PDF...").clicked() {
                        self.export_active_pdf();
                        ui.close();
                    }
                });
                ui.menu_button("Templates", |ui| {
                    if ui.button("Blank Page").clicked() {
                        self.add_page_with_template(PageTemplate::Blank);
                        ui.close();
                    }
                    if ui.button("Meeting Notes").clicked() {
                        self.add_page_with_template(PageTemplate::Meeting);
                        ui.close();
                    }
                    if ui.button("Daily Log").clicked() {
                        self.add_page_with_template(PageTemplate::DailyLog);
                        ui.close();
                    }
                    if ui.button("Project Spec").clicked() {
                        self.add_page_with_template(PageTemplate::ProjectSpec);
                        ui.close();
                    }
                    if ui.button("Research Note").clicked() {
                        self.add_page_with_template(PageTemplate::ResearchNote);
                        ui.close();
                    }
                });
                if ui
                    .add_enabled(self.history.can_undo(), egui::Button::new("Undo").small())
                    .on_hover_text("Undo (Ctrl+Z)")
                    .clicked()
                {
                    self.undo();
                }
                if ui
                    .add_enabled(self.history.can_redo(), egui::Button::new("Redo").small())
                    .on_hover_text("Redo (Ctrl+Y)")
                    .clicked()
                {
                    self.redo();
                }
                ui.separator();
                ui.label("Search:");
                let search_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("Ranked search (Ctrl+F)...")
                        .desired_width(220.0),
                );
                if self.search_focus_req {
                    search_resp.request_focus();
                    self.search_focus_req = false;
                }
                if !self.search.is_empty() && ui.small_button("×").clicked() {
                    self.search.clear();
                }
                if ui.small_button("Attach File").clicked() {
                    self.attach_file();
                }
                if ui
                    .small_button("Insert Image Preview")
                    .on_hover_text("Load and preview a local raster image (PNG/JPEG/BMP/WebP)")
                    .clicked()
                    && let Some(p) = pick_open_file("Image", &["png", "jpg", "jpeg", "bmp", "webp"])
                {
                    let p_str = p.display().to_string();
                    self.image_cache.remove(&p_str);
                    match self.image_cache.get_or_load_file(&ctx, &p) {
                        Ok(_) => {
                            self.preview_image_path = Some(p_str.clone());
                            self.preview_image_error = None;
                            self.set_ok(format!("Loaded image preview: {p_str}"));
                        }
                        Err(err) => {
                            self.preview_image_path = Some(p_str);
                            self.preview_image_error = Some(err.clone());
                            self.set_err(format!("Image load failed: {err}"));
                        }
                    }
                }
                ui.separator();
                ui.toggle_value(&mut self.show_md_preview, "MD Preview")
                    .on_hover_text(
                        "Toggle live Markdown/Rich preview with clickable [[WikiLinks]]",
                    );
                ui.toggle_value(&mut self.show_ink_panel, "Sketch / Ink")
                    .on_hover_text("Toggle freehand Ink sketch canvas");
            });
        });

        // Rebuild cached inverted index, tags, and links only when invalidated.
        self.ensure_cache();

        egui::Panel::bottom("note_bottom").show(ui, |ui| {
            ui.horizontal(|ui| {
                draw_toast_or_status(ui, &self.status, self.status_is_error);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.small(format!(
                        "{} sections | {} pages | {} indexed terms | Ctrl+K commands",
                        self.nb.sections.len(),
                        self.index.doc_count(),
                        self.index.term_count()
                    ));
                });
            });
        });

        egui::Panel::left("note_sections")
            .default_size(180.0)
            .show(ui, |ui| {
                ui.heading("Sections");
                let mut delete_sec: Option<usize> = None;
                for (i, s) in self.nb.sections.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let label = format!("{} ({})", s.name, s.pages.len());
                        if ui.selectable_label(i == self.sel_sec, label).clicked() {
                            self.sel_sec = i;
                            self.sel_page = 0;
                            self.renaming_section = false;
                        }
                        if i == self.sel_sec {
                            if ui
                                .small_button("✎")
                                .on_hover_text("Rename section")
                                .clicked()
                            {
                                self.rename_section_buf = s.name.clone();
                                self.renaming_section = !self.renaming_section;
                            }
                            if ui
                                .small_button("×")
                                .on_hover_text("Delete section")
                                .clicked()
                            {
                                delete_sec = Some(i);
                            }
                        }
                    });
                }
                if self.renaming_section && self.nb.sections.get(self.sel_sec).is_some() {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.rename_section_buf)
                                .desired_width(110.0),
                        );
                        if ui.small_button("OK").clicked() {
                            let clean = self.rename_section_buf.trim().to_string();
                            if clean.is_empty() {
                                self.set_err("Section name cannot be empty");
                            } else {
                                self.push_undo();
                                if let Some(sec_mut) = self.nb.sections.get_mut(self.sel_sec) {
                                    sec_mut.name = clean;
                                    self.mark_dirty();
                                    self.set_ok("Renamed section");
                                }
                                self.renaming_section = false;
                            }
                        }
                    });
                }
                if let Some(di) = delete_sec {
                    if self.nb.sections.len() <= 1 {
                        self.set_err("Cannot delete the last remaining section");
                    } else {
                        self.push_undo();
                        self.nb.sections.remove(di);
                        clamp_note_selection(&self.nb, &mut self.sel_sec, &mut self.sel_page);
                        self.renaming_section = false;
                        self.mark_dirty();
                        self.set_ok("Deleted section");
                    }
                }
                ui.separator();
                ui.add(egui::TextEdit::singleline(&mut self.new_section).hint_text("Section name"));
                if ui.small_button("+ Section").clicked() {
                    let name = self.new_section.trim().to_string();
                    self.new_section.clear();
                    if name.is_empty() {
                        self.set_err("Section name cannot be empty");
                    } else {
                        self.push_undo();
                        self.nb.sections.push(Section {
                            name: name.clone(),
                            pages: vec![NotePage {
                                title: "New Page".into(),
                                body: String::new(),
                                tags: vec![],
                                checklist: vec![],
                                attachments: vec![],
                                updated: vellum_core::now_iso(),
                            }],
                        });
                        self.sel_sec = self.nb.sections.len() - 1;
                        self.sel_page = 0;
                        self.mark_dirty();
                        self.set_ok(format!("Added section '{name}'"));
                    }
                }
                if !self.all_tags.is_empty() {
                    ui.separator();
                    ui.strong("Filter by Tag");
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .selectable_label(self.tag_filter.is_none(), "All")
                            .clicked()
                        {
                            self.tag_filter = None;
                        }
                        for tag in self.all_tags.clone() {
                            let active = self.tag_filter.as_deref() == Some(tag.as_str());
                            if ui.selectable_label(active, format!("#{tag}")).clicked() {
                                self.tag_filter = if active { None } else { Some(tag) };
                            }
                        }
                    });
                }
            });

        egui::Panel::left("note_pages")
            .default_size(220.0)
            .show(ui, |ui| {
                if !self.search.trim().is_empty() {
                    ui.heading("Search Results");
                    let hits = self.index.search(&self.search, 25);
                    if hits.is_empty() {
                        ui.weak("No matching pages.");
                    } else {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for hit in hits {
                                if let Some(&(si, pi)) = self.id_map.get(hit.doc_id) {
                                    let snippet = self
                                        .nb
                                        .sections
                                        .get(si)
                                        .and_then(|s| s.pages.get(pi))
                                        .map(|p| {
                                            extract_snippet(
                                                &format!("{} {}", p.body, p.tags.join(" ")),
                                                &self.search,
                                                36,
                                            )
                                        })
                                        .unwrap_or_default();
                                    let selected = si == self.sel_sec && pi == self.sel_page;
                                    let resp = ui.selectable_label(
                                        selected,
                                        format!("{} ({:.1})", hit.title, hit.score),
                                    );
                                    if resp.clicked() {
                                        self.sel_sec = si;
                                        self.sel_page = pi;
                                    }
                                    if !snippet.is_empty() {
                                        ui.small(egui::RichText::new(snippet).weak());
                                    }
                                    ui.add_space(3.0);
                                }
                            }
                        });
                    }
                } else if let Some(filter_tag) = self.tag_filter.clone() {
                    ui.heading(format!("#{filter_tag}"));
                    let mut count = 0usize;
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for (si, sec) in self.nb.sections.iter().enumerate() {
                            for (pi, page) in sec.pages.iter().enumerate() {
                                if !page
                                    .tags
                                    .iter()
                                    .any(|t| t.trim().eq_ignore_ascii_case(&filter_tag))
                                {
                                    continue;
                                }
                                count += 1;
                                if ui
                                    .selectable_label(
                                        si == self.sel_sec && pi == self.sel_page,
                                        format!("{} ({})", page.title, sec.name),
                                    )
                                    .clicked()
                                {
                                    self.sel_sec = si;
                                    self.sel_page = pi;
                                }
                            }
                        }
                        if count == 0 {
                            ui.weak("No pages with this tag.");
                        }
                    });
                    ui.separator();
                    if ui.small_button("Clear Tag Filter").clicked() {
                        self.tag_filter = None;
                    }
                } else {
                    ui.heading("Pages");
                    let mut page_op: Option<(&str, usize)> = None;
                    if let Some(sec) = self.nb.sections.get(self.sel_sec) {
                        if sec.pages.is_empty() {
                            ui.weak("No pages in this section.");
                        }
                        egui::ScrollArea::vertical()
                            .max_height((ui.available_height() - 40.0).max(80.0))
                            .show(ui, |ui| {
                                for (pi, page) in sec.pages.iter().enumerate() {
                                    let is_sel = pi == self.sel_page;
                                    ui.horizontal(|ui| {
                                        if ui.selectable_label(is_sel, &page.title).clicked() {
                                            self.sel_page = pi;
                                        }
                                        if is_sel {
                                            if ui
                                                .add_enabled(pi > 0, egui::Button::new("↑").small())
                                                .on_hover_text("Move page up")
                                                .clicked()
                                            {
                                                page_op = Some(("up", pi));
                                            }
                                            if ui
                                                .add_enabled(
                                                    pi + 1 < sec.pages.len(),
                                                    egui::Button::new("↓").small(),
                                                )
                                                .on_hover_text("Move page down")
                                                .clicked()
                                            {
                                                page_op = Some(("down", pi));
                                            }
                                            if ui
                                                .small_button("×")
                                                .on_hover_text("Delete page")
                                                .clicked()
                                            {
                                                page_op = Some(("del", pi));
                                            }
                                        }
                                    });
                                }
                            });
                    } else {
                        ui.weak("Create a section to add pages.");
                    }
                    if let Some((op, pi)) = page_op {
                        self.push_undo();
                        if let Some(sec) = self.nb.sections.get_mut(self.sel_sec) {
                            match op {
                                "up" if pi > 0 => {
                                    sec.pages.swap(pi, pi - 1);
                                    self.sel_page = pi - 1;
                                    self.mark_dirty();
                                }
                                "down" if pi + 1 < sec.pages.len() => {
                                    sec.pages.swap(pi, pi + 1);
                                    self.sel_page = pi + 1;
                                    self.mark_dirty();
                                }
                                "del" if pi < sec.pages.len() => {
                                    sec.pages.remove(pi);
                                    self.mark_dirty();
                                    self.set_ok("Deleted page");
                                }
                                _ => {}
                            }
                        }
                        clamp_note_selection(&self.nb, &mut self.sel_sec, &mut self.sel_page);
                    }
                    ui.separator();
                    if ui.small_button("+ Page").clicked() {
                        self.add_page_with_template(PageTemplate::Blank);
                    }
                }
            });

        egui::CentralPanel::default().show(ui, |ui| {
            let mut jump_target: Option<(usize, usize)> = None;
            let mut create_link: Option<String> = None;
            let mut export_ink_html = false;
            let mut clear_img_preview = false;
            let mut page_edited = false;
            let mut text_changed = false;
            let mut text_gained_focus = false;
            let mut any_text_focused = false;
            let mut toggle_task: Option<(usize, bool)> = None;
            let mut remove_tag_idx: Option<usize> = None;
            let mut add_tag_val: Option<String> = None;
            let mut remove_task_idx: Option<usize> = None;
            let mut add_task_val: Option<String> = None;
            let mut remove_attach_idx: Option<usize> = None;

            if let Some(page) = self
                .nb
                .sections
                .get_mut(self.sel_sec)
                .and_then(|s| s.pages.get_mut(self.sel_page))
            {
                let title_resp = ui.add(
                    egui::TextEdit::singleline(&mut page.title)
                        .font(egui::FontId::proportional(20.0))
                        .hint_text("Page title")
                        .desired_width(f32::INFINITY),
                );
                any_text_focused |= title_resp.has_focus();
                text_gained_focus |= title_resp.gained_focus();
                if title_resp.changed() {
                    text_changed = true;
                    page_edited = true;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.small("Tags:");
                    for (ti, t) in page.tags.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui
                                .small_button(format!("#{t}"))
                                .on_hover_text("Filter by this tag")
                                .clicked()
                            {
                                self.tag_filter = Some(t.to_lowercase());
                            }
                            if ui.small_button("×").on_hover_text("Remove tag").clicked() {
                                remove_tag_idx = Some(ti);
                            }
                        });
                    }
                    let tag_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.new_tag)
                            .hint_text("add tag")
                            .desired_width(84.0),
                    );
                    let enter_tag =
                        tag_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.small_button("+").clicked() || enter_tag {
                        let clean = self.new_tag.trim().trim_start_matches('#').to_string();
                        self.new_tag.clear();
                        if !clean.is_empty() {
                            add_tag_val = Some(clean);
                        }
                    }
                });
                ui.small(egui::RichText::new(format!("Updated: {}", page.updated)).weak());
                ui.separator();

                let body_resp = ui.add(
                    egui::TextEdit::multiline(&mut page.body)
                        .hint_text("Write notes here... Use [[Page Title]] to link other pages.")
                        .desired_rows(11)
                        .desired_width(f32::INFINITY),
                );
                any_text_focused |= body_resp.has_focus();
                text_gained_focus |= body_resp.gained_focus();
                if body_resp.changed() {
                    text_changed = true;
                    page_edited = true;
                }

                // Forward [[WikiLink]] clickable navigation bar.
                if !self.cached_forward_links.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.small("Links:");
                        for (lnk, target) in &self.cached_forward_links {
                            if let Some(pos) = *target {
                                if ui.link(format!("→ {lnk}")).clicked() {
                                    jump_target = Some(pos);
                                }
                            } else if ui.small_button(format!("+ Create & Jump: {lnk}")).clicked() {
                                create_link = Some(lnk.clone());
                            }
                        }
                    });
                }

                // Live Markdown / Rich Preview panel.
                if self.show_md_preview {
                    ui.separator();
                    ui.strong("Live Markdown Preview");
                    let mut preview_link: Option<String> = None;
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("note_md_preview_scroll")
                            .max_height(260.0)
                            .show(ui, |ui| {
                                render_md_preview(ui, &page.body, &mut preview_link);
                            });
                    });
                    if let Some(lnk) = preview_link {
                        create_link = Some(lnk);
                    }
                }

                // Optional local raster image preview.
                if let Some(ref img_path_str) = self.preview_image_path {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.strong("Image Preview");
                        ui.small(img_path_str);
                        if ui.small_button("Clear").clicked() {
                            clear_img_preview = true;
                        }
                    });
                    match self
                        .image_cache
                        .get_or_load_file(&ctx, std::path::Path::new(img_path_str))
                    {
                        Ok(tex) => {
                            let nat = tex.size_vec2();
                            let max_w = ui.available_width().clamp(120.0, 560.0);
                            let max_h = 260.0;
                            let scale = (max_w / nat.x.max(1.0))
                                .min(max_h / nat.y.max(1.0))
                                .min(1.0);
                            let draw_size = egui::vec2(nat.x * scale, nat.y * scale);
                            ui.add(egui::Image::new(tex).fit_to_exact_size(draw_size));
                        }
                        Err(err) => {
                            ui.colored_label(
                                egui::Color32::from_rgb(220, 38, 38),
                                format!("Image error: {err}"),
                            );
                        }
                    }
                } else if let Some(ref err) = self.preview_image_error {
                    ui.colored_label(
                        egui::Color32::from_rgb(220, 38, 38),
                        format!("Image error: {err}"),
                    );
                }

                // Freehand Ink / Sketch canvas panel.
                if self.show_ink_panel {
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("Freehand Sketch / Ink");
                        for (label, hex) in INK_COLORS {
                            let col = parse_hex_to_color32(hex);
                            let selected = !self.ink_erase_mode && self.ink_color_hex == *hex;
                            let btn =
                                egui::Button::new(egui::RichText::new("●").color(col).strong())
                                    .selected(selected);
                            if ui.add(btn).on_hover_text(*label).clicked() {
                                self.ink_color_hex = (*hex).to_string();
                                self.ink_erase_mode = false;
                            }
                        }
                        ui.small("W:");
                        ui.add(
                            egui::DragValue::new(&mut self.ink_width)
                                .range(0.5..=24.0)
                                .speed(0.2),
                        );
                        ui.toggle_value(&mut self.ink_erase_mode, "Erase");
                        if ui.small_button("Undo").clicked() {
                            self.ink_canvas.undo();
                        }
                        if ui.small_button("Redo").clicked() {
                            self.ink_canvas.redo();
                        }
                        if ui.small_button("Clear").clicked() {
                            self.ink_canvas.strokes.clear();
                            self.active_ink_stroke = None;
                        }
                        if ui
                            .small_button("Export SVG to HTML")
                            .on_hover_text("Export active note with embedded sketch SVG as HTML")
                            .clicked()
                        {
                            export_ink_html = true;
                        }
                        ui.small(format!("{} stroke(s)", self.ink_canvas.strokes.len()));
                    });

                    let desired = egui::vec2(self.ink_canvas.width, self.ink_canvas.height);
                    let (rect, resp) =
                        ui.allocate_exact_size(desired, egui::Sense::click_and_drag());
                    let painter = ui.painter_at(rect);
                    let bg = if ui.visuals().dark_mode {
                        egui::Color32::from_rgb(24, 30, 42)
                    } else {
                        egui::Color32::WHITE
                    };
                    painter.rect_filled(rect, 4.0, bg);
                    painter.rect_stroke(
                        rect,
                        4.0,
                        egui::Stroke::new(1.0, ui.visuals().weak_text_color()),
                        egui::StrokeKind::Inside,
                    );

                    if let Some(pos) = resp.interact_pointer_pos() {
                        let local = pos - rect.min;
                        if self.ink_erase_mode {
                            if resp.clicked() || resp.dragged() {
                                let radius = (self.ink_width * 2.5).max(10.0);
                                self.ink_canvas.erase_near(local.x, local.y, radius);
                            }
                        } else if resp.drag_started() {
                            let id = self.next_ink_id;
                            self.next_ink_id += 1;
                            self.active_ink_stroke = Some(note_ops::InkStroke {
                                id,
                                color_hex: self.ink_color_hex.clone(),
                                width: self.ink_width,
                                points: vec![note_ops::InkPoint {
                                    x: local.x,
                                    y: local.y,
                                    pressure: 1.0,
                                }],
                            });
                        } else if resp.dragged()
                            && let Some(ref mut stroke) = self.active_ink_stroke
                        {
                            stroke.points.push(note_ops::InkPoint {
                                x: local.x,
                                y: local.y,
                                pressure: 1.0,
                            });
                        }
                    }
                    if resp.drag_stopped()
                        && let Some(stroke) = self.active_ink_stroke.take()
                    {
                        self.ink_canvas.add_stroke(stroke);
                    }

                    for stroke in &self.ink_canvas.strokes {
                        let col = parse_hex_to_color32(&stroke.color_hex);
                        let pts: Vec<egui::Pos2> = stroke
                            .points
                            .iter()
                            .map(|p| rect.min + egui::vec2(p.x, p.y))
                            .collect();
                        if pts.len() >= 2 {
                            painter
                                .add(egui::Shape::line(pts, egui::Stroke::new(stroke.width, col)));
                        } else if let Some(&pt) = pts.first() {
                            painter.circle_filled(pt, (stroke.width * 0.5).max(1.0), col);
                        }
                    }
                    if let Some(ref stroke) = self.active_ink_stroke {
                        let col = parse_hex_to_color32(&stroke.color_hex);
                        let pts: Vec<egui::Pos2> = stroke
                            .points
                            .iter()
                            .map(|p| rect.min + egui::vec2(p.x, p.y))
                            .collect();
                        if pts.len() >= 2 {
                            painter
                                .add(egui::Shape::line(pts, egui::Stroke::new(stroke.width, col)));
                        }
                    }
                }

                ui.separator();
                let done_count = page.checklist.iter().filter(|c| c.done).count();
                let total_count = page.checklist.len();
                ui.horizontal(|ui| {
                    ui.strong(format!("Checklist ({done_count}/{total_count} done)"));
                    if total_count > 0 {
                        ui.add(
                            egui::ProgressBar::new(done_count as f32 / total_count as f32)
                                .desired_width(120.0),
                        );
                    }
                });
                for (ci, item) in page.checklist.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        let mut done = item.done;
                        if ui.checkbox(&mut done, "").changed() {
                            toggle_task = Some((ci, done));
                        }
                        let item_resp = ui.add(
                            egui::TextEdit::singleline(&mut item.text)
                                .desired_width((ui.available_width() - 36.0).max(120.0)),
                        );
                        any_text_focused |= item_resp.has_focus();
                        text_gained_focus |= item_resp.gained_focus();
                        if item_resp.changed() {
                            text_changed = true;
                            page_edited = true;
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text("Delete checklist item")
                            .clicked()
                        {
                            remove_task_idx = Some(ci);
                        }
                    });
                }
                ui.horizontal(|ui| {
                    let task_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.new_task)
                            .hint_text("Add checklist item...")
                            .desired_width(260.0),
                    );
                    let enter_task =
                        task_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.small_button("+ Add").clicked() || enter_task {
                        let clean = self.new_task.trim().to_string();
                        self.new_task.clear();
                        if !clean.is_empty() {
                            add_task_val = Some(clean);
                        }
                    }
                });

                if !page.attachments.is_empty() {
                    ui.separator();
                    ui.strong("Attachments (local refs)");
                    for (ai, a) in page.attachments.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let exists = std::path::Path::new(a).exists();
                            if exists {
                                ui.small(a);
                            } else {
                                ui.colored_label(
                                    egui::Color32::from_rgb(217, 119, 6),
                                    format!("{a} (missing)"),
                                );
                            }
                            if ui
                                .small_button("×")
                                .on_hover_text("Remove attachment reference")
                                .clicked()
                            {
                                remove_attach_idx = Some(ai);
                            }
                        });
                    }
                }
            } else {
                ui.weak("No page selected. Use '+ Page' or Templates to create one.");
            }

            // Capture true pre-edit snapshot when a text field gains focus, and push it
            // onto the undo stack on the first edit of that focus session.
            if text_changed && !self.text_edit_pushed {
                if let Some(snap) = self.pending_undo_nb.take() {
                    self.history.push(snap);
                    self.text_edit_pushed = true;
                }
            }
            if text_gained_focus && !text_changed {
                self.pending_undo_nb = Some(self.nb.clone());
                self.text_edit_pushed = false;
            }
            if !any_text_focused && !text_changed {
                self.pending_undo_nb = None;
                self.text_edit_pushed = false;
            }

            let discrete_mutation = toggle_task.is_some()
                || remove_tag_idx.is_some()
                || add_tag_val.is_some()
                || remove_task_idx.is_some()
                || add_task_val.is_some()
                || remove_attach_idx.is_some();

            if discrete_mutation {
                self.push_undo();
            }

            if let Some(page) = self
                .nb
                .sections
                .get_mut(self.sel_sec)
                .and_then(|s| s.pages.get_mut(self.sel_page))
            {
                if let Some((ci, done)) = toggle_task
                    && let Some(item) = page.checklist.get_mut(ci)
                {
                    item.done = done;
                    page_edited = true;
                }
                if let Some(ti) = remove_tag_idx
                    && ti < page.tags.len()
                {
                    page.tags.remove(ti);
                    page_edited = true;
                }
                if let Some(tag) = add_tag_val
                    && !page.tags.iter().any(|t| t.eq_ignore_ascii_case(&tag))
                {
                    page.tags.push(tag);
                    page_edited = true;
                }
                if let Some(ci) = remove_task_idx
                    && ci < page.checklist.len()
                {
                    page.checklist.remove(ci);
                    page_edited = true;
                }
                if let Some(task) = add_task_val {
                    page.checklist.push(CheckItem {
                        done: false,
                        text: task,
                    });
                    page_edited = true;
                }
                if let Some(ai) = remove_attach_idx
                    && ai < page.attachments.len()
                {
                    page.attachments.remove(ai);
                    page_edited = true;
                }
                if page_edited {
                    page.updated = vellum_core::now_iso();
                    self.mark_dirty();
                }
            }

            if !self.cached_backlinks.is_empty() {
                ui.separator();
                ui.strong("Backlinks");
                for (si, pi, title) in &self.cached_backlinks {
                    if ui.link(format!("← {title}")).clicked() {
                        jump_target = Some((*si, *pi));
                    }
                }
            }

            if let Some((si, pi)) = jump_target {
                self.sel_sec = si;
                self.sel_page = pi;
            }
            if let Some(title) = create_link {
                self.create_and_jump_wikilink(title);
            }
            if clear_img_preview {
                self.preview_image_path = None;
                self.preview_image_error = None;
            }
            if export_ink_html {
                self.export_active_html();
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app("Vellum Note — Offline Notebooks", [1120.0, 720.0], |cc| {
        Box::new(NoteApp::new(cc))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_notebook() -> Notebook {
        Notebook {
            title: "Test".into(),
            sections: vec![
                Section {
                    name: "Alpha".into(),
                    pages: vec![
                        NotePage {
                            title: "Home".into(),
                            body:
                                "See [[  Ideas  ]] and [[ideas]] and [[ Roadmap ]]. Empty: [[   ]]."
                                    .into(),
                            tags: vec!["index".into()],
                            checklist: vec![CheckItem {
                                done: true,
                                text: "Write intro".into(),
                            }],
                            attachments: vec![],
                            updated: "2026-01-01T00:00:00Z".into(),
                        },
                        NotePage {
                            title: "Ideas".into(),
                            body: "Back to [[home]].".into(),
                            tags: vec![],
                            checklist: vec![],
                            attachments: vec![],
                            updated: "2026-01-01T00:00:00Z".into(),
                        },
                    ],
                },
                Section {
                    name: "Beta".into(),
                    pages: vec![],
                },
            ],
        }
    }

    #[test]
    fn extract_wikilinks_parses_trims_and_deduplicates() {
        let links = extract_wikilinks(
            "Check [[  Alpha ]], [[alpha]], [[Beta Note]], [[   ]], and unclosed [[Oops",
        );
        assert_eq!(links, vec!["Alpha", "Beta Note"]);
    }

    #[test]
    fn backlinks_are_case_insensitive_and_trimmed() {
        let nb = sample_notebook();
        let bl = nb.backlinks_to("  IDEAS ");
        assert_eq!(bl.len(), 1);
        assert_eq!(bl[0], (0, 0, "Home".to_string()));
        assert_eq!(nb.find_page_by_title("  home "), Some((0, 0)));
    }

    #[test]
    fn safe_empty_section_and_page_navigation() {
        let empty = Notebook {
            title: "Empty".into(),
            sections: vec![],
        };
        let (mut s, mut p) = (5, 9);
        clamp_note_selection(&empty, &mut s, &mut p);
        assert_eq!((s, p), (0, 0));

        let nb = sample_notebook();
        let (mut s2, mut p2) = (1, 7);
        clamp_note_selection(&nb, &mut s2, &mut p2);
        assert_eq!((s2, p2), (1, 0)); // Beta has 0 pages
    }

    #[test]
    fn markdown_export_includes_tags_body_and_checklist() {
        let nb = sample_notebook();
        let md = nb.sections[0].pages[0].to_markdown();
        assert!(md.starts_with("# Home\n"));
        assert!(md.contains("#index"));
        assert!(md.contains("- [x] Write intro"));
    }
}
