//! Vellum Write — Offline Word Processor with rich styles, TOC, track changes,
//! comments, grammar lint, Levenshtein spellcheck, mail merge, interop charts,
//! Command Palette (Ctrl+K), keyboard shortcuts, cached analysis, and
//! DOCX/ODT/RTF/TXT/PDF conversion.

use eframe::egui;
use std::collections::HashSet;
use std::path::PathBuf;
use vellum_core::{
    ColorRgba, HistoryStack, PageOrientation, PageSize, SuitePreferences,
    interchange::{InterchangeEnvelope, VellumPayload},
};
use vellum_doc::{
    DocBlock, DocImage, DocStats, DocTable, Document, Footnote, GrammarIssue, Paragraph,
    ParagraphStyle, SpellChecker, TextAlign, TocEntry,
};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    ImageTextureCache, apply_vellum_theme, draw_app_header, draw_chart, draw_command_palette,
    draw_status_bar, pick_open_file, pick_save_file, run_vellum_app, to_egui_color,
};

mod write_ops;

const FONT_FAMILIES: &[&str] = &["Helvetica", "Times Roman", "Courier"];

enum TableAction {
    ToggleHeader(usize),
    AddRow(usize),
    DelRow(usize),
    AddCol(usize),
    DelCol(usize),
}

fn clamp_selected_block(selected: usize, block_count: usize) -> usize {
    if block_count == 0 {
        0
    } else {
        selected.min(block_count - 1)
    }
}

fn move_block_target(blocks_len: usize, idx: usize, delta: isize) -> Option<usize> {
    if blocks_len < 2 || idx >= blocks_len {
        return None;
    }
    let next = idx as isize + delta;
    if next < 0 || next >= blocks_len as isize {
        return None;
    }
    Some(next as usize)
}

fn revision_status_label(accepted: Option<bool>) -> &'static str {
    match accepted {
        None => "Pending",
        Some(true) => "Accepted",
        Some(false) => "Rejected",
    }
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '\'' || c == '\u{2019}'
}

fn replace_word_in_block(text: &str, target: &str, replacement: &str) -> Option<String> {
    if target.is_empty() {
        return None;
    }
    let mut search_from = 0usize;
    while let Some(rel) = text[search_from..].find(target) {
        let start = search_from + rel;
        let end = start + target.len();
        let left_ok = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word_char(c));
        let right_ok = text[end..].chars().next().is_none_or(|c| !is_word_char(c));
        if left_ok && right_ok {
            let mut out = String::with_capacity(text.len() + replacement.len());
            out.push_str(&text[..start]);
            out.push_str(replacement);
            out.push_str(&text[end..]);
            return Some(out);
        }
        search_from = end;
    }
    None
}

fn egui_halign(align: TextAlign) -> egui::Align {
    match align {
        TextAlign::Left | TextAlign::Justify => egui::Align::LEFT,
        TextAlign::Center => egui::Align::Center,
        TextAlign::Right => egui::Align::RIGHT,
    }
}

fn resolve_editor_color(
    color: ColorRgba,
    dark_mode: bool,
    fallback: egui::Color32,
) -> egui::Color32 {
    if dark_mode && color.r < 32 && color.g < 32 && color.b < 32 {
        fallback
    } else {
        to_egui_color(color)
    }
}

fn editor_font_id(family: &str, size_pt: f32, is_code: bool) -> egui::FontId {
    let size = size_pt.clamp(10.0, 28.0);
    let lower = family.to_ascii_lowercase();
    if is_code || lower.contains("courier") || lower.contains("mono") {
        egui::FontId::monospace(size)
    } else {
        egui::FontId::proportional(size)
    }
}

struct WriteApp {
    doc: Document,
    history: HistoryStack<Document>,
    path: Option<PathBuf>,
    dirty: bool,
    status: String,
    prefs: SuitePreferences,
    selected_block: usize,
    find_query: String,
    replace_text: String,
    find_case_sensitive: bool,
    inspector_tab: u8, // 0=closed, 1=Find, 2=Lint, 3=TOC, 4=Review, 5=Layout, 6=Merge
    spell: SpellChecker,
    new_footnote: String,
    new_comment: String,
    merge_fields: Vec<(String, String)>,
    palette_open: bool,
    palette_query: String,
    raw_edit_spans: HashSet<usize>,
    table_col_width: f32,
    image_cache: ImageTextureCache,
    span_start: usize,
    span_end: usize,
    visible_range_info: String,

    // Undo / Track Changes coalescing (avoids per-keystroke storms).
    editing_block_origin: Option<(usize, String)>,
    undo_pushed_for_focus: bool,
    layout_undo_pushed: bool,

    // Cached analysis to avoid recomputing stats/find/lint/TOC every frame.
    stats_dirty: bool,
    cached_stats: DocStats,
    find_dirty: bool,
    cached_find_query: String,
    cached_find_case: bool,
    cached_find_hits: usize,
    lint_dirty: bool,
    cached_misspelled: Vec<(usize, String, Vec<String>)>,
    cached_grammar: Vec<GrammarIssue>,
    toc_dirty: bool,
    cached_toc: Vec<TocEntry>,
}

impl WriteApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        let accent = ColorRgba::rgb(37, 99, 235);
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, accent);
        let doc = Document::from_template("report");
        let cached_stats = doc.stats();
        Self {
            doc,
            history: HistoryStack::new(64),
            path: None,
            dirty: false,
            status: "Ready (offline) — Press Ctrl+K for Command Palette".into(),
            prefs,
            selected_block: 0,
            find_query: String::new(),
            replace_text: String::new(),
            find_case_sensitive: false,
            inspector_tab: 0,
            spell: SpellChecker::new(),
            new_footnote: String::new(),
            new_comment: String::new(),
            merge_fields: vec![
                ("NAME".into(), "Asha Rao".into()),
                ("PROJECT".into(), "Vellum Suite".into()),
            ],
            palette_open: false,
            palette_query: String::new(),
            raw_edit_spans: HashSet::new(),
            table_col_width: 120.0,
            image_cache: ImageTextureCache::new(),
            span_start: 0,
            span_end: 0,
            visible_range_info: String::new(),
            editing_block_origin: None,
            undo_pushed_for_focus: false,
            layout_undo_pushed: false,
            stats_dirty: false,
            cached_stats,
            find_dirty: true,
            cached_find_query: String::new(),
            cached_find_case: false,
            cached_find_hits: 0,
            lint_dirty: true,
            cached_misspelled: Vec::new(),
            cached_grammar: Vec::new(),
            toc_dirty: true,
            cached_toc: Vec::new(),
        }
    }

    fn mark_cache_dirty(&mut self) {
        self.stats_dirty = true;
        self.find_dirty = true;
        self.lint_dirty = true;
        self.toc_dirty = true;
    }

    fn ensure_caches(&mut self) {
        if self.stats_dirty {
            self.cached_stats = self.doc.stats();
            self.stats_dirty = false;
        }
        if self.inspector_tab == 1
            && (self.find_dirty
                || self.cached_find_query != self.find_query
                || self.cached_find_case != self.find_case_sensitive)
        {
            self.cached_find_hits = self
                .doc
                .find(&self.find_query, self.find_case_sensitive)
                .len();
            self.cached_find_query = self.find_query.clone();
            self.cached_find_case = self.find_case_sensitive;
            self.find_dirty = false;
        }
        if self.inspector_tab == 2 && self.lint_dirty {
            let mut bad = Vec::new();
            for (bi, b) in self.doc.blocks.iter().enumerate() {
                if let DocBlock::Paragraph(p) = b {
                    let eff = p.effective_text();
                    for w in self.spell.find_misspelled(&eff) {
                        bad.push((bi, w.to_string(), self.spell.suggestions(w, 3)));
                    }
                }
            }
            self.cached_misspelled = bad;
            self.cached_grammar = self.doc.lint_grammar();
            self.lint_dirty = false;
        }
        if self.inspector_tab == 3 && self.toc_dirty {
            self.cached_toc = self.doc.generate_toc();
            self.toc_dirty = false;
        }
    }

    fn flush_active_edit_revision(&mut self) {
        if let Some((bi, old_text)) = self.editing_block_origin.take() {
            if self.doc.track_changes
                && let Some(DocBlock::Paragraph(p)) = self.doc.blocks.get(bi)
            {
                let new_text = p.effective_text();
                if new_text != old_text {
                    self.doc.record_revision(bi, old_text, new_text);
                    self.mark_cache_dirty();
                }
            }
        }
        self.undo_pushed_for_focus = false;
    }

    fn snapshot(&mut self) {
        self.history.push(self.doc.clone());
        self.dirty = true;
        self.mark_cache_dirty();
    }

    fn do_undo(&mut self) {
        self.flush_active_edit_revision();
        if let Some(prev) = self.history.undo(self.doc.clone()) {
            self.doc = prev;
            self.selected_block = clamp_selected_block(self.selected_block, self.doc.blocks.len());
            self.raw_edit_spans.clear();
            self.dirty = self.history.is_dirty_since_save();
            self.mark_cache_dirty();
            self.status = "Undid last change".into();
        }
    }

    fn do_redo(&mut self) {
        self.flush_active_edit_revision();
        if let Some(next) = self.history.redo(self.doc.clone()) {
            self.doc = next;
            self.selected_block = clamp_selected_block(self.selected_block, self.doc.blocks.len());
            self.raw_edit_spans.clear();
            self.dirty = self.history.is_dirty_since_save();
            self.mark_cache_dirty();
            self.status = "Redid change".into();
        }
    }

    fn save_native(&mut self, save_as: bool) {
        self.flush_active_edit_revision();
        let target = if save_as || self.path.is_none() {
            pick_save_file("Vellum Write Document", &["vwrt", "json"], "document.vwrt")
        } else {
            self.path.clone()
        };
        if let Some(p) = target {
            match atomic_write_json(&p, &self.doc, self.prefs.max_backups) {
                Ok(()) => {
                    self.path = Some(p.clone());
                    self.history.mark_saved();
                    self.dirty = false;
                    self.prefs.add_recent_file(&p);
                    if let Err(e) = self.prefs.save() {
                        self.status =
                            format!("Saved {}, but failed to save preferences: {e}", p.display());
                    } else {
                        self.status = format!("Saved {}", p.display());
                    }
                }
                Err(e) => self.status = format!("Save failed: {e}"),
            }
        }
    }

    fn open_any(&mut self) {
        self.flush_active_edit_revision();
        if let Some(p) = pick_open_file("Documents", &["vwrt", "json", "docx", "odt", "rtf", "txt"])
        {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Document")
                .to_string();
            let result: vellum_core::Result<(Document, Vec<String>)> = match ext.as_str() {
                "vwrt" | "json" => read_json::<Document>(&p).map(|d| (d, Vec::new())),
                "docx" => std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Document::import_docx_bytes_with_warnings(&stem, &b)),
                "odt" => {
                    std::fs::read(&p)
                        .map_err(Into::into)
                        .and_then(|b| Document::import_odt_bytes(&stem, &b))
                        .map(|d| {
                            (
                            d,
                            vec!["Imported from ODT (lossy): layout/styles may differ from .vwrt."
                                .into()],
                        )
                        })
                }
                "rtf" => {
                    std::fs::read_to_string(&p)
                        .map(|s| {
                            (
                            Document::import_rtf_string(&stem, &s),
                            vec!["Imported from RTF (lossy): layout/tables may differ from .vwrt."
                                .into()],
                        )
                        })
                        .map_err(Into::into)
                }
                _ => std::fs::read_to_string(&p)
                    .map(|s| {
                        let mut d = Document::new(&stem);
                        d.blocks = s
                            .split("\n\n")
                            .map(|t| DocBlock::Paragraph(Paragraph::new(t, ParagraphStyle::Normal)))
                            .collect();
                        if d.blocks.is_empty() {
                            d.blocks.push(DocBlock::Paragraph(Paragraph::new(
                                "",
                                ParagraphStyle::Normal,
                            )));
                        }
                        (
                            d,
                            vec!["Imported from plain TXT: no rich formatting preserved.".into()],
                        )
                    })
                    .map_err(Into::into),
            };
            match result {
                Ok((doc, warnings)) => {
                    self.snapshot();
                    self.doc = doc;
                    self.path = if matches!(ext.as_str(), "vwrt" | "json") {
                        Some(p.clone())
                    } else {
                        None
                    };
                    self.history.mark_saved();
                    self.dirty = false;
                    self.selected_block = clamp_selected_block(0, self.doc.blocks.len());
                    self.raw_edit_spans.clear();
                    self.mark_cache_dirty();
                    if ext == "docx" {
                        let note = if warnings.is_empty() {
                            "Warning: DOCX import is lossy compared to native .vwrt.".to_string()
                        } else {
                            format!(
                                "Warning ({} DOCX note(s)): {}",
                                warnings.len(),
                                warnings.join("; ")
                            )
                        };
                        self.status = format!("Opened {} — {note}", p.display());
                    } else if !warnings.is_empty() {
                        self.status = format!("Opened {} — {}", p.display(), warnings.join("; "));
                    } else {
                        self.status = format!("Opened {}", p.display());
                    }
                }
                Err(e) => self.status = format!("Open failed: {e}"),
            }
        }
    }

    fn export_format(&mut self, ext: &str) {
        self.flush_active_edit_revision();
        let default = format!("{}.{}", self.doc.title.replace(' ', "_"), ext);
        if let Some(p) = pick_save_file(&ext.to_uppercase(), &[ext], &default) {
            let res = match ext {
                "pdf" => self.doc.to_pdf_compressed().save(&p),
                "html" => std::fs::write(&p, self.doc.export_html()).map_err(Into::into),
                "docx" => self
                    .doc
                    .export_docx_bytes()
                    .and_then(|b| std::fs::write(&p, b).map_err(Into::into)),
                "odt" => self
                    .doc
                    .export_odt_bytes()
                    .and_then(|b| std::fs::write(&p, b).map_err(Into::into)),
                "rtf" => std::fs::write(&p, self.doc.export_rtf_string()).map_err(Into::into),
                _ => std::fs::write(&p, self.doc.export_txt_string()).map_err(Into::into),
            };
            match res {
                Ok(()) => self.status = format!("Exported {}", p.display()),
                Err(e) => self.status = format!("Export failed: {e}"),
            }
        }
    }

    fn paste_interop(&mut self) {
        self.flush_active_edit_revision();
        match InterchangeEnvelope::load_local() {
            Ok(env) => {
                self.snapshot();
                match env.payload {
                    VellumPayload::Chart(spec) => {
                        self.doc.blocks.push(DocBlock::Chart(spec));
                        self.selected_block = self.doc.blocks.len() - 1;
                        self.status = format!("Embedded chart from Vellum {}", env.source_app);
                    }
                    VellumPayload::Table(tbl) => {
                        let mut rows = vec![tbl.headers];
                        rows.extend(tbl.rows);
                        self.doc.blocks.push(DocBlock::Table(DocTable {
                            rows,
                            header_row: true,
                        }));
                        self.selected_block = self.doc.blocks.len() - 1;
                        self.status = format!("Embedded table from Vellum {}", env.source_app);
                    }
                    _ => {
                        self.status = "Shared clipboard does not hold a Chart or Table".into();
                    }
                }
            }
            Err(e) => self.status = format!("Interop paste: {e}"),
        }
    }

    fn move_block(&mut self, idx: usize, delta: isize) {
        if let Some(target) = move_block_target(self.doc.blocks.len(), idx, delta) {
            self.flush_active_edit_revision();
            self.snapshot();
            self.doc.blocks.swap(idx, target);
            let a_raw = self.raw_edit_spans.remove(&idx);
            let b_raw = self.raw_edit_spans.remove(&target);
            if a_raw {
                self.raw_edit_spans.insert(target);
            }
            if b_raw {
                self.raw_edit_spans.insert(idx);
            }
            if self.selected_block == idx {
                self.selected_block = target;
            } else if self.selected_block == target {
                self.selected_block = idx;
            }
            self.status = format!("Moved block #{} to #{}", idx + 1, target + 1);
        }
    }

    fn delete_block(&mut self, idx: usize) {
        if self.doc.blocks.len() > 1 && idx < self.doc.blocks.len() {
            self.flush_active_edit_revision();
            self.snapshot();
            self.doc.blocks.remove(idx);
            self.raw_edit_spans.clear();
            self.selected_block = clamp_selected_block(self.selected_block, self.doc.blocks.len());
            self.status = format!("Deleted block #{}", idx + 1);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let mut do_save = false;
        let mut do_open = false;
        let mut do_undo = false;
        let mut do_redo = false;
        let mut do_find = false;
        let mut do_pdf = false;

        ctx.input_mut(|i| {
            let cmd_shift = egui::Modifiers {
                command: true,
                shift: true,
                ..Default::default()
            };
            if i.consume_key(cmd_shift, egui::Key::Z)
                || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y)
            {
                do_redo = true;
            } else if i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z) {
                do_undo = true;
            }
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::S) {
                do_save = true;
            }
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::O) {
                do_open = true;
            }
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::F) {
                do_find = true;
            }
            if i.consume_key(cmd_shift, egui::Key::P)
                || i.consume_key(egui::Modifiers::COMMAND, egui::Key::P)
            {
                do_pdf = true;
            }
        });

        if do_save {
            self.save_native(false);
        }
        if do_open {
            self.open_any();
        }
        if do_undo {
            self.do_undo();
        }
        if do_redo {
            self.do_redo();
        }
        if do_find {
            self.inspector_tab = 1;
            self.find_dirty = true;
        }
        if do_pdf {
            self.export_format("pdf");
        }
    }
}

impl eframe::App for WriteApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(37, 99, 235);
        let ctx = ui.ctx().clone();

        let cmds = [
            ("Save Document", "Ctrl+S"),
            ("Open Document", "Ctrl+O"),
            ("Undo", "Ctrl+Z"),
            ("Redo", "Ctrl+Y"),
            ("Find & Replace", "Ctrl+F"),
            ("Export PDF", "Ctrl+P"),
            ("Export DOCX", ""),
            ("Insert Chart from Vellum Clipboard", ""),
            ("Show Table of Contents", ""),
            ("Show Spell & Grammar Check", ""),
            ("Show Comments & Track Changes", ""),
            ("Show Mail Merge", ""),
        ];
        if let Some(idx) =
            draw_command_palette(&ctx, &mut self.palette_open, &mut self.palette_query, &cmds)
        {
            match idx {
                0 => self.save_native(false),
                1 => self.open_any(),
                2 => self.do_undo(),
                3 => self.do_redo(),
                4 => {
                    self.inspector_tab = 1;
                    self.find_dirty = true;
                }
                5 => self.export_format("pdf"),
                6 => self.export_format("docx"),
                7 => self.paste_interop(),
                8 => {
                    self.inspector_tab = 3;
                    self.toc_dirty = true;
                }
                9 => {
                    self.inspector_tab = 2;
                    self.lint_dirty = true;
                }
                10 => self.inspector_tab = 4,
                11 => self.inspector_tab = 6,
                _ => {}
            }
        }

        if !self.palette_open {
            self.handle_shortcuts(&ctx);
        }

        egui::Panel::top("write_top").show(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Write",
                &self.doc.title,
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("New Blank").clicked() {
                        self.flush_active_edit_revision();
                        self.snapshot();
                        self.doc = Document::new("Untitled Document");
                        self.path = None;
                        self.selected_block = 0;
                        self.raw_edit_spans.clear();
                        self.mark_cache_dirty();
                        ui.close();
                    }
                    ui.menu_button("Templates", |ui| {
                        for (id, label) in [
                            ("report", "Executive Report"),
                            ("letter", "Business Letter (Merge)"),
                            ("resume", "Resume"),
                            ("meeting", "Meeting Notes"),
                        ] {
                            if ui.button(label).clicked() {
                                self.flush_active_edit_revision();
                                self.snapshot();
                                self.doc = Document::from_template(id);
                                self.path = None;
                                self.selected_block = 0;
                                self.raw_edit_spans.clear();
                                self.mark_cache_dirty();
                                ui.close();
                            }
                        }
                    });
                    if ui.button("Open...").clicked() {
                        self.open_any();
                        ui.close();
                    }
                    if ui.button("Save").clicked() {
                        self.save_native(false);
                        ui.close();
                    }
                    if ui.button("Save As...").clicked() {
                        self.save_native(true);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Export PDF...").clicked() {
                        self.export_format("pdf");
                        ui.close();
                    }
                    if ui.button("Export HTML...").clicked() {
                        self.export_format("html");
                        ui.close();
                    }
                    if ui.button("Export DOCX...").clicked() {
                        self.export_format("docx");
                        ui.close();
                    }
                    if ui.button("Export ODT...").clicked() {
                        self.export_format("odt");
                        ui.close();
                    }
                    if ui.button("Export RTF...").clicked() {
                        self.export_format("rtf");
                        ui.close();
                    }
                    if ui.button("Export TXT...").clicked() {
                        self.export_format("txt");
                        ui.close();
                    }
                });
                if ui
                    .add_enabled(self.history.can_undo(), egui::Button::new("Undo"))
                    .clicked()
                {
                    self.do_undo();
                }
                if ui
                    .add_enabled(self.history.can_redo(), egui::Button::new("Redo"))
                    .clicked()
                {
                    self.do_redo();
                }
                ui.separator();
                if ui.button("+ Para").clicked() {
                    self.flush_active_edit_revision();
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
                        "",
                        ParagraphStyle::Normal,
                    )));
                    self.selected_block = self.doc.blocks.len() - 1;
                }
                if ui.button("+ Heading").clicked() {
                    self.flush_active_edit_revision();
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
                        "New Section",
                        ParagraphStyle::Heading2,
                    )));
                    self.selected_block = self.doc.blocks.len() - 1;
                }
                if ui.button("+ Bullet").clicked() {
                    self.flush_active_edit_revision();
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
                        "List item",
                        ParagraphStyle::BulletItem,
                    )));
                    self.selected_block = self.doc.blocks.len() - 1;
                }
                if ui.button("+ Number").clicked() {
                    self.flush_active_edit_revision();
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
                        "Numbered item",
                        ParagraphStyle::NumberedItem,
                    )));
                    self.selected_block = self.doc.blocks.len() - 1;
                }
                if ui.button("+ Table").clicked() {
                    self.flush_active_edit_revision();
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::Table(DocTable {
                        rows: vec![
                            vec!["Header 1".into(), "Header 2".into()],
                            vec!["Cell".into(), "Cell".into()],
                        ],
                        header_row: true,
                    }));
                    self.selected_block = self.doc.blocks.len() - 1;
                }
                if ui.button("+ Image").clicked() {
                    self.flush_active_edit_revision();
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::Image(DocImage {
                        path: String::new(),
                        caption: "Embedded figure".into(),
                        width_pt: 280.0,
                        height_pt: 120.0,
                    }));
                    self.selected_block = self.doc.blocks.len() - 1;
                }
                if ui.button("+ Paste Interop").clicked() {
                    self.paste_interop();
                }
                if ui.button("+ Page Break").clicked() {
                    self.flush_active_edit_revision();
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::PageBreak);
                    self.selected_block = self.doc.blocks.len() - 1;
                }
                ui.separator();
                let cur_tab = self.inspector_tab;
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if cur_tab == 1 { 0 } else { 1 },
                    "Find",
                );
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if cur_tab == 2 { 0 } else { 2 },
                    "Lint",
                );
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if cur_tab == 3 { 0 } else { 3 },
                    "TOC",
                );
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if cur_tab == 4 { 0 } else { 4 },
                    "Review",
                );
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if cur_tab == 5 { 0 } else { 5 },
                    "Layout",
                );
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if cur_tab == 6 { 0 } else { 6 },
                    "Merge",
                );
            });

            // Formatting toolbar copied out to locals so snapshot() has no borrow conflict.
            let para_fmt = match self.doc.blocks.get(self.selected_block) {
                Some(DocBlock::Paragraph(p)) => Some((
                    p.style,
                    p.font_family.clone(),
                    p.font_size_pt,
                    p.color,
                    p.bold,
                    p.italic,
                    p.underline,
                    p.strikethrough,
                    p.align,
                )),
                _ => None,
            };
            let mut track_changes = self.doc.track_changes;
            let mut track_changed = false;
            let mut move_selected: Option<isize> = None;
            let mut delete_selected = false;

            ui.horizontal_wrapped(|ui| {
                if let Some((
                    mut style,
                    mut font_family,
                    mut font_size_pt,
                    mut color,
                    mut bold,
                    mut italic,
                    mut underline,
                    mut strikethrough,
                    mut align,
                )) = para_fmt
                {
                    let mut fmt_changed = false;
                    egui::ComboBox::from_id_salt("para_style")
                        .selected_text(style.label())
                        .show_ui(ui, |ui| {
                            for s in ParagraphStyle::all() {
                                if ui.selectable_value(&mut style, *s, s.label()).clicked() {
                                    font_size_pt = s.default_size_pt();
                                    if matches!(s, ParagraphStyle::Code) {
                                        font_family = "Courier".into();
                                    }
                                    fmt_changed = true;
                                }
                            }
                        });
                    egui::ComboBox::from_id_salt("para_font")
                        .selected_text(font_family.as_str())
                        .width(105.0)
                        .show_ui(ui, |ui| {
                            for fam in FONT_FAMILIES {
                                if ui
                                    .selectable_value(&mut font_family, (*fam).to_string(), *fam)
                                    .clicked()
                                {
                                    fmt_changed = true;
                                }
                            }
                        });
                    let sz_resp = ui.add(
                        egui::DragValue::new(&mut font_size_pt)
                            .range(8.0..=72.0)
                            .suffix(" pt"),
                    );
                    if sz_resp.changed() {
                        fmt_changed = true;
                    }
                    let mut rgb = [color.r, color.g, color.b];
                    if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
                        color = ColorRgba::rgb(rgb[0], rgb[1], rgb[2]);
                        fmt_changed = true;
                    }
                    fmt_changed |= ui.toggle_value(&mut bold, "B").changed();
                    fmt_changed |= ui.toggle_value(&mut italic, "I").changed();
                    fmt_changed |= ui.toggle_value(&mut underline, "U").changed();
                    fmt_changed |= ui.toggle_value(&mut strikethrough, "S").changed();
                    ui.separator();
                    fmt_changed |= ui
                        .selectable_value(&mut align, TextAlign::Left, "L")
                        .changed();
                    fmt_changed |= ui
                        .selectable_value(&mut align, TextAlign::Center, "C")
                        .changed();
                    fmt_changed |= ui
                        .selectable_value(&mut align, TextAlign::Right, "R")
                        .changed();
                    fmt_changed |= ui
                        .selectable_value(&mut align, TextAlign::Justify, "J")
                        .changed();

                    let mut preset_applied: Option<write_ops::StylePreset> = None;
                    egui::ComboBox::from_id_salt("para_preset")
                        .selected_text("Styles")
                        .width(74.0)
                        .show_ui(ui, |ui| {
                            for preset in write_ops::StylePreset::all() {
                                if ui.button(preset.label()).clicked() {
                                    preset_applied = Some(*preset);
                                    ui.close();
                                }
                            }
                        });
                    if let Some(preset) = preset_applied {
                        self.snapshot();
                        if let Some(DocBlock::Paragraph(p)) =
                            self.doc.blocks.get_mut(self.selected_block)
                        {
                            preset.apply(p);
                            self.status = format!("Applied style '{}'", preset.label());
                        }
                    } else if fmt_changed {
                        self.snapshot();
                        if let Some(DocBlock::Paragraph(p)) =
                            self.doc.blocks.get_mut(self.selected_block)
                        {
                            p.style = style;
                            p.font_family = font_family;
                            p.font_size_pt = font_size_pt;
                            p.color = color;
                            p.bold = bold;
                            p.italic = italic;
                            p.underline = underline;
                            p.strikethrough = strikethrough;
                            p.align = align;
                        }
                    }
                    ui.separator();
                    ui.small("Span:");
                    ui.add(
                        egui::DragValue::new(&mut self.span_start)
                            .range(0..=50_000)
                            .speed(1.0),
                    )
                    .on_hover_text("Inline span start character index");
                    ui.small("–");
                    ui.add(
                        egui::DragValue::new(&mut self.span_end)
                            .range(0..=50_000)
                            .speed(1.0),
                    )
                    .on_hover_text(
                        "Inline span end character index (empty/<=start = whole paragraph)",
                    );
                    let mut span_action: Option<u8> = None; // 0=B, 1=I, 2=U
                    if ui
                        .small_button("B+")
                        .on_hover_text("Toggle Bold on inline span range (apply_span_style_range)")
                        .clicked()
                    {
                        span_action = Some(0);
                    }
                    if ui
                        .small_button("I+")
                        .on_hover_text(
                            "Toggle Italic on inline span range (apply_span_style_range)",
                        )
                        .clicked()
                    {
                        span_action = Some(1);
                    }
                    if ui
                        .small_button("U+")
                        .on_hover_text(
                            "Toggle Underline on inline span range (apply_span_style_range)",
                        )
                        .clicked()
                    {
                        span_action = Some(2);
                    }
                    if let Some(kind) = span_action {
                        self.flush_active_edit_revision();
                        if let Some(DocBlock::Paragraph(p)) =
                            self.doc.blocks.get(self.selected_block)
                        {
                            let total = p.effective_text().chars().count();
                            let (s, e) = if self.span_end > self.span_start {
                                (self.span_start.min(total), self.span_end.min(total))
                            } else {
                                (0, total)
                            };
                            if e > s {
                                let next_val = if p.spans.is_empty() {
                                    match kind {
                                        0 => !p.bold,
                                        1 => !p.italic,
                                        _ => !p.underline,
                                    }
                                } else {
                                    let mut cursor = 0usize;
                                    let mut any_in_range = false;
                                    let mut all_on = true;
                                    for sp in &p.spans {
                                        let len = sp.text.chars().count();
                                        let sp_end = cursor + len;
                                        if sp_end > s && cursor < e {
                                            any_in_range = true;
                                            let on = match kind {
                                                0 => sp.bold,
                                                1 => sp.italic,
                                                _ => sp.underline,
                                            };
                                            if !on {
                                                all_on = false;
                                            }
                                        }
                                        cursor = sp_end;
                                    }
                                    !(any_in_range && all_on)
                                };
                                let (toggle, label) = match kind {
                                    0 => (write_ops::SpanStyleToggle::Bold(next_val), "Bold"),
                                    1 => (write_ops::SpanStyleToggle::Italic(next_val), "Italic"),
                                    _ => (
                                        write_ops::SpanStyleToggle::Underline(next_val),
                                        "Underline",
                                    ),
                                };
                                self.snapshot();
                                if let Some(DocBlock::Paragraph(pm)) =
                                    self.doc.blocks.get_mut(self.selected_block)
                                {
                                    write_ops::apply_span_style_range(pm, s, e, toggle);
                                    self.raw_edit_spans.remove(&self.selected_block);
                                    self.status = format!(
                                        "Set {label}={} on chars [{s}, {e}) of block #{}",
                                        next_val,
                                        self.selected_block + 1
                                    );
                                }
                            } else {
                                self.status = "Paragraph is empty or range is empty".into();
                            }
                        }
                    }
                    ui.separator();
                }

                if ui.checkbox(&mut track_changes, "Track Changes").changed() {
                    track_changed = true;
                }
                ui.separator();
                let len = self.doc.blocks.len();
                if ui
                    .add_enabled(self.selected_block > 0, egui::Button::new("↑"))
                    .on_hover_text("Move selected block up")
                    .clicked()
                {
                    move_selected = Some(-1);
                }
                if ui
                    .add_enabled(self.selected_block + 1 < len, egui::Button::new("↓"))
                    .on_hover_text("Move selected block down")
                    .clicked()
                {
                    move_selected = Some(1);
                }
                if ui
                    .add_enabled(len > 1, egui::Button::new("Del"))
                    .on_hover_text("Delete selected block")
                    .clicked()
                {
                    delete_selected = true;
                }
            });

            if track_changed {
                self.snapshot();
                self.doc.track_changes = track_changes;
            }
            if let Some(delta) = move_selected {
                self.move_block(self.selected_block, delta);
            }
            if delete_selected {
                self.delete_block(self.selected_block);
            }
        });

        self.ensure_caches();

        egui::Panel::bottom("write_bottom").show(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} words | {} chars | {} comments | {} revs | ~{}p | ~{}m read{}",
                    self.cached_stats.words,
                    self.cached_stats.characters,
                    self.doc.comments.len(),
                    self.doc.revisions.len(),
                    self.cached_stats.estimated_pages,
                    self.cached_stats.reading_time_minutes,
                    if self.visible_range_info.is_empty() {
                        String::new()
                    } else {
                        format!(" | {}", self.visible_range_info)
                    }
                ),
            );
        });

        if self.inspector_tab != 0 {
            egui::Panel::right("write_inspector")
                .default_size(295.0)
                .show(ui, |ui| match self.inspector_tab {
                    1 => {
                        ui.heading("Find & Replace");
                        ui.text_edit_singleline(&mut self.find_query);
                        ui.checkbox(&mut self.find_case_sensitive, "Case sensitive");
                        ui.label("Replace with:");
                        ui.text_edit_singleline(&mut self.replace_text);
                        ui.small(format!("{} match(es)", self.cached_find_hits));
                        if ui.button("Replace All").clicked() {
                            self.flush_active_edit_revision();
                            self.snapshot();
                            let n = self.doc.replace_all(
                                &self.find_query,
                                &self.replace_text,
                                self.find_case_sensitive,
                            );
                            self.mark_cache_dirty();
                            self.status = format!("Replaced {n} occurrence(s)");
                        }
                    }
                    2 => {
                        ui.heading("Spell & Grammar Lint");
                        let mut fix_action: Option<(usize, String, String)> = None;
                        let mut ignore_word: Option<String> = None;
                        let mut add_dict_word: Option<String> = None;

                        if self.cached_misspelled.is_empty() {
                            ui.colored_label(egui::Color32::from_rgb(22, 163, 74), "Spelling OK");
                        } else {
                            egui::ScrollArea::vertical()
                                .id_salt("lint_scroll")
                                .max_height(260.0)
                                .show(ui, |ui| {
                                    for (bi, w, sug) in self.cached_misspelled.iter().take(20) {
                                        ui.group(|ui| {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.strong(format!("• {w}"));
                                                if ui.small_button(format!("#{}", bi + 1)).clicked()
                                                {
                                                    self.selected_block = *bi;
                                                }
                                                if ui.small_button("Ignore").clicked() {
                                                    ignore_word = Some(w.clone());
                                                }
                                                if ui.small_button("+ Dict").clicked() {
                                                    add_dict_word = Some(w.clone());
                                                }
                                            });
                                            if !sug.is_empty() {
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.weak("Fix:");
                                                    for s in sug {
                                                        if ui.small_button(s).clicked() {
                                                            fix_action =
                                                                Some((*bi, w.clone(), s.clone()));
                                                        }
                                                    }
                                                });
                                            }
                                        });
                                    }
                                });
                        }
                        if let Some((bi, bad_word, replacement)) = fix_action {
                            if let Some(DocBlock::Paragraph(p)) = self.doc.blocks.get(bi) {
                                let eff = p.effective_text();
                                if let Some(updated) =
                                    replace_word_in_block(&eff, &bad_word, &replacement)
                                {
                                    self.flush_active_edit_revision();
                                    self.snapshot();
                                    if let Some(DocBlock::Paragraph(pm)) =
                                        self.doc.blocks.get_mut(bi)
                                    {
                                        if self.doc.track_changes {
                                            let old = eff;
                                            pm.set_text(updated.clone());
                                            self.doc.record_revision(bi, old, updated);
                                        } else {
                                            pm.set_text(updated);
                                        }
                                    }
                                    self.mark_cache_dirty();
                                    self.status =
                                        format!("Replaced '{bad_word}' with '{replacement}'");
                                }
                            }
                        }
                        if let Some(w) = ignore_word {
                            self.spell.ignore_word(&w);
                            self.lint_dirty = true;
                            self.status = format!("Ignored '{w}' for this session");
                        }
                        if let Some(w) = add_dict_word {
                            self.spell.add_custom_word(&w);
                            self.lint_dirty = true;
                            self.status = format!("Added '{w}' to custom dictionary");
                        }

                        ui.separator();
                        ui.strong("Grammar / Style");
                        if self.cached_grammar.is_empty() {
                            ui.colored_label(
                                egui::Color32::from_rgb(22, 163, 74),
                                "No style issues",
                            );
                        } else {
                            for g in self.cached_grammar.iter().take(15) {
                                ui.horizontal_wrapped(|ui| {
                                    if ui.small_button(format!("#{}", g.block_index + 1)).clicked()
                                    {
                                        self.selected_block = clamp_selected_block(
                                            g.block_index,
                                            self.doc.blocks.len(),
                                        );
                                    }
                                    ui.small(format!("[{}] {}", g.kind, g.message));
                                });
                            }
                        }
                    }
                    3 => {
                        ui.heading("Table of Contents");
                        for entry in &self.cached_toc {
                            let indent = "  ".repeat(entry.level.saturating_sub(1) as usize);
                            if ui
                                .selectable_label(
                                    entry.block_index == self.selected_block,
                                    format!(
                                        "{indent}{}  (p.{})",
                                        entry.title, entry.estimated_page
                                    ),
                                )
                                .clicked()
                            {
                                self.selected_block = entry.block_index;
                            }
                        }
                    }
                    4 => {
                        ui.heading("Comments & Revisions");
                        ui.horizontal(|ui| {
                            ui.text_edit_singleline(&mut self.new_comment);
                            if ui.button("Add").clicked() && !self.new_comment.trim().is_empty() {
                                self.snapshot();
                                let text = std::mem::take(&mut self.new_comment);
                                self.doc.add_comment(self.selected_block, text);
                            }
                        });
                        let comment_meta: Vec<(u64, usize, String, bool)> = self
                            .doc
                            .comments
                            .iter()
                            .map(|c| (c.id, c.block_index, c.text.clone(), c.resolved))
                            .collect();
                        let mut toggle_comment: Option<u64> = None;
                        let mut delete_comment: Option<u64> = None;
                        for (cid, bi, ctext, mut resolved) in comment_meta {
                            ui.horizontal(|ui| {
                                if ui.small_button(format!("#{}", bi + 1)).clicked() {
                                    self.selected_block =
                                        clamp_selected_block(bi, self.doc.blocks.len());
                                }
                                if ui.checkbox(&mut resolved, ctext).changed() {
                                    toggle_comment = Some(cid);
                                }
                                if ui.small_button("×").clicked() {
                                    delete_comment = Some(cid);
                                }
                            });
                        }
                        if let Some(cid) = toggle_comment {
                            self.snapshot();
                            if let Some(c) = self.doc.comments.iter_mut().find(|c| c.id == cid) {
                                c.resolved = !c.resolved;
                            }
                        }
                        if let Some(cid) = delete_comment {
                            self.snapshot();
                            self.doc.comments.retain(|c| c.id != cid);
                        }

                        ui.separator();
                        ui.strong("Track Changes");
                        let rev_meta: Vec<(u64, usize, String, Option<bool>)> = self
                            .doc
                            .revisions
                            .iter()
                            .map(|r| (r.id, r.block_index, r.new_text.clone(), r.accepted))
                            .collect();
                        let mut accept_rev: Option<u64> = None;
                        let mut reject_rev: Option<u64> = None;
                        let mut delete_rev: Option<u64> = None;
                        for (rid, bi, txt, acc) in rev_meta {
                            let badge = revision_status_label(acc);
                            let badge_color = match acc {
                                None => egui::Color32::from_rgb(217, 119, 6),
                                Some(true) => egui::Color32::from_rgb(22, 163, 74),
                                Some(false) => egui::Color32::from_rgb(220, 38, 38),
                            };
                            ui.group(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    if ui.small_button(format!("#{}", bi + 1)).clicked() {
                                        self.selected_block =
                                            clamp_selected_block(bi, self.doc.blocks.len());
                                    }
                                    ui.colored_label(badge_color, badge);
                                    ui.small(txt.chars().take(28).collect::<String>());
                                });
                                ui.horizontal(|ui| {
                                    if acc.is_none() {
                                        if ui.small_button("Accept").clicked() {
                                            accept_rev = Some(rid);
                                        }
                                        if ui.small_button("Reject").clicked() {
                                            reject_rev = Some(rid);
                                        }
                                    }
                                    if ui.small_button("Delete").clicked() {
                                        delete_rev = Some(rid);
                                    }
                                });
                            });
                        }
                        if let Some(rid) = accept_rev {
                            self.snapshot();
                            self.doc.accept_revision(rid);
                            self.status = "Accepted revision".into();
                        }
                        if let Some(rid) = reject_rev {
                            let snap = self.doc.clone();
                            if self.doc.reject_revision_safe(rid) {
                                self.history.push(snap);
                                self.dirty = true;
                                self.mark_cache_dirty();
                                self.status = "Rejected revision and restored previous text".into();
                            } else {
                                self.status =
                                    "Cannot auto-revert revision: paragraph has later edits".into();
                            }
                        }
                        if let Some(rid) = delete_rev {
                            self.snapshot();
                            self.doc.revisions.retain(|r| r.id != rid);
                        }

                        ui.separator();
                        ui.strong("Bookmarks");
                        if ui
                            .small_button(format!("+ Bookmark #{}", self.selected_block + 1))
                            .clicked()
                        {
                            self.snapshot();
                            let name = format!("block_{}", self.selected_block + 1);
                            self.doc.add_bookmark(name, self.selected_block);
                            self.status =
                                format!("Bookmarked block #{}", self.selected_block + 1);
                        }
                        let bm_names: Vec<(String, usize)> = self
                            .doc
                            .bookmarks
                            .iter()
                            .map(|b| (b.name.clone(), b.block_index))
                            .collect();
                        let mut del_bm: Option<String> = None;
                        for (name, bi) in bm_names {
                            let page_label = self
                                .doc
                                .resolve_cross_ref(&name)
                                .map(|xr| format!("p.{}", xr.estimated_page))
                                .unwrap_or_default();
                            ui.horizontal(|ui| {
                                if ui
                                    .link(format!("{name} ({page_label})"))
                                    .clicked()
                                {
                                    self.selected_block =
                                        clamp_selected_block(bi, self.doc.blocks.len());
                                }
                                if ui.small_button("×").clicked() {
                                    del_bm = Some(name);
                                }
                            });
                        }
                        if let Some(name) = del_bm {
                            self.snapshot();
                            self.doc.remove_bookmark(&name);
                        }
                    }
                    5 => {
                        ui.heading("Page Layout");
                        let old_title = self.doc.title.clone();
                        let old_header = self.doc.header_text.clone();
                        let old_footer = self.doc.footer_text.clone();
                        let mut any_text_focus = false;
                        let mut layout_text_changed = false;

                        ui.label("Title:");
                        let tr = ui.text_edit_singleline(&mut self.doc.title);
                        any_text_focus |= tr.has_focus();
                        if tr.changed() {
                            layout_text_changed = true;
                        }
                        ui.label("Header:");
                        let hr = ui.text_edit_singleline(&mut self.doc.header_text);
                        any_text_focus |= hr.has_focus();
                        if hr.changed() {
                            layout_text_changed = true;
                        }
                        ui.label("Footer:");
                        let fr = ui.text_edit_singleline(&mut self.doc.footer_text);
                        any_text_focus |= fr.has_focus();
                        if fr.changed() {
                            layout_text_changed = true;
                        }

                        if layout_text_changed {
                            if !self.layout_undo_pushed {
                                let mut snap = self.doc.clone();
                                snap.title = old_title;
                                snap.header_text = old_header;
                                snap.footer_text = old_footer;
                                self.history.push(snap);
                                self.layout_undo_pushed = true;
                            }
                            self.dirty = true;
                            self.mark_cache_dirty();
                        }
                        if !any_text_focus {
                            self.layout_undo_pushed = false;
                        }

                        let mut show_pn = self.doc.show_page_numbers;
                        let mut page_size = self.doc.page_size;
                        let mut orientation = self.doc.orientation;
                        let mut opt_changed = false;
                        opt_changed |= ui.checkbox(&mut show_pn, "Show page numbers").changed();
                        ui.horizontal(|ui| {
                            opt_changed |= ui
                                .selectable_value(&mut page_size, PageSize::Letter, "Letter")
                                .changed();
                            opt_changed |= ui
                                .selectable_value(&mut page_size, PageSize::A4, "A4")
                                .changed();
                        });
                        ui.horizontal(|ui| {
                            opt_changed |= ui
                                .selectable_value(
                                    &mut orientation,
                                    PageOrientation::Portrait,
                                    "Portrait",
                                )
                                .changed();
                            opt_changed |= ui
                                .selectable_value(
                                    &mut orientation,
                                    PageOrientation::Landscape,
                                    "Landscape",
                                )
                                .changed();
                        });
                        if opt_changed {
                            self.snapshot();
                            self.doc.show_page_numbers = show_pn;
                            self.doc.page_size = page_size;
                            self.doc.orientation = orientation;
                        }

                        ui.separator();
                        ui.label("Footnotes:");
                        ui.horizontal(|ui| {
                            ui.text_edit_singleline(&mut self.new_footnote);
                            if ui.button("Add").clicked() && !self.new_footnote.trim().is_empty() {
                                self.snapshot();
                                let num = self.doc.footnotes.len() + 1;
                                self.doc.footnotes.push(Footnote {
                                    number: num,
                                    text: std::mem::take(&mut self.new_footnote),
                                });
                            }
                        });
                        let mut delete_fn_idx: Option<usize> = None;
                        let mut fn_edited = false;
                        for (fi, note) in self.doc.footnotes.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.small(format!("{}.", note.number));
                                if ui.text_edit_singleline(&mut note.text).changed() {
                                    fn_edited = true;
                                }
                                if ui.small_button("×").clicked() {
                                    delete_fn_idx = Some(fi);
                                }
                            });
                        }
                        if fn_edited {
                            self.dirty = true;
                            self.mark_cache_dirty();
                        }
                        if let Some(fi) = delete_fn_idx {
                            self.snapshot();
                            self.doc.footnotes.remove(fi);
                            for (i, n) in self.doc.footnotes.iter_mut().enumerate() {
                                n.number = i + 1;
                            }
                        }

                        ui.separator();
                        ui.strong("Print Preview (Pages)");
                        let preview_pages = write_ops::estimate_doc_pages(&self.doc);
                        for pg in preview_pages {
                            let tag = if pg.forced_break { " [break]" } else { "" };
                            ui.small(format!(
                                "Page {}: blocks {}–{} ({:.0} pt used){tag}",
                                pg.page_number,
                                pg.start_block + 1,
                                pg.end_block_exclusive.max(pg.start_block + 1),
                                pg.used_height_pt
                            ));
                        }
                    }
                    _ => {
                        ui.heading("Offline Mail Merge");
                        ui.small("Replaces {{KEY}} placeholders across title, header, footer, footnotes, paragraphs, tables, and captions.");
                        let mut remove_field: Option<usize> = None;
                        for (fi, (k, v)) in self.merge_fields.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(k)
                                        .desired_width(82.0)
                                        .hint_text("KEY"),
                                );
                                ui.label("=");
                                ui.add(
                                    egui::TextEdit::singleline(v)
                                        .desired_width(120.0)
                                        .hint_text("Value"),
                                );
                                if ui.small_button("×").clicked() {
                                    remove_field = Some(fi);
                                }
                            });
                        }
                        if let Some(fi) = remove_field {
                            self.merge_fields.remove(fi);
                        }
                        ui.horizontal(|ui| {
                            if ui.button("+ Add Field").clicked() {
                                self.merge_fields.push((String::new(), String::new()));
                            }
                            if ui.button("Apply Merge").clicked() {
                                self.flush_active_edit_revision();
                                let pairs: Vec<(String, String)> = self
                                    .merge_fields
                                    .iter()
                                    .filter(|(k, _)| !k.trim().is_empty())
                                    .map(|(k, v)| (k.trim().to_string(), v.clone()))
                                    .collect();
                                if !pairs.is_empty() {
                                    self.snapshot();
                                    let pair_refs: Vec<(&str, &str)> = pairs
                                        .iter()
                                        .map(|(k, v)| (k.as_str(), v.as_str()))
                                        .collect();
                                    let m = self.doc.mail_merge(&pair_refs);
                                    self.doc = m;
                                    self.mark_cache_dirty();
                                    self.status =
                                        format!("Mail merge applied ({} field(s))", pairs.len());
                                }
                            }
                        });
                    }
                });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            let dark_mode = ui.visuals().dark_mode;
            let default_fg = ui.visuals().text_color();
            let strong_fg = ui.visuals().strong_text_color();
            let code_bg = if dark_mode {
                egui::Color32::from_rgb(30, 36, 48)
            } else {
                egui::Color32::from_rgb(241, 245, 249)
            };

            egui::ScrollArea::vertical().show_viewport(ui, |ui, viewport| {
                let mut remove_idx: Option<usize> = None;
                let mut move_op: Option<(usize, isize)> = None;
                let mut pick_img_idx: Option<usize> = None;
                let mut table_action: Option<TableAction> = None;
                let mut undo_restore: Option<(usize, String)> = None;
                let mut commit_rev: Option<(usize, String, String)> = None;
                let mut doc_changed = false;
                let track_changes_enabled = self.doc.track_changes;
                let total_blocks = self.doc.blocks.len();
                let est_heights: Vec<f32> = self
                    .doc
                    .blocks
                    .iter()
                    .map(|b| match b {
                        DocBlock::Paragraph(p) => {
                            let lines = (p.effective_text().chars().count() / 80).max(1) as f32;
                            48.0 + lines * (p.font_size_pt.clamp(10.0, 28.0) * 1.4)
                        }
                        DocBlock::Table(t) => 70.0 + t.rows.len() as f32 * 28.0,
                        DocBlock::Image(img) => 80.0 + img.height_pt.clamp(24.0, 400.0),
                        DocBlock::Chart(_) => 210.0,
                        DocBlock::PageBreak => 48.0,
                    })
                    .collect();
                let vis = write_ops::visible_block_range(
                    &est_heights,
                    viewport.top(),
                    viewport.height().max(200.0),
                    2,
                );
                self.visible_range_info = if total_blocks == 0 {
                    String::new()
                } else {
                    format!("vis {}–{}/{}", vis.start + 1, vis.end, total_blocks)
                };
                let top_spacer: f32 = est_heights[..vis.start].iter().sum();
                let bot_spacer: f32 = est_heights[vis.end..].iter().sum();
                let mut num_idx = self.doc.blocks[..vis.start]
                    .iter()
                    .rev()
                    .take_while(|b| {
                        matches!(b, DocBlock::Paragraph(p) if p.style == ParagraphStyle::NumberedItem)
                    })
                    .count();
                if top_spacer > 0.0 {
                    ui.add_space(top_spacer);
                }

                for (idx, block) in self
                    .doc
                    .blocks
                    .iter_mut()
                    .enumerate()
                    .skip(vis.start)
                    .take(vis.end - vis.start)
                {
                    let is_sel = idx == self.selected_block;
                    let numbered_prefix = match block {
                        DocBlock::Paragraph(p) if p.style == ParagraphStyle::NumberedItem => {
                            num_idx += 1;
                            Some(format!("{num_idx}. "))
                        }
                        _ => {
                            num_idx = 0;
                            None
                        }
                    };

                    egui::Frame::group(ui.style())
                        .stroke(if is_sel {
                            egui::Stroke::new(1.5, egui::Color32::from_rgb(37, 99, 235))
                        } else {
                            egui::Stroke::new(
                                0.5,
                                ui.visuals().weak_text_color().linear_multiply(0.35),
                            )
                        })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if ui.small_button(format!("#{}", idx + 1)).clicked() {
                                    self.selected_block = idx;
                                }
                                match block {
                                    DocBlock::Paragraph(p) => {
                                        let mut tag = p.style.label().to_string();
                                        if p.bold {
                                            tag.push_str(" • B");
                                        }
                                        if p.italic {
                                            tag.push_str(" • I");
                                        }
                                        if !p.spans.is_empty() {
                                            tag.push_str(&format!(" • {} span(s)", p.spans.len()));
                                        }
                                        ui.small(tag);
                                    }
                                    DocBlock::Table(_) => {
                                        ui.small("Table");
                                    }
                                    DocBlock::Image(_) => {
                                        ui.small("Image");
                                    }
                                    DocBlock::Chart(c) => {
                                        ui.small(format!("Embedded Chart: {}", c.title));
                                    }
                                    DocBlock::PageBreak => {
                                        ui.small("Page Break");
                                    }
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add_enabled(total_blocks > 1, egui::Button::new("×"))
                                            .clicked()
                                        {
                                            remove_idx = Some(idx);
                                        }
                                        if ui
                                            .add_enabled(
                                                idx + 1 < total_blocks,
                                                egui::Button::new("↓"),
                                            )
                                            .clicked()
                                        {
                                            move_op = Some((idx, 1));
                                        }
                                        if ui.add_enabled(idx > 0, egui::Button::new("↑")).clicked()
                                        {
                                            move_op = Some((idx, -1));
                                        }
                                    },
                                );
                            });
                            match block {
                                DocBlock::Paragraph(p) => {
                                    let is_code = p.style == ParagraphStyle::Code;
                                    let has_spans = !p.spans.is_empty();
                                    let showing_span_preview =
                                        has_spans && !self.raw_edit_spans.contains(&idx);
                                    let prefix = if let Some(ref np) = numbered_prefix {
                                        np.as_str()
                                    } else {
                                        match p.style {
                                            ParagraphStyle::BulletItem => "• ",
                                            ParagraphStyle::Quote => "│ ",
                                            _ => "",
                                        }
                                    };

                                    if has_spans {
                                        ui.horizontal(|ui| {
                                            let label = if showing_span_preview {
                                                "Edit raw text (flattens spans)"
                                            } else {
                                                "Preview styled spans"
                                            };
                                            if ui.small_button(label).clicked() {
                                                if showing_span_preview {
                                                    p.sync_text_from_spans();
                                                    self.raw_edit_spans.insert(idx);
                                                } else {
                                                    self.raw_edit_spans.remove(&idx);
                                                }
                                            }
                                        });
                                    }

                                    if showing_span_preview {
                                        let mut job = egui::text::LayoutJob::default();
                                        job.halign = egui_halign(p.align);
                                        let base_size = p.font_size_pt.clamp(10.0, 28.0);
                                        if !prefix.is_empty() {
                                            job.append(
                                                prefix,
                                                0.0,
                                                egui::TextFormat {
                                                    font_id: editor_font_id(
                                                        &p.font_family,
                                                        base_size,
                                                        is_code,
                                                    ),
                                                    color: default_fg,
                                                    ..Default::default()
                                                },
                                            );
                                        }
                                        for sp in &p.spans {
                                            let sp_color = resolve_editor_color(
                                                sp.color.unwrap_or(p.color),
                                                dark_mode,
                                                if sp.bold || p.bold {
                                                    strong_fg
                                                } else {
                                                    default_fg
                                                },
                                            );
                                            let sp_size = sp.font_size_pt.unwrap_or(p.font_size_pt);
                                            job.append(
                                                &sp.text,
                                                0.0,
                                                egui::TextFormat {
                                                    font_id: editor_font_id(
                                                        &p.font_family,
                                                        sp_size,
                                                        is_code,
                                                    ),
                                                    color: sp_color,
                                                    italics: sp.italic || p.italic,
                                                    underline: if sp.underline || p.underline {
                                                        egui::Stroke::new(1.0, sp_color)
                                                    } else {
                                                        egui::Stroke::NONE
                                                    },
                                                    strikethrough: if p.strikethrough {
                                                        egui::Stroke::new(1.0, sp_color)
                                                    } else {
                                                        egui::Stroke::NONE
                                                    },
                                                    ..Default::default()
                                                },
                                            );
                                        }
                                        let lbl_resp = ui
                                            .add(egui::Label::new(job).sense(egui::Sense::click()));
                                        if lbl_resp.clicked() {
                                            self.selected_block = idx;
                                        }
                                    } else {
                                        let font_id =
                                            editor_font_id(&p.font_family, p.font_size_pt, is_code);
                                        let base_fallback =
                                            if p.bold { strong_fg } else { default_fg };
                                        let fg_color =
                                            resolve_editor_color(p.color, dark_mode, base_fallback);
                                        let is_italic = p.italic;
                                        let is_underline = p.underline;
                                        let is_strike = p.strikethrough;
                                        let halign = egui_halign(p.align);
                                        let mut layouter =
                                            |ui: &egui::Ui,
                                             buf: &dyn egui::TextBuffer,
                                             wrap_width: f32| {
                                                let mut job = egui::text::LayoutJob::default();
                                                job.wrap.max_width = wrap_width;
                                                job.halign = halign;
                                                job.keep_trailing_whitespace = true;
                                                let fmt = egui::TextFormat {
                                                    font_id: font_id.clone(),
                                                    color: fg_color,
                                                    italics: is_italic,
                                                    underline: if is_underline {
                                                        egui::Stroke::new(1.0, fg_color)
                                                    } else {
                                                        egui::Stroke::NONE
                                                    },
                                                    strikethrough: if is_strike {
                                                        egui::Stroke::new(1.0, fg_color)
                                                    } else {
                                                        egui::Stroke::NONE
                                                    },
                                                    background: if is_code {
                                                        code_bg
                                                    } else {
                                                        egui::Color32::TRANSPARENT
                                                    },
                                                    ..Default::default()
                                                };
                                                job.append(buf.as_str(), 0.0, fmt);
                                                ui.fonts_mut(|f| f.layout_job(job))
                                            };

                                        let resp = ui.horizontal(|ui| {
                                            if !prefix.is_empty() {
                                                ui.label(prefix);
                                            }
                                            ui.add(
                                                egui::TextEdit::multiline(&mut p.text)
                                                    .desired_width(f32::INFINITY)
                                                    .desired_rows(1)
                                                    .align(egui::Align2([halign, egui::Align::TOP]))
                                                    .layouter(&mut layouter),
                                            )
                                        });
                                        if resp.inner.gained_focus() {
                                            self.selected_block = idx;
                                            let origin = if p.spans.is_empty() {
                                                p.text.clone()
                                            } else {
                                                p.effective_text()
                                            };
                                            self.editing_block_origin = Some((idx, origin));
                                            self.undo_pushed_for_focus = false;
                                        }
                                        if resp.inner.changed() {
                                            if !p.spans.is_empty() {
                                                p.spans.clear();
                                                self.raw_edit_spans.remove(&idx);
                                            }
                                            if !self.undo_pushed_for_focus {
                                                if let Some((orig_idx, ref orig_text)) =
                                                    self.editing_block_origin
                                                    && orig_idx == idx
                                                {
                                                    undo_restore = Some((idx, orig_text.clone()));
                                                }
                                                self.undo_pushed_for_focus = true;
                                            }
                                            doc_changed = true;
                                        }
                                        if resp.inner.lost_focus() {
                                            if let Some((orig_idx, orig_text)) =
                                                self.editing_block_origin.take()
                                                && orig_idx == idx
                                                && track_changes_enabled
                                                && orig_text != p.text
                                            {
                                                commit_rev = Some((idx, orig_text, p.text.clone()));
                                            }
                                            self.undo_pushed_for_focus = false;
                                        }
                                    }
                                }
                                DocBlock::Table(t) => {
                                    ui.horizontal_wrapped(|ui| {
                                        let mut hdr = t.header_row;
                                        if ui.checkbox(&mut hdr, "Header row").changed() {
                                            table_action = Some(TableAction::ToggleHeader(idx));
                                        }
                                        ui.separator();
                                        ui.small("Col width:");
                                        ui.add(
                                            egui::DragValue::new(&mut self.table_col_width)
                                                .range(60.0..=320.0)
                                                .suffix(" px"),
                                        );
                                    });
                                    for (ri, row) in t.rows.iter_mut().enumerate() {
                                        ui.horizontal(|ui| {
                                            for cell in row {
                                                let te = ui.add(
                                                    egui::TextEdit::singleline(cell)
                                                        .desired_width(self.table_col_width)
                                                        .font(if t.header_row && ri == 0 {
                                                            egui::FontId::proportional(13.0)
                                                        } else {
                                                            egui::FontId::proportional(12.0)
                                                        }),
                                                );
                                                if te.changed() {
                                                    doc_changed = true;
                                                }
                                            }
                                        });
                                    }
                                    ui.horizontal_wrapped(|ui| {
                                        if ui.small_button("+ Row").clicked() {
                                            table_action = Some(TableAction::AddRow(idx));
                                        }
                                        if ui
                                            .add_enabled(
                                                t.rows.len() > 1,
                                                egui::Button::new("Del Row"),
                                            )
                                            .clicked()
                                        {
                                            table_action = Some(TableAction::DelRow(idx));
                                        }
                                        if ui.small_button("+ Col").clicked() {
                                            table_action = Some(TableAction::AddCol(idx));
                                        }
                                        let col_count =
                                            t.rows.first().map(|r| r.len()).unwrap_or(0);
                                        if ui
                                            .add_enabled(col_count > 1, egui::Button::new("- Col"))
                                            .clicked()
                                        {
                                            table_action = Some(TableAction::DelCol(idx));
                                        }
                                    });
                                }
                                DocBlock::Chart(spec) => {
                                    draw_chart(ui, spec, 160.0);
                                }
                                DocBlock::Image(img) => {
                                    ui.horizontal_wrapped(|ui| {
                                        if ui.button("Pick Image...").clicked() {
                                            pick_img_idx = Some(idx);
                                        }
                                        if img.path.is_empty() {
                                            ui.weak("(no image selected)");
                                        } else {
                                            ui.small(&img.path);
                                        }
                                    });
                                    if !img.path.trim().is_empty() {
                                        let img_path = std::path::Path::new(img.path.trim());
                                        match self.image_cache.get_or_load_file(&ctx, img_path) {
                                            Ok(tex) => {
                                                let nat = tex.size_vec2();
                                                let max_w = img.width_pt.clamp(24.0, 600.0);
                                                let max_h = img.height_pt.clamp(24.0, 400.0);
                                                let scale = (max_w / nat.x.max(1.0))
                                                    .min(max_h / nat.y.max(1.0));
                                                let draw_size =
                                                    egui::vec2(nat.x * scale, nat.y * scale);
                                                ui.add(
                                                    egui::Image::new(tex)
                                                        .fit_to_exact_size(draw_size),
                                                );
                                            }
                                            Err(err) => {
                                                ui.colored_label(
                                                    egui::Color32::from_rgb(220, 38, 38),
                                                    format!("Image error: {err}"),
                                                );
                                            }
                                        }
                                    }
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label("Caption:");
                                        if ui.text_edit_singleline(&mut img.caption).changed() {
                                            doc_changed = true;
                                        }
                                        ui.label("W:");
                                        if ui
                                            .add(
                                                egui::DragValue::new(&mut img.width_pt)
                                                    .range(24.0..=600.0)
                                                    .suffix(" pt"),
                                            )
                                            .changed()
                                        {
                                            doc_changed = true;
                                        }
                                        ui.label("H:");
                                        if ui
                                            .add(
                                                egui::DragValue::new(&mut img.height_pt)
                                                    .range(24.0..=400.0)
                                                    .suffix(" pt"),
                                            )
                                            .changed()
                                        {
                                            doc_changed = true;
                                        }
                                    });
                                }
                                DocBlock::PageBreak => {
                                    ui.separator();
                                    ui.centered_and_justified(|ui| ui.small("— Page Break —"));
                                }
                            }
                        });
                    ui.add_space(4.0);
                }

                if bot_spacer > 0.0 {
                    ui.add_space(bot_spacer);
                }

                if let Some((bi, orig_text)) = undo_restore {
                    let mut snap = self.doc.clone();
                    if let Some(DocBlock::Paragraph(p)) = snap.blocks.get_mut(bi) {
                        p.set_text(orig_text);
                    }
                    self.history.push(snap);
                }
                if doc_changed {
                    self.dirty = true;
                    self.mark_cache_dirty();
                }
                if let Some(act) = table_action {
                    self.snapshot();
                    match act {
                        TableAction::ToggleHeader(bi) => {
                            if let Some(DocBlock::Table(t)) = self.doc.blocks.get_mut(bi) {
                                t.header_row = !t.header_row;
                            }
                        }
                        TableAction::AddRow(bi) => {
                            if let Some(DocBlock::Table(t)) = self.doc.blocks.get_mut(bi) {
                                let cols = t.rows.first().map(|r| r.len()).unwrap_or(2);
                                t.rows.push(vec![String::new(); cols]);
                            }
                        }
                        TableAction::DelRow(bi) => {
                            if let Some(DocBlock::Table(t)) = self.doc.blocks.get_mut(bi)
                                && t.rows.len() > 1
                            {
                                t.rows.pop();
                            }
                        }
                        TableAction::AddCol(bi) => {
                            if let Some(DocBlock::Table(t)) = self.doc.blocks.get_mut(bi) {
                                for r in &mut t.rows {
                                    r.push(String::new());
                                }
                            }
                        }
                        TableAction::DelCol(bi) => {
                            if let Some(DocBlock::Table(t)) = self.doc.blocks.get_mut(bi) {
                                for r in &mut t.rows {
                                    if r.len() > 1 {
                                        r.pop();
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some((bi, old, new)) = commit_rev {
                    self.doc.record_revision(bi, old, new);
                    self.mark_cache_dirty();
                }
                if let Some(bi) = pick_img_idx
                    && let Some(p) =
                        pick_open_file("Images", &["png", "jpg", "jpeg", "bmp", "webp", "svg"])
                {
                    let p_str = p.display().to_string();
                    self.image_cache.remove(&p_str);
                    self.snapshot();
                    if let Some(DocBlock::Image(img)) = self.doc.blocks.get_mut(bi) {
                        img.path = p_str;
                    }
                    self.status = format!("Selected image {}", p.display());
                }
                if let Some((i, delta)) = move_op {
                    self.move_block(i, delta);
                }
                if let Some(i) = remove_idx {
                    self.delete_block(i);
                }
            });
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Write — Offline Word Processor",
        [1160.0, 760.0],
        |cc| Box::new(WriteApp::new(cc)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_selection_and_move_helpers() {
        assert_eq!(clamp_selected_block(5, 0), 0);
        assert_eq!(clamp_selected_block(5, 3), 2);
        assert_eq!(clamp_selected_block(1, 3), 1);

        assert_eq!(move_block_target(3, 0, -1), None);
        assert_eq!(move_block_target(3, 0, 1), Some(1));
        assert_eq!(move_block_target(3, 2, 1), None);
        assert_eq!(move_block_target(3, 2, -1), Some(1));
        assert_eq!(move_block_target(1, 0, 1), None);
    }

    #[test]
    fn revision_status_labels_are_human_readable() {
        assert_eq!(revision_status_label(None), "Pending");
        assert_eq!(revision_status_label(Some(true)), "Accepted");
        assert_eq!(revision_status_label(Some(false)), "Rejected");
    }

    #[test]
    fn replace_word_respects_word_boundaries() {
        assert_eq!(
            replace_word_in_block("other the fox", "the", "a"),
            Some("other a fox".to_string())
        );
        assert_eq!(replace_word_in_block("other", "the", "a"), None);
        assert_eq!(
            replace_word_in_block("Check offlne!", "offlne", "offline"),
            Some("Check offline!".to_string())
        );
    }
}
