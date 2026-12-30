//! Vellum Base — Ultra-lightweight, fully offline Relational Database app.

use eframe::egui;
use std::path::PathBuf;
use vellum_core::{ColorRgba, SuitePreferences};
use vellum_pdf::{PdfDocument, PdfFont, PdfPage};
use vellum_storage::rdb::{ColumnDef, ColumnType, Database, QueryResult, Table, Value};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_status_bar, pick_open_file, pick_save_file,
    run_vellum_app,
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
    tab: u8, // 0=Data, 1=SQL, 2=Schema/Relationships, 3=Report
}

impl BaseApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        let accent = ColorRgba::rgb(190, 24, 93);
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, accent);

        let mut db = Database::new("StarterDB");
        let _ = db.execute_sql(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, city TEXT)",
        );
        let _ = db.execute_sql("CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), item TEXT, total REAL)");
        let _ = db.execute_sql("INSERT INTO customers VALUES (1, 'Asha Rao', 'Bengaluru')");
        let _ = db.execute_sql("INSERT INTO customers VALUES (2, 'Marcus Chen', 'Austin')");
        let _ = db.execute_sql("INSERT INTO orders VALUES (101, 1, 'Annual License', 0.0)");
        let _ = db.execute_sql("INSERT INTO orders VALUES (102, 2, 'Support Pack', 249.5)");

        Self {
            db,
            path: None,
            dirty: false,
            status: "Ready (offline SQL engine)".into(),
            prefs,
            active_table: Some("customers".into()),
            sql_input: "SELECT * FROM customers ORDER BY id".into(),
            query_result: None,
            new_table_name: String::new(),
            tab: 0,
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
                    if ui.button("Export SQLite .sql...").clicked() {
                        if let Some(p) = pick_save_file("SQL Script", &["sql"], "export.sql") {
                            let _ = std::fs::write(&p, self.db.export_sqlite_sql());
                            self.status = format!("Exported SQLite script {}", p.display());
                        }
                        ui.close();
                    }
                    if ui.button("Export Table Report PDF...").clicked() {
                        if let (Some(tname), Some(p)) = (
                            self.active_table.clone(),
                            pick_save_file("PDF", &["pdf"], "report.pdf"),
                        ) {
                            if let Some(table) = self.db.get_table(&tname) {
                                let mut doc = PdfDocument::new(&format!("Report: {tname}"));
                                let mut page = PdfPage::new(792.0, 612.0);
                                page.draw_text(
                                    &format!("Database Report: {tname}"),
                                    48.0,
                                    40.0,
                                    PdfFont::HelveticaBold,
                                    16.0,
                                    accent,
                                );
                                let mut rows = vec![
                                    table
                                        .columns
                                        .iter()
                                        .map(|c| c.name.clone())
                                        .collect::<Vec<_>>(),
                                ];
                                for r in &table.rows {
                                    rows.push(r.iter().map(|v| v.as_display()).collect());
                                }
                                let cols = table.columns.len().max(1);
                                page.draw_table(
                                    48.0,
                                    74.0,
                                    &vec![696.0 / cols as f32; cols],
                                    &rows,
                                    true,
                                    9.0,
                                );
                                doc.add_page(page);
                                let _ = doc.save(&p);
                                self.status = format!("Exported PDF {}", p.display());
                            }
                        }
                        ui.close();
                    }
                });
                ui.selectable_value(&mut self.tab, 0, "Table Data");
                ui.selectable_value(&mut self.tab, 1, "SQL Query");
                ui.selectable_value(&mut self.tab, 2, "Relationships");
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

        egui::CentralPanel::default().show_inside(ui, |ui| match self.tab {
            0 => {
                if let Some(tname) = self.active_table.clone() {
                    if let Some(table) = self.db.get_table(&tname).cloned() {
                        ui.heading(format!("Table: {tname}"));
                        if ui.button("+ Insert Sample Row").clicked() {
                            let next_id = table.rows.len() as i64 + 1;
                            let vals = table
                                .columns
                                .iter()
                                .map(|c| match c.col_type {
                                    ColumnType::Integer => Value::Integer(next_id),
                                    ColumnType::Real => Value::Real(0.0),
                                    ColumnType::Boolean => Value::Boolean(false),
                                    _ => Value::Text("New record".into()),
                                })
                                .collect();
                            if let Err(e) = self.db.insert_row(&tname, vals) {
                                self.status = format!("Insert error: {e}");
                            } else {
                                self.dirty = true;
                                self.status = format!("Inserted row into {tname}");
                            }
                        }
                        ui.separator();
                        egui::ScrollArea::both().show(ui, |ui| {
                            egui::Grid::new("base_data_grid")
                                .striped(true)
                                .show(ui, |ui| {
                                    for c in &table.columns {
                                        let badge = if c.primary_key {
                                            " [PK]"
                                        } else if c.foreign_key.is_some() {
                                            " [FK]"
                                        } else {
                                            ""
                                        };
                                        ui.strong(format!("{}{badge}", c.name));
                                    }
                                    ui.end_row();
                                    for row in &table.rows {
                                        for v in row {
                                            ui.label(v.as_display());
                                        }
                                        ui.end_row();
                                    }
                                });
                        });
                    }
                }
            }
            1 => {
                ui.heading("SQL Query Editor");
                ui.add(
                    egui::TextEdit::multiline(&mut self.sql_input)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .code_editor(),
                );
                if ui.button("Run SQL").clicked() {
                    self.run_sql();
                }
                ui.separator();
                if let Some(res) = &self.query_result {
                    ui.small(&res.message);
                    egui::ScrollArea::both().show(ui, |ui| {
                        egui::Grid::new("sql_res_grid")
                            .striped(true)
                            .show(ui, |ui| {
                                for col in &res.columns {
                                    ui.strong(col);
                                }
                                if !res.columns.is_empty() {
                                    ui.end_row();
                                }
                                for row in &res.rows {
                                    for v in row {
                                        ui.label(v.as_display());
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                }
            }
            _ => {
                ui.heading("Foreign Key Relationships");
                if self.db.relationships.is_empty() {
                    ui.label("No foreign key relationships defined.");
                } else {
                    for rel in &self.db.relationships {
                        ui.label(format!(
                            "{}.{}  ->  {}.{}",
                            rel.from_table, rel.from_column, rel.to_table, rel.to_column
                        ));
                    }
                }
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Base — Offline Relational Database",
        [1100.0, 700.0],
        |cc| Box::new(BaseApp::new(cc)),
    )
}
