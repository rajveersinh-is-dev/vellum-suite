//! Vellum Grid — Offline Spreadsheet with incremental DAG formula engine,
//! 50+ functions, virtualized row window, Bar/HorizontalBar/Line/Pie charts,
//! pivot summary, XLSX/ODS/CSV/PDF export, and cross-app interop publishing.

use eframe::egui;
use std::path::PathBuf;
use vellum_core::{
    ChartKind, ColorRgba, HistoryStack, SuitePreferences,
    interchange::{InterchangeEnvelope, TablePayload, VellumPayload},
};
use vellum_sheet::{NumberFormat, Workbook, col_to_a1};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_chart, draw_command_palette, draw_status_bar,
    pick_open_file, pick_save_file, run_vellum_app,
};

struct GridApp {
    wb: Workbook,
    history: HistoryStack<Workbook>,
    path: Option<PathBuf>,
    dirty: bool,
    status: String,
    prefs: SuitePreferences,
    sel_row: usize,
    sel_col: usize,
    row_offset: usize,
    formula_bar: String,
    new_sheet_name: String,
    show_chart: bool,
    chart_kind: ChartKind,
    show_pivot: bool,
    pivot_group_col: usize,
    pivot_val_col: usize,
    palette_open: bool,
    palette_query: String,
}

impl GridApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        let accent = ColorRgba::rgb(22, 163, 74);
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, accent);

        let mut wb = Workbook::new("Quarterly Budget");
        let sample = [
            ("Category", "Q1", "Q2", "Total"),
            ("Hosting", "0", "0", "=B2+C2"),
            ("Storage", "120", "135", "=B3+C3"),
            ("Design", "450", "300", "=B4+C4"),
            ("Testing", "200", "250", "=B5+C5"),
            ("Total", "=SUM(B2:B5)", "=SUM(C2:C5)", "=SUM(D2:D5)"),
        ];
        for (r, row) in sample.iter().enumerate() {
            wb.set_cell(0, r, 0, row.0);
            wb.set_cell(0, r, 1, row.1);
            wb.set_cell(0, r, 2, row.2);
            wb.set_cell(0, r, 3, row.3);
        }
        Self {
            wb,
            history: HistoryStack::new(64),
            path: None,
            dirty: false,
            status: "Ready (offline) — Incremental DAG active".into(),
            prefs,
            sel_row: 5,
            sel_col: 3,
            row_offset: 0,
            formula_bar: "=SUM(D2:D5)".into(),
            new_sheet_name: String::new(),
            show_chart: true,
            chart_kind: ChartKind::Bar,
            show_pivot: false,
            pivot_group_col: 0,
            pivot_val_col: 3,
            palette_open: false,
            palette_query: String::new(),
        }
    }

    fn sync_formula_bar(&mut self) {
        self.formula_bar = self.wb.sheets[self.wb.active_sheet]
            .cells
            .get(&(self.sel_row, self.sel_col))
            .map(|c| c.raw.clone())
            .unwrap_or_default();
    }

    fn commit_formula_bar(&mut self) {
        self.history.push(self.wb.clone());
        self.wb.set_cell(
            self.wb.active_sheet,
            self.sel_row,
            self.sel_col,
            self.formula_bar.clone(),
        );
        self.dirty = true;
        let val = self
            .wb
            .get_display(self.wb.active_sheet, self.sel_row, self.sel_col);
        self.status = format!(
            "{}{} = {val} (recalculated {} formula(s))",
            col_to_a1(self.sel_col),
            self.sel_row + 1,
            self.wb.last_recalc_count
        );
    }

    fn publish_chart_interop(&mut self) {
        let accent = ColorRgba::rgb(22, 163, 74);
        let spec =
            self.wb.sheets[self.wb.active_sheet].build_chart_spec(0, 1, self.chart_kind, accent);
        let env = InterchangeEnvelope::new("grid", VellumPayload::Chart(spec));
        self.status = match env.publish_local() {
            Ok(_) => "Copied chart to Vellum shared clipboard (paste in Write/Deck!)".into(),
            Err(e) => format!("Interop error: {e}"),
        };
    }

    fn publish_table_interop(&mut self) {
        let rows = self.wb.sheets[self.wb.active_sheet].to_rows(0, 0);
        let (headers, body) = if rows.is_empty() {
            (vec![], vec![])
        } else {
            (rows[0].clone(), rows[1..].to_vec())
        };
        let env = InterchangeEnvelope::new(
            "grid",
            VellumPayload::Table(TablePayload {
                title: self.wb.sheets[self.wb.active_sheet].name.clone(),
                headers,
                rows: body,
            }),
        );
        self.status = match env.publish_local() {
            Ok(_) => "Copied table to Vellum shared clipboard".into(),
            Err(e) => format!("Interop error: {e}"),
        };
    }

    fn save_native(&mut self, save_as: bool) {
        let target = if save_as || self.path.is_none() {
            pick_save_file("Vellum Grid Workbook", &["vgrd", "json"], "workbook.vgrd")
        } else {
            self.path.clone()
        };
        if let Some(p) = target {
            match atomic_write_json(&p, &self.wb, self.prefs.max_backups) {
                Ok(()) => {
                    self.path = Some(p.clone());
                    self.dirty = false;
                    self.status = format!("Saved {}", p.display());
                }
                Err(e) => self.status = format!("Save failed: {e}"),
            }
        }
    }

    fn open_any(&mut self) {
        if let Some(p) = pick_open_file("Spreadsheets", &["vgrd", "json", "xlsx", "ods", "csv"]) {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Workbook")
                .to_string();
            let res = match ext.as_str() {
                "vgrd" | "json" => read_json::<Workbook>(&p),
                "xlsx" => std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Workbook::import_xlsx_bytes(&stem, &b)),
                "ods" => std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Workbook::import_ods_bytes(&stem, &b)),
                _ => std::fs::read_to_string(&p)
                    .map(|s| {
                        let mut wb = Workbook::new(&stem);
                        wb.import_csv_into_active(&s);
                        wb
                    })
                    .map_err(Into::into),
            };
            match res {
                Ok(mut wb) => {
                    wb.rebuild_dependency_graph();
                    self.history.push(self.wb.clone());
                    self.wb = wb;
                    self.sync_formula_bar();
                    self.dirty = false;
                    self.status = format!("Opened {}", p.display());
                }
                Err(e) => self.status = format!("Open failed: {e}"),
            }
        }
    }

    fn export_format(&mut self, ext: &str) {
        let def = format!("{}.{}", self.wb.title.replace(' ', "_"), ext);
        if let Some(p) = pick_save_file(&ext.to_uppercase(), &[ext], &def) {
            let res = match ext {
                "xlsx" => self
                    .wb
                    .export_xlsx_bytes()
                    .and_then(|b| std::fs::write(&p, b).map_err(Into::into)),
                "ods" => self
                    .wb
                    .export_ods_bytes()
                    .and_then(|b| std::fs::write(&p, b).map_err(Into::into)),
                "csv" => std::fs::write(&p, self.wb.export_active_csv()).map_err(Into::into),
                _ => self.wb.to_pdf().save(&p),
            };
            match res {
                Ok(()) => self.status = format!("Exported {}", p.display()),
                Err(e) => self.status = format!("Export failed: {e}"),
            }
        }
    }
}

impl eframe::App for GridApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(22, 163, 74);
        let ctx = ui.ctx().clone();

        let cmds = [
            ("Save Workbook", "Ctrl+S"),
            ("Open Workbook", "Ctrl+O"),
            ("Export XLSX", ""),
            ("Export ODS", ""),
            ("Export PDF", "Ctrl+Shift+P"),
            ("Copy Chart to Vellum Clipboard", ""),
            ("Copy Table to Vellum Clipboard", ""),
        ];
        if let Some(i) =
            draw_command_palette(&ctx, &mut self.palette_open, &mut self.palette_query, &cmds)
        {
            match i {
                0 => self.save_native(false),
                1 => self.open_any(),
                2 => self.export_format("xlsx"),
                3 => self.export_format("ods"),
                4 => self.export_format("pdf"),
                5 => self.publish_chart_interop(),
                6 => self.publish_table_interop(),
                _ => {}
            }
        }

        egui::Panel::top("grid_top").show_inside(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Grid",
                &self.wb.title,
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("New Workbook").clicked() {
                        self.wb = Workbook::new("Untitled Workbook");
                        self.sync_formula_bar();
                        ui.close();
                    }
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
                    if ui.button("Export XLSX...").clicked() {
                        self.export_format("xlsx");
                        ui.close();
                    }
                    if ui.button("Export ODS...").clicked() {
                        self.export_format("ods");
                        ui.close();
                    }
                    if ui.button("Export CSV...").clicked() {
                        self.export_format("csv");
                        ui.close();
                    }
                    if ui.button("Export PDF...").clicked() {
                        self.export_format("pdf");
                        ui.close();
                    }
                });
                if ui
                    .add_enabled(self.history.can_undo(), egui::Button::new("Undo"))
                    .clicked()
                {
                    if let Some(prev) = self.history.undo(self.wb.clone()) {
                        self.wb = prev;
                        self.sync_formula_bar();
                    }
                }
                if ui
                    .add_enabled(self.history.can_redo(), egui::Button::new("Redo"))
                    .clicked()
                {
                    if let Some(next) = self.history.redo(self.wb.clone()) {
                        self.wb = next;
                        self.sync_formula_bar();
                    }
                }
                ui.separator();
                if ui.button("Sort Asc").clicked() {
                    self.history.push(self.wb.clone());
                    self.wb.sheets[self.wb.active_sheet].sort_by_column(self.sel_col, true, true);
                    self.wb.recalculate_all();
                }
                if ui.button("Sort Desc").clicked() {
                    self.history.push(self.wb.clone());
                    self.wb.sheets[self.wb.active_sheet].sort_by_column(self.sel_col, false, true);
                    self.wb.recalculate_all();
                }
                if ui.button("$").clicked() {
                    if let Some(c) = self.wb.sheets[self.wb.active_sheet]
                        .cells
                        .get_mut(&(self.sel_row, self.sel_col))
                    {
                        c.format.number_format = NumberFormat::Currency;
                    }
                }
                if ui.button("%").clicked() {
                    if let Some(c) = self.wb.sheets[self.wb.active_sheet]
                        .cells
                        .get_mut(&(self.sel_row, self.sel_col))
                    {
                        c.format.number_format = NumberFormat::Percent;
                    }
                }
                ui.separator();
                if ui.button("Copy Chart").clicked() {
                    self.publish_chart_interop();
                }
                if ui.button("Copy Table").clicked() {
                    self.publish_table_interop();
                }
                ui.toggle_value(&mut self.show_chart, "Chart");
                ui.toggle_value(&mut self.show_pivot, "Pivot");
            });

            ui.horizontal(|ui| {
                ui.strong(format!("{}{}", col_to_a1(self.sel_col), self.sel_row + 1));
                ui.label("fx");
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.formula_bar)
                        .desired_width(ui.available_width() - 80.0),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    self.commit_formula_bar();
                }
                if ui.button("Apply").clicked() {
                    self.commit_formula_bar();
                }
            });
        });

        egui::Panel::bottom("grid_bottom").show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                for i in 0..self.wb.sheets.len() {
                    let active = i == self.wb.active_sheet;
                    if ui
                        .selectable_label(active, &self.wb.sheets[i].name)
                        .clicked()
                    {
                        self.wb.active_sheet = i;
                        self.sync_formula_bar();
                    }
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_sheet_name)
                        .hint_text("Sheet name")
                        .desired_width(90.0),
                );
                if ui.small_button("+ Sheet").clicked() {
                    let n = if self.new_sheet_name.trim().is_empty() {
                        format!("Sheet{}", self.wb.sheets.len() + 1)
                    } else {
                        std::mem::take(&mut self.new_sheet_name)
                    };
                    self.wb.add_sheet(&n);
                    self.wb.active_sheet = self.wb.sheets.len() - 1;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.row_offset)
                            .range(0..=999_900)
                            .prefix("Row "),
                    );
                });
            });
            let sheet = &self.wb.sheets[self.wb.active_sheet];
            let (mr, mc) = sheet.max_bounds();
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} rows × {} cols | {} cells | last recalc: {}",
                    mr,
                    mc,
                    sheet.cells.len(),
                    self.wb.last_recalc_count
                ),
            );
        });

        if self.show_chart || self.show_pivot {
            egui::Panel::right("grid_side")
                .default_width(290.0)
                .show_inside(ui, |ui| {
                    let sheet = &self.wb.sheets[self.wb.active_sheet];
                    if self.show_chart {
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.chart_kind, ChartKind::Bar, "Bar");
                            ui.selectable_value(
                                &mut self.chart_kind,
                                ChartKind::HorizontalBar,
                                "HBar",
                            );
                            ui.selectable_value(&mut self.chart_kind, ChartKind::Line, "Line");
                            ui.selectable_value(&mut self.chart_kind, ChartKind::Pie, "Pie");
                        });
                        let spec = sheet.build_chart_spec(0, 1, self.chart_kind, accent);
                        draw_chart(ui, &spec, 190.0);
                        ui.separator();
                    }
                    if self.show_pivot {
                        ui.heading("Pivot Summary");
                        ui.horizontal(|ui| {
                            ui.label("Group col:");
                            ui.add(egui::DragValue::new(&mut self.pivot_group_col).range(0..=25));
                            ui.label("Sum col:");
                            ui.add(egui::DragValue::new(&mut self.pivot_val_col).range(0..=25));
                        });
                        for (k, v) in
                            sheet.pivot_sum(self.pivot_group_col, self.pivot_val_col, true)
                        {
                            ui.horizontal(|ui| {
                                ui.label(k);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.strong(format!("{v:.2}"));
                                    },
                                );
                            });
                        }
                    }
                });
        }

        // Virtualized grid window: renders only 32 visible rows regardless of sheet size!
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let visible_rows = 32usize;
            let visible_cols = 12usize;
            egui::ScrollArea::both().show(ui, |ui| {
                egui::Grid::new("vellum_grid_table")
                    .striped(true)
                    .spacing([2.0, 2.0])
                    .show(ui, |ui| {
                        ui.strong("");
                        for c in 0..visible_cols {
                            ui.strong(format!("  {}  ", col_to_a1(c)));
                        }
                        ui.end_row();
                        for i in 0..visible_rows {
                            let r = self.row_offset + i;
                            ui.weak(format!("{:>4}", r + 1));
                            for c in 0..visible_cols {
                                let val = self.wb.get_display(self.wb.active_sheet, r, c);
                                let selected = r == self.sel_row && c == self.sel_col;
                                if ui
                                    .add_sized(
                                        [88.0, 22.0],
                                        egui::Button::new(val).selected(selected),
                                    )
                                    .clicked()
                                {
                                    self.sel_row = r;
                                    self.sel_col = c;
                                    self.sync_formula_bar();
                                }
                            }
                            ui.end_row();
                        }
                    });
            });
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Grid — Offline Spreadsheet",
        [1180.0, 740.0],
        |cc| Box::new(GridApp::new(cc)),
    )
}
