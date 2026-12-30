//! Vellum Write — Ultra-lightweight, fully offline Word processor.

use eframe::egui;
use std::path::PathBuf;
use vellum_core::{ColorRgba, HistoryStack, PageOrientation, PageSize, SuitePreferences};
use vellum_doc::{
    DocBlock, DocImage, DocTable, Document, Paragraph, ParagraphStyle, SpellChecker, TextAlign,
};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_status_bar, pick_open_file, pick_save_file,
    run_vellum_app,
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
    show_find: bool,
    show_spell: bool,
    show_layout: bool,
    spell: SpellChecker,
    new_footnote: String,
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
            status: "Ready (offline)".into(),
            prefs,
            selected_block: 0,
            find_query: String::new(),
            replace_text: String::new(),
            show_find: false,
            show_spell: false,
            show_layout: false,
            spell: SpellChecker::new(),
            new_footnote: String::new(),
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
}

impl eframe::App for WriteApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(37, 99, 235);
        let ctx = ui.ctx().clone();

        // Top menu & header bar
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
                            ("letter", "Business Letter"),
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
                    self.selected_block = self.doc.blocks.len() - 1;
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
                if ui.button("+ Page Break").clicked() {
                    self.snapshot();
                    self.doc.blocks.push(DocBlock::PageBreak);
                }
                ui.separator();
                ui.toggle_value(&mut self.show_find, "Find");
                ui.toggle_value(&mut self.show_spell, "Spellcheck");
                ui.toggle_value(&mut self.show_layout, "Page Layout");
            });

            // Formatting toolbar for active paragraph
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
                });
            }
        });

        // Bottom status bar
        let stats = self.doc.stats();
        egui::Panel::bottom("write_bottom").show_inside(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} words | {} chars | {} paras | ~{} page(s) | ~{} min read",
                    stats.words,
                    stats.characters,
                    stats.paragraphs,
                    stats.estimated_pages,
                    stats.reading_time_minutes
                ),
            );
        });

        // Optional Find/Replace or Spellcheck or Layout side panel
        if self.show_find || self.show_spell || self.show_layout {
            egui::Panel::right("write_inspector")
                .default_width(260.0)
                .show_inside(ui, |ui| {
                    if self.show_find {
                        ui.heading("Find & Replace");
                        ui.text_edit_singleline(&mut self.find_query);
                        ui.label("Replace with:");
                        ui.text_edit_singleline(&mut self.replace_text);
                        let hits = self.doc.find(&self.find_query, false).len();
                        ui.small(format!("{hits} match(es)"));
                        if ui.button("Replace All").clicked() {
                            self.snapshot();
                            let n =
                                self.doc
                                    .replace_all(&self.find_query, &self.replace_text, false);
                            self.status = format!("Replaced {n} occurrence(s)");
                        }
                        ui.separator();
                    }
                    if self.show_spell {
                        ui.heading("Offline Spellcheck");
                        let mut issues = Vec::new();
                        for b in &self.doc.blocks {
                            if let DocBlock::Paragraph(p) = b {
                                for w in self.spell.find_misspelled(&p.text) {
                                    issues.push(w.to_string());
                                }
                            }
                        }
                        if issues.is_empty() {
                            ui.colored_label(
                                egui::Color32::from_rgb(22, 163, 74),
                                "No spelling issues found.",
                            );
                        } else {
                            ui.small(format!("{} flagged word(s):", issues.len()));
                            for w in issues.iter().take(20) {
                                ui.label(format!("• {w}"));
                            }
                        }
                        ui.separator();
                    }
                    if self.show_layout {
                        ui.heading("Page Layout");
                        ui.label("Document Title:");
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
                        for fn_item in &self.doc.footnotes {
                            ui.small(format!("[{}] {}", fn_item.number, fn_item.text));
                        }
                    }
                });
        }

        // Main document canvas
        egui::CentralPanel::default().show_inside(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let mut remove_idx = None;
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
                                DocBlock::Image(img) => {
                                    ui.horizontal(|ui| {
                                        ui.label("Caption:");
                                        ui.text_edit_singleline(&mut img.caption);
                                    });
                                    ui.small(format!(
                                        "Size: {:.0}×{:.0} pt",
                                        img.width_pt, img.height_pt
                                    ));
                                }
                                DocBlock::PageBreak => {
                                    ui.separator();
                                    ui.centered_and_justified(|ui| ui.small("— Page Break —"));
                                }
                            }
                        });
                    ui.add_space(4.0);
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
        [1100.0, 720.0],
        |cc| Box::new(WriteApp::new(cc)),
    )
}
