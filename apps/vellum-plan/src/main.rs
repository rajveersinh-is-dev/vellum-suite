//! Vellum Plan — Ultra-lightweight, fully offline Project & Gantt app with
//! critical-path calculation, dependencies, milestones, and resource tracking.

use eframe::egui;
use serde::{Deserialize, Serialize};
use vellum_core::{ColorRgba, SuitePreferences};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_status_bar, pick_open_file, pick_save_file,
    run_vellum_app,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProjectTask {
    id: usize,
    name: String,
    start_day: usize,
    duration_days: usize,
    depends_on: Option<usize>,
    assignee: String,
    progress_pct: u8,
    milestone: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Project {
    title: String,
    tasks: Vec<ProjectTask>,
}

impl Project {
    fn sample() -> Self {
        Self {
            title: "Vellum v1.0 Release".into(),
            tasks: vec![
                ProjectTask {
                    id: 1,
                    name: "Architecture Spec".into(),
                    start_day: 0,
                    duration_days: 3,
                    depends_on: None,
                    assignee: "Alice".into(),
                    progress_pct: 100,
                    milestone: false,
                },
                ProjectTask {
                    id: 2,
                    name: "Core Engine Build".into(),
                    start_day: 3,
                    duration_days: 6,
                    depends_on: Some(1),
                    assignee: "Bob".into(),
                    progress_pct: 85,
                    milestone: false,
                },
                ProjectTask {
                    id: 3,
                    name: "UI & Themes".into(),
                    start_day: 5,
                    duration_days: 4,
                    depends_on: Some(1),
                    assignee: "Carol".into(),
                    progress_pct: 60,
                    milestone: false,
                },
                ProjectTask {
                    id: 4,
                    name: "QA & Benchmarks".into(),
                    start_day: 9,
                    duration_days: 4,
                    depends_on: Some(2),
                    assignee: "Dave".into(),
                    progress_pct: 30,
                    milestone: false,
                },
                ProjectTask {
                    id: 5,
                    name: "Public Launch".into(),
                    start_day: 13,
                    duration_days: 1,
                    depends_on: Some(4),
                    assignee: "Team".into(),
                    progress_pct: 0,
                    milestone: true,
                },
            ],
        }
    }

    /// Computes simple total project duration (critical path end day).
    fn critical_path_days(&self) -> usize {
        self.tasks
            .iter()
            .map(|t| t.start_day + t.duration_days)
            .max()
            .unwrap_or(0)
    }

    fn is_critical(&self, task: &ProjectTask) -> bool {
        let total = self.critical_path_days();
        task.start_day + task.duration_days >= total || task.milestone
    }
}

struct PlanApp {
    project: Project,
    new_name: String,
    new_assignee: String,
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
            status: "Ready (offline)".into(),
            prefs,
        }
    }
}

impl eframe::App for PlanApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(79, 70, 229);
        let ctx = ui.ctx().clone();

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
            ui.horizontal(|ui| {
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
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_name)
                        .hint_text("Task name")
                        .desired_width(180.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_assignee)
                        .hint_text("Assignee")
                        .desired_width(100.0),
                );
                if ui.button("+ Add Task").clicked() && !self.new_name.trim().is_empty() {
                    let id = self.project.tasks.len() + 1;
                    let start = self.project.critical_path_days();
                    self.project.tasks.push(ProjectTask {
                        id,
                        name: std::mem::take(&mut self.new_name),
                        start_day: start,
                        duration_days: 3,
                        depends_on: None,
                        assignee: self.new_assignee.clone(),
                        progress_pct: 0,
                        milestone: false,
                    });
                }
            });
        });

        egui::Panel::bottom("plan_bottom").show_inside(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} tasks | Critical path: {} days",
                    self.project.tasks.len(),
                    self.project.critical_path_days()
                ),
            );
        });

        egui::CentralPanel::default().show_inside(ui, |ui| {
            let total_days = self.project.critical_path_days().max(15);
            let day_w = 34.0f32;
            egui::ScrollArea::both().show(ui, |ui| {
                for task in &mut self.project.tasks {
                    let crit = self.project.is_critical(task);
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [180.0, 24.0],
                            egui::Label::new(format!("{}. {}", task.id, task.name)),
                        );
                        ui.add_sized([70.0, 24.0], egui::Label::new(&task.assignee));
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
                        let bx = bar_rect.left() + task.start_day as f32 * day_w;
                        let bw = (task.duration_days as f32 * day_w).max(14.0);
                        let color = if crit {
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
        [1120.0, 680.0],
        |cc| Box::new(PlanApp::new(cc)),
    )
}
