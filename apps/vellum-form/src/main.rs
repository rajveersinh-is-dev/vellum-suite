//! Vellum Form — Ultra-lightweight, fully offline Form Builder & Response Manager.

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use vellum_core::{ColorRgba, SuitePreferences, csv_escape};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_bar_chart, draw_status_bar, pick_open_file,
    pick_save_file, run_vellum_app,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum QKind {
    ShortText,
    Rating1to5,
    MultipleChoice,
    YesNo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Question {
    prompt: String,
    kind: QKind,
    required: bool,
    options: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FormProject {
    title: String,
    questions: Vec<Question>,
    responses: Vec<Vec<String>>,
}

impl FormProject {
    fn sample() -> Self {
        Self {
            title: "Offline Feedback Survey".into(),
            questions: vec![
                Question {
                    prompt: "Name".into(),
                    kind: QKind::ShortText,
                    required: true,
                    options: vec![],
                },
                Question {
                    prompt: "How fast does Vellum feel?".into(),
                    kind: QKind::Rating1to5,
                    required: true,
                    options: vec!["1".into(), "2".into(), "3".into(), "4".into(), "5".into()],
                },
                Question {
                    prompt: "Favorite app?".into(),
                    kind: QKind::MultipleChoice,
                    required: false,
                    options: vec!["Write".into(), "Grid".into(), "Deck".into(), "Base".into()],
                },
            ],
            responses: vec![
                vec!["Asha".into(), "5".into(), "Grid".into()],
                vec!["Marcus".into(), "4".into(), "Write".into()],
                vec!["Devon".into(), "5".into(), "Grid".into()],
            ],
        }
    }

    fn export_csv(&self) -> String {
        let mut out = self
            .questions
            .iter()
            .map(|q| csv_escape(&q.prompt))
            .collect::<Vec<_>>()
            .join(",");
        out.push('\n');
        for r in &self.responses {
            out.push_str(
                &r.iter()
                    .map(|c| csv_escape(c))
                    .collect::<Vec<_>>()
                    .join(","),
            );
            out.push('\n');
        }
        out
    }
}

struct FormApp {
    form: FormProject,
    tab: u8, // 0=Builder, 1=Fill, 2=Responses
    draft: Vec<String>,
    new_q: String,
    status: String,
    prefs: SuitePreferences,
}

impl FormApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, ColorRgba::rgb(161, 98, 7));
        let form = FormProject::sample();
        let draft = vec![String::new(); form.questions.len()];
        Self {
            form,
            tab: 0,
            draft,
            new_q: String::new(),
            status: "Ready (offline)".into(),
            prefs,
        }
    }
}

impl eframe::App for FormApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(161, 98, 7);
        let ctx = ui.ctx().clone();

        egui::Panel::top("form_top").show_inside(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Form",
                &self.form.title,
                false,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vfrm...").clicked() {
                        if let Some(p) = pick_open_file("Vellum Form", &["vfrm", "json"]) {
                            if let Ok(fp) = read_json::<FormProject>(&p) {
                                self.draft = vec![String::new(); fp.questions.len()];
                                self.form = fp;
                            }
                        }
                        ui.close();
                    }
                    if ui.button("Save .vfrm...").clicked() {
                        if let Some(p) = pick_save_file("Vellum Form", &["vfrm"], "survey.vfrm") {
                            let _ = atomic_write_json(&p, &self.form, self.prefs.max_backups);
                            self.status = "Saved".into();
                        }
                        ui.close();
                    }
                    if ui.button("Export Responses CSV...").clicked() {
                        if let Some(p) = pick_save_file("CSV", &["csv"], "responses.csv") {
                            let _ = std::fs::write(&p, self.form.export_csv());
                            self.status = "Exported CSV".into();
                        }
                        ui.close();
                    }
                });
                ui.selectable_value(&mut self.tab, 0, "Builder");
                ui.selectable_value(&mut self.tab, 1, "Fill Form");
                ui.selectable_value(&mut self.tab, 2, "Responses & Charts");
            });
        });

        egui::Panel::bottom("form_bottom").show_inside(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} questions | {} responses",
                    self.form.questions.len(),
                    self.form.responses.len()
                ),
            );
        });

        egui::CentralPanel::default().show_inside(ui, |ui| match self.tab {
            0 => {
                ui.heading("Form Builder");
                for (i, q) in self.form.questions.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!("Q{}.", i + 1));
                        ui.text_edit_singleline(&mut q.prompt);
                        ui.checkbox(&mut q.required, "Required");
                    });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_q)
                            .hint_text("New question prompt..."),
                    );
                    if ui.button("+ Add Question").clicked() && !self.new_q.trim().is_empty() {
                        self.form.questions.push(Question {
                            prompt: std::mem::take(&mut self.new_q),
                            kind: QKind::ShortText,
                            required: false,
                            options: vec![],
                        });
                        self.draft.push(String::new());
                    }
                });
            }
            1 => {
                ui.heading("Offline Form Submission");
                for (i, q) in self.form.questions.iter().enumerate() {
                    ui.label(&q.prompt);
                    if let Some(slot) = self.draft.get_mut(i) {
                        if q.kind == QKind::ShortText {
                            ui.text_edit_singleline(slot);
                        } else {
                            ui.horizontal(|ui| {
                                for opt in &q.options {
                                    ui.selectable_value(slot, opt.clone(), opt);
                                }
                            });
                        }
                    }
                }
                if ui.button("Submit Response Locally").clicked() {
                    self.form.responses.push(self.draft.clone());
                    self.draft = vec![String::new(); self.form.questions.len()];
                    self.status = "Response saved offline!".into();
                }
            }
            _ => {
                ui.heading("Response Summary");
                let mut counts: BTreeMap<String, f64> = BTreeMap::new();
                for r in &self.form.responses {
                    if let Some(ans) = r.get(2) {
                        if !ans.is_empty() {
                            *counts.entry(ans.clone()).or_insert(0.0) += 1.0;
                        }
                    }
                }
                let chart_data: Vec<(String, f64)> = counts.into_iter().collect();
                draw_bar_chart(ui, "Favorite App Breakdown", &chart_data, accent, 180.0);
                ui.separator();
                egui::Grid::new("form_resp_grid")
                    .striped(true)
                    .show(ui, |ui| {
                        for q in &self.form.questions {
                            ui.strong(&q.prompt);
                        }
                        ui.end_row();
                        for r in &self.form.responses {
                            for v in r {
                                ui.label(v);
                            }
                            ui.end_row();
                        }
                    });
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Form — Offline Forms & Surveys",
        [1040.0, 680.0],
        |cc| Box::new(FormApp::new(cc)),
    )
}
