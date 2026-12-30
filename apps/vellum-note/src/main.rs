//! Vellum Note — Ultra-lightweight, fully offline Note-taking app.

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use vellum_core::{ColorRgba, SuitePreferences};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_status_bar, pick_open_file, pick_save_file,
    run_vellum_app,
};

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
    updated: String,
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

struct NoteApp {
    nb: Notebook,
    path: Option<PathBuf>,
    dirty: bool,
    status: String,
    prefs: SuitePreferences,
    sel_sec: usize,
    sel_page: usize,
    search: String,
    new_task: String,
    new_tag: String,
    new_section: String,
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
                        title: "Welcome to Vellum Note".into(),
                        body: "Organize notebooks, sections, pages, checklists, and tags completely offline.".into(),
                        tags: vec!["welcome".into(), "offline".into()],
                        checklist: vec![
                            CheckItem { done: true, text: "Zero cloud required".into() },
                            CheckItem { done: false, text: "Add your first project note".into() },
                        ],
                        updated: vellum_core::now_iso(),
                    }],
                },
                Section { name: "Projects".into(), pages: vec![NotePage { title: "Ideas".into(), body: "Brainstorm here...".into(), tags: vec![], checklist: vec![], updated: vellum_core::now_iso() }] },
            ],
        };
        Self {
            nb,
            path: None,
            dirty: false,
            status: "Ready (offline)".into(),
            prefs,
            sel_sec: 0,
            sel_page: 0,
            search: String::new(),
            new_task: String::new(),
            new_tag: String::new(),
            new_section: String::new(),
        }
    }
}

impl eframe::App for NoteApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(124, 58, 237);
        let ctx = ui.ctx().clone();

        egui::Panel::top("note_top").show_inside(ui, |ui| {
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
            ui.horizontal(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vnot...").clicked() {
                        if let Some(p) = pick_open_file("Vellum Notebook", &["vnot", "json"]) {
                            if let Ok(nb) = read_json::<Notebook>(&p) {
                                self.nb = nb;
                                self.path = Some(p);
                                self.dirty = false;
                            }
                        }
                        ui.close();
                    }
                    if ui.button("Save .vnot...").clicked() {
                        let target = self.path.clone().or_else(|| {
                            pick_save_file("Vellum Notebook", &["vnot"], "notebook.vnot")
                        });
                        if let Some(p) = target {
                            if atomic_write_json(&p, &self.nb, self.prefs.max_backups).is_ok() {
                                self.path = Some(p);
                                self.dirty = false;
                                self.status = "Saved".into();
                            }
                        }
                        ui.close();
                    }
                });
                ui.label("Search:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("Filter pages/tags...")
                        .desired_width(220.0),
                );
            });
        });

        egui::Panel::bottom("note_bottom").show_inside(ui, |ui| {
            let total_pages: usize = self.nb.sections.iter().map(|s| s.pages.len()).sum();
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} section(s) | {} page(s)",
                    self.nb.sections.len(),
                    total_pages
                ),
            );
        });

        egui::Panel::left("note_sections")
            .default_width(170.0)
            .show_inside(ui, |ui| {
                ui.heading("Sections");
                for (i, s) in self.nb.sections.iter().enumerate() {
                    if ui.selectable_label(i == self.sel_sec, &s.name).clicked() {
                        self.sel_sec = i;
                        self.sel_page = 0;
                    }
                }
                ui.separator();
                ui.add(egui::TextEdit::singleline(&mut self.new_section).hint_text("Section name"));
                if ui.small_button("+ Section").clicked() && !self.new_section.trim().is_empty() {
                    self.nb.sections.push(Section {
                        name: std::mem::take(&mut self.new_section),
                        pages: vec![NotePage {
                            title: "New Page".into(),
                            body: String::new(),
                            tags: vec![],
                            checklist: vec![],
                            updated: vellum_core::now_iso(),
                        }],
                    });
                    self.sel_sec = self.nb.sections.len() - 1;
                    self.sel_page = 0;
                    self.dirty = true;
                }
            });

        egui::Panel::left("note_pages")
            .default_width(190.0)
            .show_inside(ui, |ui| {
                ui.heading("Pages");
                let q = self.search.to_lowercase();
                let sec = &mut self.nb.sections[self.sel_sec];
                for (pi, page) in sec.pages.iter().enumerate() {
                    if !q.is_empty()
                        && !page.title.to_lowercase().contains(&q)
                        && !page.body.to_lowercase().contains(&q)
                        && !page.tags.iter().any(|t| t.to_lowercase().contains(&q))
                    {
                        continue;
                    }
                    if ui
                        .selectable_label(pi == self.sel_page, &page.title)
                        .clicked()
                    {
                        self.sel_page = pi;
                    }
                }
                ui.separator();
                if ui.small_button("+ Page").clicked() {
                    sec.pages.push(NotePage {
                        title: "Untitled Page".into(),
                        body: String::new(),
                        tags: vec![],
                        checklist: vec![],
                        updated: vellum_core::now_iso(),
                    });
                    self.sel_page = sec.pages.len() - 1;
                    self.dirty = true;
                }
            });

        egui::CentralPanel::default().show_inside(ui, |ui| {
            if let Some(page) = self
                .nb
                .sections
                .get_mut(self.sel_sec)
                .and_then(|s| s.pages.get_mut(self.sel_page))
            {
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut page.title)
                            .font(egui::FontId::proportional(20.0))
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
                    self.dirty = true;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.small("Tags:");
                    for t in &page.tags {
                        ui.strong(format!("#{t}"));
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_tag)
                            .hint_text("tag")
                            .desired_width(80.0),
                    );
                    if ui.small_button("+").clicked() && !self.new_tag.trim().is_empty() {
                        page.tags.push(std::mem::take(&mut self.new_tag));
                        self.dirty = true;
                    }
                });
                ui.separator();
                if ui
                    .add(
                        egui::TextEdit::multiline(&mut page.body)
                            .desired_rows(12)
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
                    self.dirty = true;
                }
                ui.separator();
                ui.strong("Checklist");
                for item in &mut page.checklist {
                    if ui.checkbox(&mut item.done, &item.text).changed() {
                        self.dirty = true;
                    }
                }
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_task)
                            .hint_text("Add checklist item...")
                            .desired_width(240.0),
                    );
                    if ui.small_button("+ Add").clicked() && !self.new_task.trim().is_empty() {
                        page.checklist.push(CheckItem {
                            done: false,
                            text: std::mem::take(&mut self.new_task),
                        });
                        self.dirty = true;
                    }
                });
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app("Vellum Note — Offline Notebooks", [1080.0, 680.0], |cc| {
        Box::new(NoteApp::new(cc))
    })
}
