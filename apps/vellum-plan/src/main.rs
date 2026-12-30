//! Vellum Plan — Offline Project & Gantt app with mathematically correct
//! Critical Path Method (CPM) forward/backward scheduling passes, ES/EF/LS/LF,
//! total slack calculation, dependencies, baselines, and PDF export.

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use vellum_core::{ColorRgba, SuitePreferences};
use vellum_pdf::PdfDocument;
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_status_bar, pick_open_file, pick_save_file,
    run_vellum_app,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProjectTask {
    id: usize,
    name: String,
    duration_days: usize,
    depends_on: Option<usize>,
    assignee: String,
    progress_pct: u8,
    milestone: bool,
    #[serde(default)]
    baseline_end: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CpmTiming {
    es: usize,
    ef: usize,
    ls: usize,
    lf: usize,
    slack: usize,
    critical: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Project {
    title: String,
    tasks: Vec<ProjectTask>,
}

impl Project {
    fn sample() -> Self {
        Self {
            title: "Vellum v0.2 Release".into(),
            tasks: vec![
                ProjectTask {
                    id: 1,
                    name: "Architecture Audit".into(),
                    duration_days: 3,
                    depends_on: None,
                    assignee: "Alice".into(),
                    progress_pct: 100,
                    milestone: false,
                    baseline_end: Some(3),
                },
                ProjectTask {
                    id: 2,
                    name: "Core Engine Build".into(),
                    duration_days: 6,
                    depends_on: Some(1),
                    assignee: "Bob".into(),
                    progress_pct: 90,
                    milestone: false,
                    baseline_end: Some(9),
                },
                ProjectTask {
                    id: 3,
                    name: "UI & Themes".into(),
                    duration_days: 3,
                    depends_on: Some(1),
                    assignee: "Carol".into(),
                    progress_pct: 70,
                    milestone: false,
                    baseline_end: Some(6),
                },
                ProjectTask {
                    id: 4,
                    name: "QA & Benchmarks".into(),
                    duration_days: 4,
                    depends_on: Some(2),
                    assignee: "Dave".into(),
                    progress_pct: 40,
                    milestone: false,
                    baseline_end: Some(13),
                },
                ProjectTask {
                    id: 5,
                    name: "Release Cut".into(),
                    duration_days: 1,
                    depends_on: Some(4),
                    assignee: "Team".into(),
                    progress_pct: 0,
                    milestone: true,
                    baseline_end: Some(14),
                },
            ],
        }
    }

    /// Computes true CPM forward pass (ES/EF) and backward pass (LS/LF/slack).
    fn compute_cpm(&self) -> (HashMap<usize, CpmTiming>, usize) {
        let mut es: HashMap<usize, usize> = HashMap::new();
        let mut ef: HashMap<usize, usize> = HashMap::new();
        let by_id: HashMap<usize, &ProjectTask> = self.tasks.iter().map(|t| (t.id, t)).collect();

        // Forward pass (iterated to handle arbitrary task ordering cleanly)
        for _ in 0..self.tasks.len().max(1) {
            for t in &self.tasks {
                let start = t
                    .depends_on
                    .and_then(|dep| ef.get(&dep).copied())
                    .unwrap_or(0);
                es.insert(t.id, start);
                ef.insert(t.id, start + t.duration_days);
            }
        }
        let project_end = ef.values().copied().max().unwrap_or(0);

        // Backward pass
        let mut lf: HashMap<usize, usize> =
            self.tasks.iter().map(|t| (t.id, project_end)).collect();
        let mut ls: HashMap<usize, usize> = self
            .tasks
            .iter()
            .map(|t| (t.id, project_end.saturating_sub(t.duration_days)))
            .collect();
        for _ in 0..self.tasks.len().max(1) {
            for t in &self.tasks {
                let latest_finish = self
                    .tasks
                    .iter()
                    .filter(|s| s.depends_on == Some(t.id))
                    .filter_map(|s| ls.get(&s.id).copied())
                    .min()
                    .unwrap_or(project_end);
                lf.insert(t.id, latest_finish);
                ls.insert(t.id, latest_finish.saturating_sub(t.duration_days));
            }
        }

        let mut timings = HashMap::new();
        for t in by_id.values() {
            let s = es[&t.id];
            let f = ef[&t.id];
            let l_s = ls[&t.id];
            let l_f = lf[&t.id];
            let slack = l_s.saturating_sub(s);
            timings.insert(
                t.id,
                CpmTiming {
                    es: s,
                    ef: f,
                    ls: l_s,
                    lf: l_f,
                    slack,
                    critical: slack == 0,
                },
            );
        }
        (timings, project_end)
    }

    fn to_pdf(&self) -> PdfDocument {
        let (timings, _) = self.compute_cpm();
        let mut doc = PdfDocument::new(&self.title);
        let headers = vec![
            "ID".into(),
            "Task".into(),
            "Assignee".into(),
            "ES".into(),
            "EF".into(),
            "Slack".into(),
            "Critical".into(),
            "Progress".into(),
        ];
        let rows: Vec<Vec<String>> = self
            .tasks
            .iter()
            .map(|t| {
                let tm = timings[&t.id];
                vec![
                    t.id.to_string(),
                    t.name.clone(),
                    t.assignee.clone(),
                    format!("D{}", tm.es),
                    format!("D{}", tm.ef),
                    format!("{}d", tm.slack),
                    if tm.critical { "YES" } else { "no" }.into(),
                    format!("{}%", t.progress_pct),
                ]
            })
            .collect();
        doc.add_paginated_table(
            &self.title,
            &[36.0, 210.0, 90.0, 52.0, 52.0, 60.0, 70.0, 80.0],
            &headers,
            &rows,
            792.0,
            612.0,
            9.0,
        );
        doc
    }
}

struct PlanApp {
    project: Project,
    new_name: String,
    new_assignee: String,
    new_dur: usize,
    status: String,
    prefs: SuitePreferences,
}

impl PlanApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, ColorRgba::rgb(79, 70, 229));
        Self {
            project: Project::sample(),
            new_name: String::new(),
            new_assignee: "Unassigned".into(),
            new_dur: 3,
            status: "Ready (offline CPM scheduler active)".into(),
            prefs,
        }
    }
}

impl eframe::App for PlanApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(79, 70, 229);
        let ctx = ui.ctx().clone();
        let (timings, project_end) = self.project.compute_cpm();

        egui::Panel::top("plan_top").show_inside(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Plan",
                &self.project.title,
                false,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vpln...").clicked() {
                        if let Some(p) = pick_open_file("Vellum Plan", &["vpln", "json"]) {
                            if let Ok(pr) = read_json::<Project>(&p) {
                                self.project = pr;
                            }
                        }
                        ui.close();
                    }
                    if ui.button("Save .vpln...").clicked() {
                        if let Some(p) = pick_save_file("Vellum Plan", &["vpln"], "project.vpln") {
                            let _ = atomic_write_json(&p, &self.project, self.prefs.max_backups);
                            self.status = "Saved".into();
                        }
                        ui.close();
                    }
                    if ui.button("Export Schedule PDF...").clicked() {
                        if let Some(p) = pick_save_file("PDF", &["pdf"], "schedule.pdf") {
                            let _ = self.project.to_pdf().save(&p);
                            self.status = "Exported PDF".into();
                        }
                        ui.close();
                    }
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_name)
                        .hint_text("Task name")
                        .desired_width(160.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_assignee)
                        .hint_text("Assignee")
                        .desired_width(90.0),
                );
                ui.add(
                    egui::DragValue::new(&mut self.new_dur)
                        .range(1..=60)
                        .suffix("d"),
                );
                if ui.button("+ Add Task").clicked() && !self.new_name.trim().is_empty() {
                    let id = self.project.tasks.iter().map(|t| t.id).max().unwrap_or(0) + 1;
                    let dep = self.project.tasks.last().map(|t| t.id);
                    self.project.tasks.push(ProjectTask {
                        id,
                        name: std::mem::take(&mut self.new_name),
                        duration_days: self.new_dur,
                        depends_on: dep,
                        assignee: self.new_assignee.clone(),
                        progress_pct: 0,
                        milestone: false,
                        baseline_end: None,
                    });
                }
            });
        });

        egui::Panel::bottom("plan_bottom").show_inside(ui, |ui| {
            let crit_count = timings.values().filter(|t| t.critical).count();
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} tasks | {} critical | Total duration: {} days",
                    self.project.tasks.len(),
                    crit_count,
                    project_end
                ),
            );
        });

        egui::CentralPanel::default().show_inside(ui, |ui| {
            let total_days = project_end.max(15);
            let day_w = 34.0f32;
            egui::ScrollArea::both().show(ui, |ui| {
                for task in &mut self.project.tasks {
                    let tm = timings[&task.id];
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [180.0, 24.0],
                            egui::Label::new(format!("{}. {}", task.id, task.name)),
                        );
                        ui.add_sized([70.0, 24.0], egui::Label::new(&task.assignee));
                        ui.add_sized([68.0, 24.0], egui::Label::new(format!("S:{}d", tm.slack)));
                        ui.add(
                            egui::DragValue::new(&mut task.progress_pct)
                                .range(0..=100)
                                .suffix("%"),
                        );
                        let (bar_rect, _) = ui.allocate_exact_size(
                            egui::vec2(total_days as f32 * day_w, 22.0),
                            egui::Sense::hover(),
                        );
                        let painter = ui.painter_at(bar_rect);
                        painter.rect_filled(bar_rect, 2.0, egui::Color32::from_gray(240));
                        let bx = bar_rect.left() + tm.es as f32 * day_w;
                        let bw = (task.duration_days as f32 * day_w).max(14.0);
                        let color = if tm.critical {
                            egui::Color32::from_rgb(225, 29, 72)
                        } else {
                            egui::Color32::from_rgb(79, 70, 229)
                        };
                        let r = egui::Rect::from_min_size(
                            egui::pos2(bx, bar_rect.top() + 3.0),
                            egui::vec2(bw, 16.0),
                        );
                        painter.rect_filled(r, 4.0, color);
                        let done_w = bw * (task.progress_pct as f32 / 100.0);
                        painter.rect_filled(
                            egui::Rect::from_min_size(r.min, egui::vec2(done_w, 16.0)),
                            4.0,
                            egui::Color32::from_rgb(22, 163, 74),
                        );
                    });
                }
            });
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Plan — Offline Project & Gantt",
        [1140.0, 680.0],
        |cc| Box::new(PlanApp::new(cc)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpm_computes_exact_es_ef_ls_lf_and_slack() {
        let p = Project::sample();
        let (timings, total) = p.compute_cpm();
        assert_eq!(total, 14); // 3 + 6 + 4 + 1
        assert_eq!(timings[&1].es, 0);
        assert_eq!(timings[&1].ef, 3);
        assert!(timings[&1].critical);
        assert!(timings[&2].critical);
        assert!(!timings[&3].critical);
        assert_eq!(timings[&3].slack, 8); // Can slide until day 14
        assert!(timings[&4].critical);
        assert!(timings[&5].critical);
    }
}
