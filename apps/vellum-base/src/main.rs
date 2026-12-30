//! Vellum Base — Offline Relational Database with JOIN, GROUP BY, DISTINCT,
//! ALTER TABLE, transactions (BEGIN/COMMIT/ROLLBACK), SQLite .sql script
//! import/export, CSV export, and paginated PDF reports.

use eframe::egui;
use std::path::PathBuf;
use vellum_core::{ColorRgba, SuitePreferences};
use vellum_pdf::PdfDocument;
use vellum_storage::rdb::{ColumnDef, ColumnType, Database, QueryResult, Table, Value};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_command_palette, draw_status_bar, pick_open_file,
    pick_save_file, run_vellum_app,
};

struct BaseApp {
    db: Database,
    path: Option<PathBuf>,
    dirty: bool,
    status: String,
    prefs: SuitePreferences,
    active_table: Option<String>,
    sql_input: String,
    query_result: Option<QueryResult>,
    new_table_name: String,
    tab: u8,
    palette_open: bool,
    palette_query: String,
}

impl BaseApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        let accent = ColorRgba::rgb(190, 24, 93);
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, accent);

        let mut db = Database::new("StarterDB");
        let _ = db.execute_script(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, city TEXT);\n\
             CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), item TEXT, total REAL);\n\
             INSERT INTO customers VALUES (1, 'Asha Rao', 'Bengaluru');\n\
             INSERT INTO customers VALUES (2, 'Marcus Chen', 'Austin');\n\
             INSERT INTO orders VALUES (101, 1, 'Annual License', 0.0);\n\
             INSERT INTO orders VALUES (102, 2, 'Support Pack', 249.5);\n\
             INSERT INTO orders VALUES (103, 1, 'Training', 150.0);\n",
        );

        Self {
            db,
            path: None,
            dirty: false,
            status: "Ready (offline SQL engine with JOIN/GROUP BY/Transactions)".into(),
            prefs,
            active_table: Some("customers".into()),
            sql_input: "SELECT customers.name, orders.item, orders.total FROM customers INNER JOIN orders ON customers.id = orders.customer_id ORDER BY orders.total DESC".into(),
            query_result: None,
            new_table_name: String::new(),
            tab: 0,
            palette_open: false,
            palette_query: String::new(),
        }
    }

    fn run_sql(&mut self) {
        match self.db.execute_sql(&self.sql_input) {
            Ok(res) => {
                self.status = res.message.clone();
                self.query_result = Some(res);
                self.dirty = true;
            }
            Err(e) => {
                self.status = format!("SQL error: {e}");
                self.query_result = None;
            }
        }
    }
}

impl eframe::App for BaseApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(190, 24, 93);
        let ctx = ui.ctx().clone();

        let cmds = [
            ("Run SQL Query", ""),
            ("Import SQLite .sql Script", ""),
            ("Export SQLite .sql Dump", ""),
            ("Begin Transaction", ""),
            ("Commit Transaction", ""),
            ("Rollback Transaction", ""),
        ];
        if let Some(i) =
            draw_command_palette(&ctx, &mut self.palette_open, &mut self.palette_query, &cmds)
        {
            match i {
                0 => {
                    self.tab = 1;
                    self.run_sql();
                }
                1 => {
                    if let Some(p) = pick_open_file("SQL Script", &["sql"]) {
                        if let Ok(s) = std::fs::read_to_string(&p) {
                            self.status = match self.db.execute_script(&s) {
                                Ok(n) => format!("Executed {n} SQL statement(s)"),
                                Err(e) => format!("Script error: {e}"),
                            };
                        }
                    }
                }
                2 => {
                    if let Some(p) = pick_save_file("SQL Script", &["sql"], "export.sql") {
                        let _ = std::fs::write(&p, self.db.export_sqlite_sql());
                        self.status = "Exported SQL dump".into();
                    }
                }
                3 => {
                    self.status = format!("{:?}", self.db.begin_transaction());
                }
                4 => {
                    self.status = format!("{:?}", self.db.commit());
                }
                5 => {
                    self.status = format!("{:?}", self.db.rollback());
                }
                _ => {}
            }
        }

        egui::Panel::top("base_top").show_inside(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Base",
                &self.db.name,
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vdb...").clicked() {
                        if let Some(p) = pick_open_file("Vellum Database", &["vdb", "json"]) {
                            if let Ok(db) = read_json::<Database>(&p) {
                                self.db = db;
                                self.path = Some(p);
                                self.dirty = false;
                            }
                        }
                        ui.close();
                    }
                    if ui.button("Save .vdb...").clicked() {
                        let target = self.path.clone().or_else(|| {
                            pick_save_file("Vellum Database", &["vdb"], "database.vdb")
                        });
                        if let Some(p) = target {
                            if atomic_write_json(&p, &self.db, self.prefs.max_backups).is_ok() {
                                self.path = Some(p.clone());
                                self.dirty = false;
                                self.status = format!("Saved {}", p.display());
                            }
                        }
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Import SQLite .sql...").clicked() {
                        if let Some(p) = pick_open_file("SQL Script", &["sql"]) {
                            if let Ok(s) = std::fs::read_to_string(&p) {
                                self.status = match self.db.execute_script(&s) {
                                    Ok(n) => format!("Imported {n} SQL statement(s)"),
                                    Err(e) => format!("Import error: {e}"),
                                };
                            }
                        }
                        ui.close();
                    }
                    if ui.button("Export SQLite .sql...").clicked() {
                        if let Some(p) = pick_save_file("SQL Script", &["sql"], "export.sql") {
                            let _ = std::fs::write(&p, self.db.export_sqlite_sql());
                            self.status = "Exported SQLite script".into();
                        }
                        ui.close();
                    }
                    if ui.button("Export Table CSV...").clicked() {
                        if let (Some(tname), Some(p)) = (
                            self.active_table.clone(),
                            pick_save_file("CSV", &["csv"], "table.csv"),
                        ) {
                            if let Some(table) = self.db.get_table(&tname) {
                                let _ = std::fs::write(&p, table.to_csv());
                                self.status = "Exported CSV".into();
                            }
                        }
                        ui.close();
                    }
                    if ui.button("Export Paginated Report PDF...").clicked() {
                        if let (Some(tname), Some(p)) = (
                            self.active_table.clone(),
                            pick_save_file("PDF", &["pdf"], "report.pdf"),
                        ) {
                            if let Some(table) = self.db.get_table(&tname) {
                                let mut doc = PdfDocument::new(&format!("Report: {tname}"));
                                let headers: Vec<String> =
                                    table.columns.iter().map(|c| c.name.clone()).collect();
                                let rows: Vec<Vec<String>> = table
                                    .rows
                                    .iter()
                                    .map(|r| r.iter().map(|v| v.as_display()).collect())
                                    .collect();
                                let cols = headers.len().max(1);
                                doc.add_paginated_table(
                                    &format!("Database Report: {tname}"),
                                    &vec![696.0 / cols as f32; cols],
                                    &headers,
                                    &rows,
                                    792.0,
                                    612.0,
                                    9.0,
                                );
                                let _ = doc.save(&p);
                                self.status = "Exported paginated PDF".into();
                            }
                        }
                        ui.close();
                    }
                });
                ui.selectable_value(&mut self.tab, 0, "Table Data");
                ui.selectable_value(&mut self.tab, 1, "SQL Query");
                ui.selectable_value(&mut self.tab, 2, "Relationships");
                if self.db.in_transaction() {
                    ui.colored_label(egui::Color32::from_rgb(217, 119, 6), "TX ACTIVE");
                    if ui.small_button("Commit").clicked() {
                        let _ = self.db.commit();
                    }
                    if ui.small_button("Rollback").clicked() {
                        let _ = self.db.rollback();
                    }
                } else if ui.small_button("Begin TX").clicked() {
                    let _ = self.db.begin_transaction();
                }
            });
        });

        egui::Panel::bottom("base_bottom").show_inside(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} table(s) | {} relationship(s)",
                    self.db.tables.len(),
                    self.db.relationships.len()
                ),
            );
        });

        egui::Panel::left("base_nav")
            .default_width(200.0)
            .show_inside(ui, |ui| {
                ui.heading("Tables");
                for name in self.db.unique_table_names() {
                    let selected = self.active_table.as_deref() == Some(name.as_str());
                    let count = self.db.get_table(&name).map(|t| t.rows.len()).unwrap_or(0);
                    if ui
                        .selectable_label(selected, format!("{name} ({count})"))
                        .clicked()
                    {
                        self.active_table = Some(name.clone());
                        self.sql_input = format!("SELECT * FROM {name}");
                    }
                }
                ui.separator();
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_table_name)
                        .hint_text("New table name"),
                );
                if ui.button("+ Create Table").clicked() && !self.new_table_name.trim().is_empty() {
                    let n = std::mem::take(&mut self.new_table_name).trim().to_string();
                    let _ = self.db.create_table(Table {
                        name: n.clone(),
                        columns: vec![
                            ColumnDef {
                                name: "id".into(),
                                col_type: ColumnType::Integer,
                                primary_key: true,
                                not_null: true,
                                unique: true,
                                default_value: None,
                                foreign_key: None,
                                validation_rule: None,
                            },
                            ColumnDef {
                                name: "name".into(),
                                col_type: ColumnType::Text,
                                primary_key: false,
                                not_null: false,
                                unique: false,
                                default_value: None,
                                foreign_key: None,
                                validation_rule: None,
                            },
                        ],
                        rows: Vec::new(),
                        indexes: vec!["id".into()],
                    });
                    self.active_table = Some(n);
                    self.dirty = true;
                }
            });

        egui::CentralPanel::default().show_inside(ui, |ui| {
            match self.tab {
                0 => {
                    if let Some(tname) = self.active_table.clone() {
                        if let Some(table) = self.db.get_table(&tname).cloned() {
                            ui.heading(format!("Table: {tname}"));
                            if ui.button("+ Insert Sample Row").clicked() {
                                let next_id = table.rows.len() as i64 + 100;
                                let vals = table.columns.iter().map(|c| match c.col_type {
                                    ColumnType::Integer => Value::Integer(next_id),
                                    ColumnType::Real => Value::Real(0.0),
                                    ColumnType::Boolean => Value::Boolean(false),
                                    _ => Value::Text("New record".into()),
                                }).collect();
                                if let Err(e) = self.db.insert_row(&tname, vals) {
                                    self.status = format!("Insert error: {e}");
                                } else {
                                    self.dirty = true;
                                    self.status = format!("Inserted row into {tname}");
                                }
                            }
                            ui.separator();
                            egui::ScrollArea::both().show(ui, |ui| {
                                egui::Grid::new("base_data_grid").striped(true).show(ui, |ui| {
                                    for c in &table.columns {
                                        let badge = if c.primary_key { " [PK]" } else if c.foreign_key.is_some() { " [FK]" } else { "" };
                                        ui.strong(format!("{}{badge}", c.name));
                                    }
                                    ui.end_row();
                                    for row in &table.rows {
                                        for v in row { ui.label(v.as_display()); }
                                        ui.end_row();
                                    }
                                });
                            });
                        }
                    }
                }
                1 => {
                    ui.heading("SQL Query Editor");
                    ui.horizontal(|ui| {
                        if ui.small_button("JOIN Template").clicked() {
                            self.sql_input = "SELECT customers.name, orders.item, orders.total FROM customers INNER JOIN orders ON customers.id = orders.customer_id".into();
                        }
                        if ui.small_button("GROUP BY Template").clicked() {
                            self.sql_input = "SELECT customer_id, SUM(total), COUNT(*) FROM orders GROUP BY customer_id".into();
                        }
                        if ui.small_button("DISTINCT Template").clicked() {
                            self.sql_input = "SELECT DISTINCT city FROM customers".into();
                        }
                    });
                    ui.add(egui::TextEdit::multiline(&mut self.sql_input).desired_rows(4).desired_width(f32::INFINITY).code_editor());
                    if ui.button("Run SQL").clicked() { self.run_sql(); }
                    ui.separator();
                    if let Some(res) = &self.query_result {
                        ui.small(&res.message);
                        egui::ScrollArea::both().show(ui, |ui| {
                            egui::Grid::new("sql_res_grid").striped(true).show(ui, |ui| {
                                for col in &res.columns { ui.strong(col); }
                                if !res.columns.is_empty() { ui.end_row(); }
                                for row in &res.rows {
                                    for v in row { ui.label(v.as_display()); }
                                    ui.end_row();
                                }
                            });
                        });
                    }
                }
                _ => {
                    ui.heading("Foreign Key Relationships");
                    for rel in &self.db.relationships {
                        ui.label(format!("{}.{}  ->  {}.{}", rel.from_table, rel.from_column, rel.to_table, rel.to_column));
                    }
                }
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Base — Offline Relational Database",
        [1120.0, 720.0],
        |cc| Box::new(BaseApp::new(cc)),
    )
}
