//! Vellum Write — Offline Word Processor with rich styles, TOC, track changes,
//! comments, grammar lint, Levenshtein spellcheck, mail merge, interop charts,
//! Command Palette (Ctrl+K), and DOCX/ODT/RTF/TXT/PDF conversion.

use eframe::egui;
use std::path::PathBuf;
use vellum_core::{
    ColorRgba, HistoryStack, PageOrientation, PageSize, SuitePreferences,
    interchange::{InterchangeEnvelope, VellumPayload},
};
use vellum_doc::{
    DocBlock, DocImage, DocTable, Document, Paragraph, ParagraphStyle, SpellChecker, TextAlign,
};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_chart, draw_command_palette, draw_status_bar,
    pick_open_file, pick_save_file, run_vellum_app,
};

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
    inspector_tab: u8, // 0=closed, 1=Find, 2=Spell/Grammar, 3=TOC, 4=Comments/Revs, 5=Layout, 6=MailMerge
    spell: SpellChecker,
    new_footnote: String,
    new_comment: String,
    merge_name: String,
    merge_project: String,
    palette_open: bool,
    palette_query: String,
}

impl WriteApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        let accent = ColorRgba::rgb(37, 99, 235);
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, accent);
        Self {
            doc: Document::from_template("report"),
            history: HistoryStack::new(64),
            path: None,
            dirty: false,
            status: "Ready (offline) — Press Ctrl+K for Command Palette".into(),
            prefs,
            selected_block: 0,
            find_query: String::new(),
            replace_text: String::new(),
            inspector_tab: 0,
            spell: SpellChecker::new(),
            new_footnote: String::new(),
            new_comment: String::new(),
            merge_name: "Asha Rao".into(),
            merge_project: "Vellum Suite".into(),
            palette_open: false,
            palette_query: String::new(),
        }
    }

    fn snapshot(&mut self) {
        self.history.push(self.doc.clone());
        self.dirty = true;
    }

    fn save_native(&mut self, save_as: bool) {
        let target = if save_as || self.path.is_none() {
            pick_save_file("Vellum Write Document", &["vwrt", "json"], "document.vwrt")
        } else {
            self.path.clone()
        };
        if let Some(p) = target {
            match atomic_write_json(&p, &self.doc, self.prefs.max_backups) {
                Ok(()) => {
                    self.path = Some(p.clone());
                    self.dirty = false;
                    self.prefs.add_recent_file(&p);
                    let _ = self.prefs.save();
                    self.status = format!("Saved {}", p.display());
                }
                Err(e) => self.status = format!("Save failed: {e}"),
            }
        }
    }

    fn open_any(&mut self) {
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
            let result = match ext.as_str() {
                "vwrt" | "json" => read_json::<Document>(&p),
                "docx" => std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Document::import_docx_bytes(&stem, &b)),
                "odt" => std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Document::import_odt_bytes(&stem, &b)),
                "rtf" => std::fs::read_to_string(&p)
                    .map(|s| Document::import_rtf_string(&stem, &s))
                    .map_err(Into::into),
                _ => std::fs::read_to_string(&p)
                    .map(|s| {
                        let mut d = Document::new(&stem);
                        d.blocks = s
                            .split("\n\n")
                            .map(|t| DocBlock::Paragraph(Paragraph::new(t, ParagraphStyle::Normal)))
                            .collect();
                        d
                    })
                    .map_err(Into::into),
            };
            match result {
                Ok(doc) => {
                    self.snapshot();
                    self.doc = doc;
                    self.path = if matches!(ext.as_str(), "vwrt" | "json") {
                        Some(p.clone())
                    } else {
                        None
                    };
                    self.dirty = false;
                    self.selected_block = 0;
                    self.status = format!("Opened {}", p.display());
                }
                Err(e) => self.status = format!("Open failed: {e}"),
            }
        }
    }

    fn export_format(&mut self, ext: &str) {
        let default = format!("{}.{}", self.doc.title.replace(' ', "_"), ext);
        if let Some(p) = pick_save_file(&ext.to_uppercase(), &[ext], &default) {
            let res = match ext {
                "pdf" => self.doc.to_pdf().save(&p),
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
        match InterchangeEnvelope::load_local() {
            Ok(env) => {
                self.snapshot();
                match env.payload {
                    VellumPayload::Chart(spec) => {
                        self.doc.blocks.push(DocBlock::Chart(spec));
                        self.status = format!("Embedded chart from Vellum {}", env.source_app);
                    }
                    VellumPayload::Table(tbl) => {
                        let mut rows = vec![tbl.headers];
                        rows.extend(tbl.rows);
                        self.doc.blocks.push(DocBlock::Table(DocTable {
                            rows,
                            header_row: true,
                        }));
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
}

impl eframe::App for WriteApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(37, 99, 235);
        let ctx = ui.ctx().clone();

        let cmds = [
            ("Save Document", "Ctrl+S"),
            ("Open Document", "Ctrl+O"),
            ("Export PDF", "Ctrl+Shift+P"),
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
                2 => self.export_format("pdf"),
                3 => self.export_format("docx"),
                4 => self.paste_interop(),
                5 => self.inspector_tab = 3,
                6 => self.inspector_tab = 2,
                7 => self.inspector_tab = 4,
                8 => self.inspector_tab = 6,
                _ => {}
            }
        }

        egui::Panel::top("write_top").show_inside(ui, |ui| {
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
                        self.snapshot();
                        self.doc = Document::new("Untitled Document");
                        self.path = None;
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
                                self.snapshot();
                                self.doc = Document::from_template(id);
                                self.path = None;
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
                    if let Some(prev) = self.history.undo(self.doc.clone()) {
                        self.doc = prev;
                    }
                }
                if ui
                    .add_enabled(self.history.can_redo(), egui::Button::new("Redo"))
                    .clicked()
                {
                    if let Some(next) = self.history.redo(self.doc.clone()) {
                        self.doc = next;
                    }
                }
                ui.separator();
                if ui.button("+ Para").clicked() {
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
                        "",
                        ParagraphStyle::Normal,
                    )));
                    self.selected_block = self.doc.blocks.len() - 1;
                }
                if ui.button("+ Heading").clicked() {
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
                        "New Section",
                        ParagraphStyle::Heading2,
                    )));
                    self.selected_block = self.doc.blocks.len() - 1;
                }
                if ui.button("+ Bullet").clicked() {
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::Paragraph(Paragraph::new(
                        "List item",
                        ParagraphStyle::BulletItem,
                    )));
                }
                if ui.button("+ Table").clicked() {
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::Table(DocTable {
                        rows: vec![
                            vec!["Header 1".into(), "Header 2".into()],
                            vec!["Cell".into(), "Cell".into()],
                        ],
                        header_row: true,
                    }));
                }
                if ui.button("+ Image").clicked() {
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::Image(DocImage {
                        path: String::new(),
                        caption: "Embedded figure".into(),
                        width_pt: 280.0,
                        height_pt: 120.0,
                    }));
                }
                if ui.button("+ Paste Interop").clicked() {
                    self.paste_interop();
                }
                if ui.button("+ Page Break").clicked() {
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::PageBreak);
                }
                ui.separator();
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if self.inspector_tab == 1 { 0 } else { 1 },
                    "Find",
                );
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if self.inspector_tab == 2 { 0 } else { 2 },
                    "Lint",
                );
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if self.inspector_tab == 3 { 0 } else { 3 },
                    "TOC",
                );
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if self.inspector_tab == 4 { 0 } else { 4 },
                    "Review",
                );
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if self.inspector_tab == 5 { 0 } else { 5 },
                    "Layout",
                );
                ui.selectable_value(
                    &mut self.inspector_tab,
                    if self.inspector_tab == 6 { 0 } else { 6 },
                    "Merge",
                );
            });

            if let Some(DocBlock::Paragraph(p)) = self.doc.blocks.get_mut(self.selected_block) {
                ui.horizontal_wrapped(|ui| {
                    egui::ComboBox::from_id_salt("para_style")
                        .selected_text(p.style.label())
                        .show_ui(ui, |ui| {
                            for s in ParagraphStyle::all() {
                                if ui.selectable_value(&mut p.style, *s, s.label()).clicked() {
                                    p.font_size_pt = s.default_size_pt();
                                }
                            }
                        });
                    ui.add(
                        egui::DragValue::new(&mut p.font_size_pt)
                            .range(8.0..=72.0)
                            .suffix(" pt"),
                    );
                    ui.toggle_value(&mut p.bold, "B");
                    ui.toggle_value(&mut p.italic, "I");
                    ui.toggle_value(&mut p.underline, "U");
                    ui.toggle_value(&mut p.strikethrough, "S");
                    ui.separator();
                    ui.selectable_value(&mut p.align, TextAlign::Left, "L");
                    ui.selectable_value(&mut p.align, TextAlign::Center, "C");
                    ui.selectable_value(&mut p.align, TextAlign::Right, "R");
                    ui.selectable_value(&mut p.align, TextAlign::Justify, "J");
                    ui.separator();
                    ui.checkbox(&mut self.doc.track_changes, "Track Changes");
                });
            }
        });

        let stats = self.doc.stats();
        egui::Panel::bottom("write_bottom").show_inside(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} words | {} chars | {} comments | {} revs | ~{}p | ~{}m read",
                    stats.words,
                    stats.characters,
                    self.doc.comments.len(),
                    self.doc.revisions.len(),
                    stats.estimated_pages,
                    stats.reading_time_minutes
                ),
            );
        });

        if self.inspector_tab != 0 {
            egui::Panel::right("write_inspector")
                .default_width(275.0)
                .show_inside(ui, |ui| match self.inspector_tab {
                    1 => {
                        ui.heading("Find & Replace");
                        ui.text_edit_singleline(&mut self.find_query);
                        ui.label("Replace with:");
                        ui.text_edit_singleline(&mut self.replace_text);
                        ui.small(format!(
                            "{} match(es)",
                            self.doc.find(&self.find_query, false).len()
                        ));
                        if ui.button("Replace All").clicked() {
                            self.snapshot();
                            let n =
                                self.doc
                                    .replace_all(&self.find_query, &self.replace_text, false);
                            self.status = format!("Replaced {n} occurrence(s)");
                        }
                    }
                    2 => {
                        ui.heading("Spell & Grammar Lint");
                        let mut bad = Vec::new();
                        for b in &self.doc.blocks {
                            if let DocBlock::Paragraph(p) = b {
                                for w in self.spell.find_misspelled(&p.text) {
                                    bad.push((w.to_string(), self.spell.suggestions(w, 3)));
                                }
                            }
                        }
                        if bad.is_empty() {
                            ui.colored_label(egui::Color32::from_rgb(22, 163, 74), "Spelling OK");
                        } else {
                            for (w, sug) in bad.iter().take(15) {
                                ui.label(format!("• {w} -> {}", sug.join(", ")));
                            }
                        }
                        ui.separator();
                        ui.strong("Grammar / Style");
                        let issues = self.doc.lint_grammar();
                        if issues.is_empty() {
                            ui.colored_label(
                                egui::Color32::from_rgb(22, 163, 74),
                                "No style issues",
                            );
                        } else {
                            for g in issues.iter().take(12) {
                                ui.small(format!(
                                    "#{} [{}] {}",
                                    g.block_index + 1,
                                    g.kind,
                                    g.message
                                ));
                            }
                        }
                    }
                    3 => {
                        ui.heading("Table of Contents");
                        for entry in self.doc.generate_toc() {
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
                                self.doc.add_comment(
                                    self.selected_block,
                                    std::mem::take(&mut self.new_comment),
                                );
                                self.dirty = true;
                            }
                        });
                        for c in &mut self.doc.comments {
                            ui.horizontal(|ui| {
                                ui.checkbox(
                                    &mut c.resolved,
                                    format!("#{} {}", c.block_index + 1, c.text),
                                );
                            });
                        }
                        ui.separator();
                        ui.strong("Track Changes");
                        let rev_ids: Vec<(u64, usize, String, Option<bool>)> = self
                            .doc
                            .revisions
                            .iter()
                            .map(|r| (r.id, r.block_index, r.new_text.clone(), r.accepted))
                            .collect();
                        for (rid, bi, txt, acc) in rev_ids {
                            ui.small(format!(
                                "#{}: {:?} -> {}",
                                bi + 1,
                                acc,
                                txt.chars().take(24).collect::<String>()
                            ));
                            if acc.is_none() {
                                ui.horizontal(|ui| {
                                    if ui.small_button("Accept").clicked() {
                                        self.doc.accept_revision(rid);
                                    }
                                    if ui.small_button("Reject").clicked() {
                                        self.doc.reject_revision(rid);
                                    }
                                });
                            }
                        }
                    }
                    5 => {
                        ui.heading("Page Layout");
                        ui.label("Title:");
                        ui.text_edit_singleline(&mut self.doc.title);
                        ui.label("Header:");
                        ui.text_edit_singleline(&mut self.doc.header_text);
                        ui.label("Footer:");
                        ui.text_edit_singleline(&mut self.doc.footer_text);
                        ui.checkbox(&mut self.doc.show_page_numbers, "Show page numbers");
                        ui.horizontal(|ui| {
                            ui.selectable_value(
                                &mut self.doc.page_size,
                                PageSize::Letter,
                                "Letter",
                            );
                            ui.selectable_value(&mut self.doc.page_size, PageSize::A4, "A4");
                        });
                        ui.horizontal(|ui| {
                            ui.selectable_value(
                                &mut self.doc.orientation,
                                PageOrientation::Portrait,
                                "Portrait",
                            );
                            ui.selectable_value(
                                &mut self.doc.orientation,
                                PageOrientation::Landscape,
                                "Landscape",
                            );
                        });
                        ui.separator();
                        ui.label("Footnotes:");
                        ui.horizontal(|ui| {
                            ui.text_edit_singleline(&mut self.new_footnote);
                            if ui.button("Add").clicked() && !self.new_footnote.is_empty() {
                                let num = self.doc.footnotes.len() + 1;
                                self.doc.footnotes.push(vellum_doc::Footnote {
                                    number: num,
                                    text: std::mem::take(&mut self.new_footnote),
                                });
                                self.dirty = true;
                            }
                        });
                    }
                    _ => {
                        ui.heading("Offline Mail Merge");
                        ui.small("Replaces {{NAME}} and {{PROJECT}} placeholders.");
                        ui.label("NAME:");
                        ui.text_edit_singleline(&mut self.merge_name);
                        ui.label("PROJECT:");
                        ui.text_edit_singleline(&mut self.merge_project);
                        if ui.button("Apply Merge").clicked() {
                            self.snapshot();
                            let m = self.doc.mail_merge(&[
                                ("NAME", &self.merge_name),
                                ("PROJECT", &self.merge_project),
                            ]);
                            self.doc = m;
                            self.status = "Mail merge applied locally".into();
                        }
                    }
                });
        }

        egui::CentralPanel::default().show_inside(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let mut remove_idx = None;
                let mut pending_revs: Vec<(usize, String, String)> = Vec::new();
                for (idx, block) in self.doc.blocks.iter_mut().enumerate() {
                    let is_sel = idx == self.selected_block;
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
                                        ui.small(p.style.label());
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
                                        if ui.small_button("×").clicked() {
                                            remove_idx = Some(idx);
                                        }
                                    },
                                );
                            });
                            match block {
                                DocBlock::Paragraph(p) => {
                                    let old = p.text.clone();
                                    let prefix = match p.style {
                                        ParagraphStyle::BulletItem => "• ",
                                        ParagraphStyle::Quote => "│ ",
                                        _ => "",
                                    };
                                    let resp = ui.horizontal(|ui| {
                                        if !prefix.is_empty() {
                                            ui.label(prefix);
                                        }
                                        ui.add(
                                            egui::TextEdit::multiline(&mut p.text)
                                                .desired_width(f32::INFINITY)
                                                .desired_rows(1)
                                                .font(egui::FontId::proportional(
                                                    p.font_size_pt.clamp(10.0, 26.0),
                                                )),
                                        )
                                    });
                                    if resp.inner.has_focus() {
                                        self.selected_block = idx;
                                    }
                                    if resp.inner.changed() {
                                        self.dirty = true;
                                        if self.doc.track_changes {
                                            pending_revs.push((idx, old, p.text.clone()));
                                        }
                                    }
                                }
                                DocBlock::Table(t) => {
                                    for row in &mut t.rows {
                                        ui.horizontal(|ui| {
                                            for cell in row {
                                                if ui
                                                    .add(
                                                        egui::TextEdit::singleline(cell)
                                                            .desired_width(120.0),
                                                    )
                                                    .changed()
                                                {
                                                    self.dirty = true;
                                                }
                                            }
                                        });
                                    }
                                    if ui.small_button("+ Row").clicked() {
                                        let cols = t.rows.first().map(|r| r.len()).unwrap_or(2);
                                        t.rows.push(vec![String::new(); cols]);
                                        self.dirty = true;
                                    }
                                }
                                DocBlock::Chart(spec) => {
                                    draw_chart(ui, spec, 160.0);
                                }
                                DocBlock::Image(img) => {
                                    ui.horizontal(|ui| {
                                        ui.label("Caption:");
                                        ui.text_edit_singleline(&mut img.caption);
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
                for (bi, old, new) in pending_revs {
                    self.doc.record_revision(bi, old, new);
                }
                if let Some(i) = remove_idx {
                    if self.doc.blocks.len() > 1 {
                        self.snapshot();
                        self.doc.blocks.remove(i);
                        self.selected_block = self.selected_block.min(self.doc.blocks.len() - 1);
                    }
                }
            });
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Write — Offline Word Processor",
        [1140.0, 740.0],
        |cc| Box::new(WriteApp::new(cc)),
    )
}
