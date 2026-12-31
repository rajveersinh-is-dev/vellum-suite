//! Vellum Base — Offline Relational Database with JOIN, GROUP BY, DISTINCT,
//! ALTER TABLE, transactions (BEGIN/COMMIT/ROLLBACK), SQLite .sql script
//! import/export, CSV import/export, pagination, inline row editing, schema
//! browser, parameterized queries, undo/redo, cross-app clipboard, and
//! paginated PDF reports.

mod base_ops;

use eframe::egui;
use std::path::PathBuf;
use vellum_core::interchange::{InterchangeEnvelope, TablePayload, VellumPayload};
use vellum_core::{ColorRgba, HistoryStack, SuitePreferences};
use vellum_storage::rdb::{ColumnDef, ColumnType, Database, QueryResult, Table, Value};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_command_palette, draw_toast_or_status,
    pick_open_file, pick_save_file, run_vellum_app,
};

const ROWS_PER_PAGE: usize = 50;
const COLUMN_TYPES: &[(&str, ColumnType)] = &[
    ("INTEGER", ColumnType::Integer),
    ("REAL", ColumnType::Real),
    ("TEXT", ColumnType::Text),
    ("BOOLEAN", ColumnType::Boolean),
    ("DATE", ColumnType::Date),
    ("BLOB", ColumnType::Blob),
];

/// Returns `true` when `sql` can mutate database contents or commit/rollback state.
/// Ignores leading SQL comments (`--` and `/* ... */`) and trailing semicolons.
fn is_mutating_sql(sql: &str) -> bool {
    let mut s = sql.trim();
    loop {
        if let Some(rest) = s.strip_prefix("--") {
            s = rest.split_once('\n').map_or("", |(_, tail)| tail).trim();
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map_or("", |(_, tail)| tail).trim();
        } else {
            break;
        }
    }
    let first = s
        .split(|c: char| c.is_whitespace() || c == ';')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(
        first.as_str(),
        "INSERT" | "UPDATE" | "DELETE" | "CREATE" | "ALTER" | "DROP" | "COMMIT" | "END"
    )
}

/// Counts `?` placeholders outside single- and double-quoted SQL literals.
fn count_sql_placeholders(sql: &str) -> usize {
    let mut count = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                } else {
                    in_single = false;
                }
            }
        } else if in_double {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                } else {
                    in_double = false;
                }
            }
        } else {
            match c {
                '\'' => in_single = true,
                '"' => in_double = true,
                '?' => count += 1,
                _ => {}
            }
        }
    }
    count
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Builds a collision-free sample row for `table_name`:
/// - Computes `max_existing_pk + 1` (starting at `1`) for integer PK columns.
/// - Picks an existing non-null value from the referenced parent table for FK columns.
fn build_sample_row(db: &Database, table_name: &str) -> std::result::Result<Vec<Value>, String> {
    let table = db
        .get_table(table_name)
        .ok_or_else(|| format!("Table '{table_name}' not found"))?;
    let mut max_int_id = 0i64;
    if let Some(pk_idx) = table.pk_index() {
        for row in &table.rows {
            if let Some(Value::Integer(v)) = row.get(pk_idx) {
                max_int_id = max_int_id.max(*v);
            }
        }
    }
    let next_id = max_int_id + 1;

    let mut vals = Vec::with_capacity(table.columns.len());
    for (ci, col) in table.columns.iter().enumerate() {
        if let Some(fk) = &col.foreign_key {
            let parent = db
                .get_table(&fk.table)
                .ok_or_else(|| format!("FK parent table '{}' not found", fk.table))?;
            let parent_col = parent.column_index(&fk.column).ok_or_else(|| {
                format!("FK parent column '{}.{}' not found", fk.table, fk.column)
            })?;
            let found = parent
                .rows
                .iter()
                .filter_map(|r| r.get(parent_col))
                .find(|v| !matches!(v, Value::Null))
                .cloned();
            if let Some(v) = found {
                vals.push(v);
                continue;
            }
            if col.not_null {
                return Err(format!(
                    "Cannot insert sample row: parent table '{}.{}' has no rows",
                    fk.table, fk.column
                ));
            }
            vals.push(Value::Null);
            continue;
        }
        let val = match col.col_type {
            ColumnType::Integer => {
                if col.primary_key || col.unique {
                    let mut candidate = next_id;
                    while table
                        .rows
                        .iter()
                        .any(|r| r.get(ci) == Some(&Value::Integer(candidate)))
                    {
                        candidate += 1;
                    }
                    Value::Integer(candidate)
                } else {
                    Value::Integer(0)
                }
            }
            ColumnType::Real => Value::Real(0.0),
            ColumnType::Boolean => Value::Boolean(false),
            ColumnType::Date => Value::Text("2026-01-01".into()),
            _ => {
                if col.primary_key || col.unique {
                    Value::Text(format!("record_{next_id}"))
                } else {
                    Value::Text("New record".into())
                }
            }
        };
        vals.push(val);
    }
    Ok(vals)
}

enum TableAction {
    InsertSample,
    InsertCustom,
    FillSampleIntoForm,
    CopyTableClipboard,
    DeleteRow { row_idx: usize },
    BeginEdit { row_idx: usize },
    SaveEdit,
    CancelEdit,
    AddColumn,
}

struct EditingRow {
    row_idx: usize,
    pk_col: Option<String>,
    pk_val: Option<Value>,
    original: Vec<Value>,
    fields: Vec<String>,
}

struct BaseApp {
    db: Database,
    history: HistoryStack<Database>,
    path: Option<PathBuf>,
    dirty: bool,
    status: String,
    status_is_error: bool,
    prefs: SuitePreferences,
    active_table: Option<String>,
    sql_input: String,
    sql_params: Vec<String>,
    query_result: Option<QueryResult>,
    new_table_name: String,
    table_filter: String,
    table_page: usize,
    add_row_open: bool,
    add_row_fields: Vec<String>,
    show_schema: bool,
    new_col_name: String,
    new_col_type_idx: usize,
    new_col_default: String,
    editing_row: Option<EditingRow>,
    tab: u8,
    palette_open: bool,
    palette_query: String,
    // Visual Query Builder state
    show_query_builder: bool,
    qb_table: String,
    qb_join_enabled: bool,
    qb_join_kind: base_ops::JoinKind,
    qb_join_table: String,
    qb_join_left: String,
    qb_join_right: String,
    qb_filter_enabled: bool,
    qb_filter_col: String,
    qb_filter_op: base_ops::FilterOp,
    qb_filter_val: String,
    qb_order_col: String,
    qb_order_dir: base_ops::SortDir,
    qb_limit: String,
    qb_offset: String,
}

impl BaseApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        let accent = ColorRgba::rgb(190, 24, 93);
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, accent);

        let mut db = Database::new("StarterDB");
        let (status, status_is_error) = match db.execute_script(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, city TEXT);\n\
             CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), item TEXT, total REAL);\n\
             INSERT INTO customers VALUES (1, 'Asha Rao', 'Bengaluru');\n\
             INSERT INTO customers VALUES (2, 'Marcus Chen', 'Austin');\n\
             INSERT INTO orders VALUES (101, 1, 'Annual License', 0.0);\n\
             INSERT INTO orders VALUES (102, 2, 'Support Pack', 249.5);\n\
             INSERT INTO orders VALUES (103, 1, 'Training', 150.0);\n",
        ) {
            Ok(_) => (
                "Ready (offline SQL engine with JOIN/GROUP BY/Transactions)".into(),
                false,
            ),
            Err(e) => (format!("Starter database seed failed: {e}"), true),
        };

        Self {
            db,
            history: HistoryStack::new(40),
            path: None,
            dirty: false,
            status,
            status_is_error,
            prefs,
            active_table: Some("customers".into()),
            sql_input: "SELECT customers.name, orders.item, orders.total FROM customers INNER JOIN orders ON customers.id = orders.customer_id ORDER BY orders.total DESC".into(),
            sql_params: Vec::new(),
            query_result: None,
            new_table_name: String::new(),
            table_filter: String::new(),
            table_page: 0,
            add_row_open: false,
            add_row_fields: Vec::new(),
            show_schema: true,
            new_col_name: String::new(),
            new_col_type_idx: 2, // TEXT
            new_col_default: String::new(),
            editing_row: None,
            tab: 0,
            palette_open: false,
            palette_query: String::new(),
            show_query_builder: true,
            qb_table: "customers".into(),
            qb_join_enabled: false,
            qb_join_kind: base_ops::JoinKind::Inner,
            qb_join_table: "orders".into(),
            qb_join_left: "customers.id".into(),
            qb_join_right: "orders.customer_id".into(),
            qb_filter_enabled: false,
            qb_filter_col: String::new(),
            qb_filter_op: base_ops::FilterOp::Eq,
            qb_filter_val: String::new(),
            qb_order_col: String::new(),
            qb_order_dir: base_ops::SortDir::Asc,
            qb_limit: String::new(),
            qb_offset: String::new(),
        }
    }

    fn build_query_builder_state(&self) -> base_ops::QueryBuilderState {
        let mut qb = base_ops::QueryBuilderState::new(self.qb_table.trim());
        if self.qb_join_enabled
            && !self.qb_join_table.trim().is_empty()
            && !self.qb_join_left.trim().is_empty()
            && !self.qb_join_right.trim().is_empty()
        {
            qb.join = Some(base_ops::JoinSpec {
                join_kind: self.qb_join_kind,
                table: self.qb_join_table.trim().to_string(),
                left_col: self.qb_join_left.trim().to_string(),
                right_col: self.qb_join_right.trim().to_string(),
            });
        }
        if self.qb_filter_enabled && !self.qb_filter_col.trim().is_empty() {
            qb.filters.push(base_ops::QueryFilter {
                column: self.qb_filter_col.trim().to_string(),
                op: self.qb_filter_op,
                value: self.qb_filter_val.clone(),
            });
        }
        if !self.qb_order_col.trim().is_empty() {
            qb.order_by.push(base_ops::OrderBySpec {
                column: self.qb_order_col.trim().to_string(),
                dir: self.qb_order_dir,
            });
        }
        qb.limit = self.qb_limit.trim().parse::<usize>().ok();
        qb.offset = self.qb_offset.trim().parse::<usize>().ok();
        qb
    }

    fn set_ok(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_is_error = false;
    }

    fn set_err(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_is_error = true;
    }

    fn sync_active_table(&mut self) {
        let valid = self
            .active_table
            .as_deref()
            .is_some_and(|n| self.db.get_table(n).is_some());
        if !valid {
            self.active_table = self.db.unique_table_names().into_iter().next();
            self.table_page = 0;
            self.editing_row = None;
            self.add_row_fields.clear();
        }
    }

    fn select_table(&mut self, name: String) {
        self.active_table = Some(name.clone());
        self.sql_input = format!("SELECT * FROM {}", quote_ident(&name));
        self.table_page = 0;
        self.editing_row = None;
        self.add_row_fields.clear();
    }

    fn open_db(&mut self) {
        let Some(p) = pick_open_file("Vellum Database", &["vdb", "json"]) else {
            return;
        };
        match read_json::<Database>(&p) {
            Ok(db) => {
                self.db = db;
                self.path = Some(p.clone());
                self.dirty = false;
                self.active_table = self.db.unique_table_names().into_iter().next();
                self.query_result = None;
                self.editing_row = None;
                self.add_row_fields.clear();
                self.table_filter.clear();
                self.table_page = 0;
                self.history.clear();
                self.history.mark_saved();
                self.set_ok(format!("Opened {}", p.display()));
            }
            Err(e) => self.set_err(format!("Open failed: {e}")),
        }
    }

    fn save_db(&mut self) {
        let target = self
            .path
            .clone()
            .or_else(|| pick_save_file("Vellum Database", &["vdb"], "database.vdb"));
        let Some(p) = target else {
            return;
        };
        match atomic_write_json(&p, &self.db, self.prefs.max_backups) {
            Ok(()) => {
                self.path = Some(p.clone());
                self.dirty = false;
                self.history.mark_saved();
                self.set_ok(format!("Saved {}", p.display()));
            }
            Err(e) => self.set_err(format!("Save failed: {e}")),
        }
    }

    fn import_sql(&mut self) {
        let Some(p) = pick_open_file("SQL Script", &["sql"]) else {
            return;
        };
        let script = match std::fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) => {
                self.set_err(format!("Read failed: {e}"));
                return;
            }
        };
        let prev = self.db.clone();
        match self.db.execute_script(&script) {
            Ok(n) => {
                self.history.push(prev);
                self.dirty = true;
                self.query_result = None;
                self.editing_row = None;
                self.sync_active_table();
                self.set_ok(format!(
                    "Imported {n} SQL statement(s) from {}",
                    p.display()
                ));
            }
            Err(e) => self.set_err(format!("Import error: {e}")),
        }
    }

    fn export_sql(&mut self) {
        let Some(p) = pick_save_file("SQL Script", &["sql"], "export.sql") else {
            return;
        };
        match std::fs::write(&p, self.db.export_sqlite_sql()) {
            Ok(()) => self.set_ok(format!("Exported SQL dump to {}", p.display())),
            Err(e) => self.set_err(format!("Export failed: {e}")),
        }
    }

    fn import_csv(&mut self) {
        let Some(tname) = self.active_table.clone() else {
            self.set_err("Select a target table first before importing CSV");
            return;
        };
        let Some(p) = pick_open_file("CSV", &["csv", "txt"]) else {
            return;
        };
        let text = match std::fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) => {
                self.set_err(format!("Read CSV failed: {e}"));
                return;
            }
        };
        let prev = self.db.clone();
        let res = match self.db.get_table_mut(&tname) {
            Some(table) => table.import_csv(&text),
            None => {
                self.set_err(format!("Table '{tname}' not found"));
                return;
            }
        };
        match res {
            Ok(count) => {
                self.history.push(prev);
                self.dirty = true;
                self.editing_row = None;
                self.set_ok(format!("Imported {count} row(s) into '{tname}'"));
            }
            Err(e) => self.set_err(format!("CSV import error: {e}")),
        }
    }

    fn export_csv(&mut self) {
        let Some(tname) = self.active_table.clone() else {
            self.set_err("Select a table to export");
            return;
        };
        let Some(p) = pick_save_file("CSV", &["csv"], &format!("{tname}.csv")) else {
            return;
        };
        let Some(table) = self.db.get_table(&tname) else {
            self.set_err(format!("Table '{tname}' not found"));
            return;
        };
        match std::fs::write(&p, table.to_csv()) {
            Ok(()) => self.set_ok(format!("Exported CSV to {}", p.display())),
            Err(e) => self.set_err(format!("CSV export failed: {e}")),
        }
    }

    fn export_pdf(&mut self) {
        let Some(tname) = self.active_table.clone() else {
            self.set_err("Select a table to export");
            return;
        };
        let Some(p) = pick_save_file("PDF", &["pdf"], &format!("{tname}_report.pdf")) else {
            return;
        };
        let report = base_ops::SavedReportDef {
            name: format!("{tname}_report"),
            table_name: tname.clone(),
            title: format!("Database Report: {tname}"),
            subtitle: Some(self.db.name.clone()),
            columns: Vec::new(),
            group_by: None,
            aggregate_col: None,
            landscape: true,
        };
        match base_ops::render_report_pdf(&self.db, &report)
            .and_then(|bytes| std::fs::write(&p, bytes).map_err(Into::into))
        {
            Ok(()) => self.set_ok(format!("Exported PDF report to {}", p.display())),
            Err(e) => self.set_err(format!("PDF export failed: {e}")),
        }
    }

    fn export_json(&mut self) {
        let Some(tname) = self.active_table.clone() else {
            self.set_err("Select a table to export");
            return;
        };
        let Some(p) = pick_save_file("JSON Table", &["json"], &format!("{tname}.json")) else {
            return;
        };
        match base_ops::export_table_json(&self.db, &tname)
            .and_then(|json| std::fs::write(&p, json).map_err(Into::into))
        {
            Ok(()) => self.set_ok(format!("Exported table JSON to {}", p.display())),
            Err(e) => self.set_err(format!("JSON export failed: {e}")),
        }
    }

    fn import_json(&mut self) {
        let Some(p) = pick_open_file("JSON Table", &["json"]) else {
            return;
        };
        let text = match std::fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) => {
                self.set_err(format!("Read JSON failed: {e}"));
                return;
            }
        };
        let prev = self.db.clone();
        match base_ops::import_table_json(&mut self.db, &text) {
            Ok(count) => {
                self.history.push(prev);
                self.dirty = true;
                self.editing_row = None;
                self.sync_active_table();
                self.set_ok(format!("Imported {count} row(s) from {}", p.display()));
            }
            Err(e) => self.set_err(format!("JSON import error: {e}")),
        }
    }

    fn run_sql(&mut self, use_params: bool) {
        let sql = self.sql_input.clone();
        let mutating = is_mutating_sql(&sql);
        let prev = mutating.then(|| self.db.clone());
        let res = if use_params {
            let parsed_params: Vec<Value> = self
                .sql_params
                .iter()
                .map(|raw| parse_param_value(raw))
                .collect();
            self.db.execute_sql_params(&sql, &parsed_params)
        } else {
            self.db.execute_sql(&sql)
        };
        match res {
            Ok(res) => {
                if mutating {
                    if let Some(snap) = prev {
                        self.history.push(snap);
                    }
                    self.dirty = true;
                    self.editing_row = None;
                    self.sync_active_table();
                }
                let msg = res.message.clone();
                self.query_result = Some(res);
                self.set_ok(msg);
            }
            Err(e) => {
                self.query_result = None;
                self.set_err(format!("SQL error: {e}"));
            }
        }
    }

    fn undo(&mut self) {
        let current = self.db.clone();
        if let Some(prev) = self.history.undo(current) {
            self.db = prev;
            self.dirty = self.history.is_dirty_since_save();
            self.editing_row = None;
            self.query_result = None;
            self.sync_active_table();
            self.set_ok("Undid last change");
        } else {
            self.set_ok("Nothing to undo");
        }
    }

    fn redo(&mut self) {
        let current = self.db.clone();
        if let Some(next) = self.history.redo(current) {
            self.db = next;
            self.dirty = self.history.is_dirty_since_save();
            self.editing_row = None;
            self.query_result = None;
            self.sync_active_table();
            self.set_ok("Redid change");
        } else {
            self.set_ok("Nothing to redo");
        }
    }

    fn begin_tx(&mut self) {
        match self.db.begin_transaction() {
            Ok(()) => self.set_ok("Transaction started"),
            Err(e) => self.set_err(format!("Begin TX failed: {e}")),
        }
    }

    fn commit_tx(&mut self) {
        match self.db.commit() {
            Ok(()) => {
                self.dirty = true;
                self.set_ok("Transaction committed");
            }
            Err(e) => self.set_err(format!("Commit failed: {e}")),
        }
    }

    fn rollback_tx(&mut self) {
        match self.db.rollback() {
            Ok(()) => {
                self.editing_row = None;
                self.query_result = None;
                self.sync_active_table();
                self.set_ok("Transaction rolled back");
            }
            Err(e) => self.set_err(format!("Rollback failed: {e}")),
        }
    }

    fn copy_query_result_to_clipboard(&mut self) {
        let Some(res) = &self.query_result else {
            self.set_err("Run a query first before copying results");
            return;
        };
        let rows: Vec<Vec<String>> = res
            .rows
            .iter()
            .map(|r| r.iter().map(|v| v.as_display()).collect())
            .collect();
        let env = InterchangeEnvelope::new(
            "base",
            VellumPayload::Table(TablePayload {
                title: format!("{} Query Result", self.db.name),
                headers: res.columns.clone(),
                rows,
            }),
        );
        match env.publish_local() {
            Ok(_) => self.set_ok(format!(
                "Copied {} row(s) to Vellum Clipboard",
                res.rows.len()
            )),
            Err(e) => self.set_err(format!("Clipboard publish failed: {e}")),
        }
    }

    fn copy_active_table_to_clipboard(&mut self, tname: &str) {
        let Some(table) = self.db.get_table(tname) else {
            self.set_err(format!("Table '{tname}' not found"));
            return;
        };
        let headers: Vec<String> = table.columns.iter().map(|c| c.name.clone()).collect();
        let rows: Vec<Vec<String>> = table
            .rows
            .iter()
            .map(|r| r.iter().map(|v| v.as_display()).collect())
            .collect();
        let row_count = rows.len();
        let env = InterchangeEnvelope::new(
            "base",
            VellumPayload::Table(TablePayload {
                title: tname.to_string(),
                headers,
                rows,
            }),
        );
        match env.publish_local() {
            Ok(_) => self.set_ok(format!(
                "Copied '{tname}' ({row_count} row(s)) to Vellum Clipboard"
            )),
            Err(e) => self.set_err(format!("Clipboard publish failed: {e}")),
        }
    }

    fn apply_table_action(&mut self, tname: &str, action: TableAction) {
        match action {
            TableAction::InsertSample => match build_sample_row(&self.db, tname) {
                Ok(vals) => {
                    let prev = self.db.clone();
                    match self.db.insert_row(tname, vals) {
                        Ok(()) => {
                            self.history.push(prev);
                            self.dirty = true;
                            self.set_ok(format!("Inserted sample row into '{tname}'"));
                        }
                        Err(e) => self.set_err(format!("Insert error: {e}")),
                    }
                }
                Err(e) => self.set_err(e),
            },
            TableAction::FillSampleIntoForm => match build_sample_row(&self.db, tname) {
                Ok(vals) => {
                    self.add_row_fields = vals.iter().map(|v| v.as_display()).collect();
                    self.add_row_open = true;
                    self.set_ok("Populated form with valid sample values");
                }
                Err(e) => self.set_err(e),
            },
            TableAction::InsertCustom => {
                let Some(table) = self.db.get_table(tname) else {
                    self.set_err(format!("Table '{tname}' not found"));
                    return;
                };
                let vals: Vec<Value> = table
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        let raw = self.add_row_fields.get(i).map(String::as_str).unwrap_or("");
                        if raw.trim().is_empty() {
                            if let Some(def) = &c.default_value {
                                Value::parse_for_type(def.trim_matches('\''), &c.col_type)
                            } else {
                                Value::Null
                            }
                        } else {
                            Value::parse_for_type(raw, &c.col_type)
                        }
                    })
                    .collect();
                let prev = self.db.clone();
                match self.db.insert_row(tname, vals) {
                    Ok(()) => {
                        self.history.push(prev);
                        self.dirty = true;
                        self.add_row_fields.clear();
                        self.set_ok(format!("Inserted row into '{tname}'"));
                    }
                    Err(e) => self.set_err(format!("Insert error: {e}")),
                }
            }
            TableAction::CopyTableClipboard => self.copy_active_table_to_clipboard(tname),
            TableAction::DeleteRow { row_idx } => {
                let delete_info = self.db.get_table(tname).and_then(|table| {
                    let row = table.rows.get(row_idx)?;
                    let pk_info = table.pk_index().and_then(|pi| {
                        Some((table.columns[pi].name.clone(), row.get(pi)?.clone()))
                    });
                    Some((pk_info, table.columns.len()))
                });
                let Some((pk_info, _)) = delete_info else {
                    self.set_err("Row no longer exists");
                    return;
                };
                let prev = self.db.clone();
                let res = if let Some((pk_col, pk_val)) = pk_info
                    && !matches!(pk_val, Value::Null)
                {
                    let sql = format!(
                        "DELETE FROM {} WHERE {} = ?",
                        quote_ident(tname),
                        quote_ident(&pk_col)
                    );
                    self.db
                        .execute_sql_params(&sql, &[pk_val])
                        .map(|r| r.message)
                } else if let Some(table_mut) = self.db.get_table_mut(tname) {
                    if row_idx < table_mut.rows.len() {
                        table_mut.rows.remove(row_idx);
                        Ok("Deleted 1 row".into())
                    } else {
                        Ok("No row deleted".into())
                    }
                } else {
                    return;
                };
                match res {
                    Ok(msg) => {
                        self.history.push(prev);
                        self.dirty = true;
                        self.editing_row = None;
                        self.set_ok(msg);
                    }
                    Err(e) => self.set_err(format!("Delete failed: {e}")),
                }
            }
            TableAction::BeginEdit { row_idx } => {
                if let Some(table) = self.db.get_table(tname)
                    && let Some(row) = table.rows.get(row_idx)
                {
                    let pk_col = table.pk_index().map(|pi| table.columns[pi].name.clone());
                    let pk_val = table.pk_index().and_then(|pi| row.get(pi).cloned());
                    self.editing_row = Some(EditingRow {
                        row_idx,
                        pk_col,
                        pk_val,
                        original: row.clone(),
                        fields: row.iter().map(|v| v.as_display()).collect(),
                    });
                }
            }
            TableAction::SaveEdit => {
                let Some(edit) = self.editing_row.take() else {
                    return;
                };
                let Some(table) = self.db.get_table(tname) else {
                    self.set_err(format!("Table '{tname}' not found"));
                    return;
                };
                let col_meta: Vec<(String, ColumnType)> = table
                    .columns
                    .iter()
                    .map(|c| (c.name.clone(), c.col_type.clone()))
                    .collect();
                let new_vals: Vec<Value> = col_meta
                    .iter()
                    .enumerate()
                    .map(|(i, (_, ct))| {
                        let raw = edit.fields.get(i).map(String::as_str).unwrap_or("");
                        Value::parse_for_type(raw, ct)
                    })
                    .collect();
                let prev = self.db.clone();
                if let (Some(pk_col), Some(pk_val)) = (edit.pk_col.clone(), edit.pk_val.clone())
                    && !matches!(pk_val, Value::Null)
                {
                    let set_clauses: Vec<String> = col_meta
                        .iter()
                        .map(|(name, _)| format!("{} = ?", quote_ident(name)))
                        .collect();
                    let sql = format!(
                        "UPDATE {} SET {} WHERE {} = ?",
                        quote_ident(tname),
                        set_clauses.join(", "),
                        quote_ident(&pk_col)
                    );
                    let mut params = new_vals;
                    params.push(pk_val);
                    match self.db.execute_sql_params(&sql, &params) {
                        Ok(res) => {
                            self.history.push(prev);
                            self.dirty = true;
                            self.set_ok(res.message);
                        }
                        Err(e) => {
                            self.editing_row = Some(edit);
                            self.set_err(format!("Update failed: {e}"));
                        }
                    }
                } else {
                    // Fallback when table has no primary key: match exact previous row.
                    let conds: Vec<String> = col_meta
                        .iter()
                        .enumerate()
                        .map(|(i, (name, _))| {
                            if matches!(edit.original.get(i), Some(Value::Null) | None) {
                                format!("{} IS NULL", quote_ident(name))
                            } else {
                                format!("{} = ?", quote_ident(name))
                            }
                        })
                        .collect();
                    let sql = format!(
                        "UPDATE {} SET {} WHERE {}",
                        quote_ident(tname),
                        col_meta
                            .iter()
                            .map(|(name, _)| format!("{} = ?", quote_ident(name)))
                            .collect::<Vec<_>>()
                            .join(", "),
                        conds.join(" AND ")
                    );
                    let mut params = new_vals;
                    for ov in &edit.original {
                        if !matches!(ov, Value::Null) {
                            params.push(ov.clone());
                        }
                    }
                    match self.db.execute_sql_params(&sql, &params) {
                        Ok(res) => {
                            self.history.push(prev);
                            self.dirty = true;
                            self.set_ok(res.message);
                        }
                        Err(e) => {
                            self.editing_row = Some(edit);
                            self.set_err(format!("Update failed: {e}"));
                        }
                    }
                }
            }
            TableAction::CancelEdit => self.editing_row = None,
            TableAction::AddColumn => {
                let col_name = self.new_col_name.trim().to_string();
                if col_name.is_empty() {
                    self.set_err("Enter a column name");
                    return;
                }
                let type_name = COLUMN_TYPES
                    .get(self.new_col_type_idx)
                    .map(|(n, _)| *n)
                    .unwrap_or("TEXT");
                let def = self.new_col_default.trim();
                let sql = if def.is_empty() {
                    format!(
                        "ALTER TABLE {} ADD COLUMN {} {type_name}",
                        quote_ident(tname),
                        quote_ident(&col_name)
                    )
                } else {
                    format!(
                        "ALTER TABLE {} ADD COLUMN {} {type_name} DEFAULT {def}",
                        quote_ident(tname),
                        quote_ident(&col_name)
                    )
                };
                let prev = self.db.clone();
                match self.db.execute_sql(&sql) {
                    Ok(res) => {
                        self.history.push(prev);
                        self.dirty = true;
                        self.new_col_name.clear();
                        self.new_col_default.clear();
                        self.add_row_fields.clear();
                        self.set_ok(res.message);
                    }
                    Err(e) => self.set_err(format!("ALTER TABLE failed: {e}")),
                }
            }
        }
    }
}

fn parse_param_value(raw: &str) -> Value {
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("null") {
        Value::Null
    } else if let Ok(i) = t.parse::<i64>() {
        Value::Integer(i)
    } else if let Ok(f) = t.parse::<f64>()
        && f.is_finite()
    {
        Value::Real(f)
    } else if t.eq_ignore_ascii_case("true") {
        Value::Boolean(true)
    } else if t.eq_ignore_ascii_case("false") {
        Value::Boolean(false)
    } else {
        Value::Text(raw.to_string())
    }
}

impl eframe::App for BaseApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(190, 24, 93);
        let ctx = ui.ctx().clone();

        // Global keyboard shortcuts (when command palette is closed).
        if !self.palette_open {
            let (do_save, do_open, do_undo, do_redo, do_run) = ctx.input(|i| {
                (
                    i.modifiers.command && i.key_pressed(egui::Key::S),
                    i.modifiers.command && i.key_pressed(egui::Key::O),
                    i.modifiers.command && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                    i.modifiers.command
                        && (i.key_pressed(egui::Key::Y)
                            || (i.modifiers.shift && i.key_pressed(egui::Key::Z))),
                    i.modifiers.command && i.key_pressed(egui::Key::Enter),
                )
            });
            if do_save {
                self.save_db();
            } else if do_open {
                self.open_db();
            } else if do_undo {
                self.undo();
            } else if do_redo {
                self.redo();
            } else if do_run {
                self.tab = 1;
                let has_params = count_sql_placeholders(&self.sql_input) > 0;
                self.run_sql(has_params);
            }
        }

        let cmds = [
            ("Run SQL Query", "Ctrl+Enter"),
            ("Open .vdb Database", "Ctrl+O"),
            ("Save .vdb Database", "Ctrl+S"),
            ("Undo", "Ctrl+Z"),
            ("Redo", "Ctrl+Y"),
            ("Import SQLite .sql Script", ""),
            ("Export SQLite .sql Dump", ""),
            ("Import CSV into Active Table", ""),
            ("Import Table JSON", ""),
            ("Export Table JSON", ""),
            ("Export Paginated Report PDF", ""),
            ("Copy Query Result to Vellum Clipboard", ""),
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
                    let has_params = count_sql_placeholders(&self.sql_input) > 0;
                    self.run_sql(has_params);
                }
                1 => self.open_db(),
                2 => self.save_db(),
                3 => self.undo(),
                4 => self.redo(),
                5 => self.import_sql(),
                6 => self.export_sql(),
                7 => self.import_csv(),
                8 => self.import_json(),
                9 => self.export_json(),
                10 => self.export_pdf(),
                11 => self.copy_query_result_to_clipboard(),
                12 => self.begin_tx(),
                13 => self.commit_tx(),
                14 => self.rollback_tx(),
                _ => {}
            }
        }

        egui::Panel::top("base_top").show(ui, |ui| {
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
                    if ui.button("Open .vdb... (Ctrl+O)").clicked() {
                        self.open_db();
                        ui.close();
                    }
                    if ui.button("Save .vdb... (Ctrl+S)").clicked() {
                        self.save_db();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Import SQLite .sql...").clicked() {
                        self.import_sql();
                        ui.close();
                    }
                    if ui.button("Export SQLite .sql...").clicked() {
                        self.export_sql();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Import CSV into Active Table...").clicked() {
                        self.import_csv();
                        ui.close();
                    }
                    if ui.button("Export Table CSV...").clicked() {
                        self.export_csv();
                        ui.close();
                    }
                    if ui.button("Import Table JSON...").clicked() {
                        self.import_json();
                        ui.close();
                    }
                    if ui.button("Export Table JSON...").clicked() {
                        self.export_json();
                        ui.close();
                    }
                    if ui.button("Export Paginated Report PDF...").clicked() {
                        self.export_pdf();
                        ui.close();
                    }
                });
                ui.selectable_value(&mut self.tab, 0, "Table Data");
                ui.selectable_value(&mut self.tab, 1, "SQL Query");
                ui.selectable_value(&mut self.tab, 2, "Relationships");
                ui.separator();
                if ui
                    .add_enabled(self.history.can_undo(), egui::Button::new("Undo").small())
                    .on_hover_text("Undo (Ctrl+Z)")
                    .clicked()
                {
                    self.undo();
                }
                if ui
                    .add_enabled(self.history.can_redo(), egui::Button::new("Redo").small())
                    .on_hover_text("Redo (Ctrl+Y)")
                    .clicked()
                {
                    self.redo();
                }
                ui.separator();
                if self.db.in_transaction() {
                    ui.colored_label(egui::Color32::from_rgb(217, 119, 6), "TX ACTIVE");
                    if ui.small_button("Commit").clicked() {
                        self.commit_tx();
                    }
                    if ui.small_button("Rollback").clicked() {
                        self.rollback_tx();
                    }
                } else if ui.small_button("Begin TX").clicked() {
                    self.begin_tx();
                }
            });
        });

        egui::Panel::bottom("base_bottom").show(ui, |ui| {
            ui.horizontal(|ui| {
                draw_toast_or_status(ui, &self.status, self.status_is_error);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.small(format!(
                        "{} table(s) | {} relationship(s) | Ctrl+K commands",
                        self.db.tables.len(),
                        self.db.relationships.len()
                    ));
                });
            });
        });

        egui::Panel::left("base_nav")
            .default_size(205.0)
            .show(ui, |ui| {
                ui.heading("Tables");
                for name in self.db.unique_table_names() {
                    let selected = self.active_table.as_deref() == Some(name.as_str());
                    let count = self.db.get_table(&name).map(|t| t.rows.len()).unwrap_or(0);
                    if ui
                        .selectable_label(selected, format!("{name} ({count})"))
                        .clicked()
                    {
                        self.select_table(name);
                    }
                }
                ui.separator();
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_table_name)
                        .hint_text("New table name"),
                );
                if ui.button("+ Create Table").clicked() {
                    let n = self.new_table_name.trim().to_string();
                    if n.is_empty() {
                        self.set_err("Enter a table name");
                    } else {
                        let prev = self.db.clone();
                        match self.db.create_table(Table {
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
                        }) {
                            Ok(()) => {
                                self.history.push(prev);
                                self.new_table_name.clear();
                                self.active_table = Some(n.clone());
                                self.table_page = 0;
                                self.editing_row = None;
                                self.add_row_fields.clear();
                                self.dirty = true;
                                self.set_ok(format!("Created table '{n}'"));
                            }
                            Err(e) => self.set_err(format!("Create table failed: {e}")),
                        }
                    }
                }
            });

        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            0 => {
                let Some(tname) = self.active_table.clone() else {
                    ui.weak("Select or create a table from the left sidebar.");
                    return;
                };
                let mut action: Option<TableAction> = None;

                if let Some(table) = self.db.get_table(&tname) {
                    if self.add_row_fields.len() != table.columns.len() {
                        self.add_row_fields = vec![String::new(); table.columns.len()];
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.heading(format!("Table: {tname}"));
                        if ui.button("+ Insert Sample Row").clicked() {
                            action = Some(TableAction::InsertSample);
                        }
                        if ui
                            .selectable_label(self.add_row_open, "+ Add Row Form")
                            .clicked()
                        {
                            self.add_row_open = !self.add_row_open;
                        }
                        if ui
                            .selectable_label(self.show_schema, "Schema")
                            .clicked()
                        {
                            self.show_schema = !self.show_schema;
                        }
                        if ui.small_button("Copy to Vellum Clipboard").clicked() {
                            action = Some(TableAction::CopyTableClipboard);
                        }
                    });

                    // Collapsible Schema Browser & Add Column (ALTER TABLE).
                    if self.show_schema {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.strong("Schema");
                            egui::Grid::new("base_schema_grid")
                                .striped(true)
                                .min_col_width(50.0)
                                .show(ui, |ui| {
                                    ui.strong("Column");
                                    ui.strong("Type");
                                    ui.strong("Constraints");
                                    ui.strong("Default");
                                    ui.end_row();
                                    for c in &table.columns {
                                        ui.label(&c.name);
                                        ui.monospace(c.col_type.sql_name());
                                        let mut tags = Vec::new();
                                        if c.primary_key {
                                            tags.push("PK".to_string());
                                        }
                                        if c.not_null {
                                            tags.push("NOT NULL".to_string());
                                        }
                                        if c.unique {
                                            tags.push("UNIQUE".to_string());
                                        }
                                        if let Some(fk) = &c.foreign_key {
                                            tags.push(format!("FK -> {}.{}", fk.table, fk.column));
                                        }
                                        ui.small(if tags.is_empty() {
                                            "—".into()
                                        } else {
                                            tags.join(", ")
                                        });
                                        ui.small(c.default_value.as_deref().unwrap_or("—"));
                                        ui.end_row();
                                    }
                                });
                            ui.horizontal_wrapped(|ui| {
                                ui.small("Add Column:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.new_col_name)
                                        .hint_text("column_name")
                                        .desired_width(120.0),
                                );
                                let cur_type = COLUMN_TYPES
                                    .get(self.new_col_type_idx)
                                    .map(|(n, _)| *n)
                                    .unwrap_or("TEXT");
                                egui::ComboBox::from_id_salt("base_add_col_type")
                                    .selected_text(cur_type)
                                    .width(96.0)
                                    .show_ui(ui, |ui| {
                                        for (idx, (label, _)) in COLUMN_TYPES.iter().enumerate() {
                                            ui.selectable_value(
                                                &mut self.new_col_type_idx,
                                                idx,
                                                *label,
                                            );
                                        }
                                    });
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.new_col_default)
                                        .hint_text("default (opt)")
                                        .desired_width(100.0),
                                );
                                if ui.small_button("+ Add Column").clicked() {
                                    action = Some(TableAction::AddColumn);
                                }
                            });
                        });
                    }

                    // Interactive Add Row form.
                    if self.add_row_open {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.strong("Insert New Row");
                                if ui.small_button("Fill Sample").clicked() {
                                    action = Some(TableAction::FillSampleIntoForm);
                                }
                            });
                            egui::Grid::new("base_add_row_grid").show(ui, |ui| {
                                for (i, c) in table.columns.iter().enumerate() {
                                    let mut hint = c.col_type.sql_name().to_string();
                                    if c.primary_key {
                                        hint.push_str(" [PK]");
                                    }
                                    if c.not_null {
                                        hint.push_str(" *");
                                    }
                                    if let Some(fk) = &c.foreign_key {
                                        hint.push_str(&format!(" FK->{}.{}", fk.table, fk.column));
                                    }
                                    ui.label(format!("{} ({hint})", c.name));
                                    if let Some(field) = self.add_row_fields.get_mut(i) {
                                        ui.add(
                                            egui::TextEdit::singleline(field).desired_width(200.0),
                                        );
                                    }
                                    ui.end_row();
                                }
                            });
                            if ui.button("Insert Row").clicked() {
                                action = Some(TableAction::InsertCustom);
                            }
                        });
                    }

                    // Inline Edit Row panel.
                    if let Some(edit) = &mut self.editing_row {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.strong(format!("Editing Row #{}", edit.row_idx + 1));
                            egui::Grid::new("base_edit_row_grid").show(ui, |ui| {
                                for (i, c) in table.columns.iter().enumerate() {
                                    ui.label(format!("{} ({})", c.name, c.col_type.sql_name()));
                                    if let Some(field) = edit.fields.get_mut(i) {
                                        ui.add(
                                            egui::TextEdit::singleline(field).desired_width(220.0),
                                        );
                                    }
                                    ui.end_row();
                                }
                            });
                            ui.horizontal(|ui| {
                                if ui.button("Save Changes").clicked() {
                                    action = Some(TableAction::SaveEdit);
                                }
                                if ui.button("Cancel").clicked() {
                                    action = Some(TableAction::CancelEdit);
                                }
                            });
                        });
                    }

                    ui.separator();

                    // Filter & pagination toolbar.
                    let q = self.table_filter.trim().to_lowercase();
                    let filtered_indices: Vec<usize> = table
                        .rows
                        .iter()
                        .enumerate()
                        .filter(|(_, row)| {
                            q.is_empty()
                                || row.iter().any(|v| v.as_display().to_lowercase().contains(&q))
                        })
                        .map(|(i, _)| i)
                        .collect();
                    let total_filtered = filtered_indices.len();
                    let total_pages = total_filtered.div_ceil(ROWS_PER_PAGE).max(1);
                    if self.table_page >= total_pages {
                        self.table_page = total_pages - 1;
                    }
                    let start = self.table_page * ROWS_PER_PAGE;
                    let end = (start + ROWS_PER_PAGE).min(total_filtered);

                    ui.horizontal(|ui| {
                        ui.small("Filter:");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut self.table_filter)
                                    .hint_text("Search rows...")
                                    .desired_width(180.0),
                            )
                            .changed()
                        {
                            self.table_page = 0;
                        }
                        if !self.table_filter.is_empty() && ui.small_button("Clear").clicked() {
                            self.table_filter.clear();
                            self.table_page = 0;
                        }
                        ui.separator();
                        if ui
                            .add_enabled(self.table_page > 0, egui::Button::new("<").small())
                            .clicked()
                        {
                            self.table_page = self.table_page.saturating_sub(1);
                        }
                        ui.small(format!(
                            "Page {} / {} ({} of {} row(s))",
                            self.table_page + 1,
                            total_pages,
                            total_filtered,
                            table.rows.len()
                        ));
                        if ui
                            .add_enabled(
                                self.table_page + 1 < total_pages,
                                egui::Button::new(">").small(),
                            )
                            .clicked()
                        {
                            self.table_page += 1;
                        }
                    });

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
                                ui.strong("Actions");
                                ui.end_row();
                                for &row_idx in &filtered_indices[start..end] {
                                    let row = &table.rows[row_idx];
                                    for v in row {
                                        ui.label(v.as_display());
                                    }
                                    ui.horizontal(|ui| {
                                        if ui.small_button("Edit").clicked() {
                                            action = Some(TableAction::BeginEdit { row_idx });
                                        }
                                        if ui
                                            .small_button("×")
                                            .on_hover_text("Delete row")
                                            .clicked()
                                        {
                                            action = Some(TableAction::DeleteRow { row_idx });
                                        }
                                    });
                                    ui.end_row();
                                }
                            });
                    });
                } else {
                    ui.weak(format!("Table '{tname}' not found."));
                }

                if let Some(act) = action {
                    self.apply_table_action(&tname, act);
                }
            }
            1 => {
                ui.horizontal(|ui| {
                    ui.heading("SQL Query Editor");
                    ui.toggle_value(&mut self.show_query_builder, "Visual Query Builder");
                });
                if self.show_query_builder {
                    let table_names = self.db.unique_table_names();
                    if self.qb_table.is_empty()
                        && let Some(first) = table_names.first()
                    {
                        self.qb_table = first.clone();
                    }
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Table:");
                            egui::ComboBox::from_id_salt("qb_table")
                                .selected_text(&self.qb_table)
                                .width(130.0)
                                .show_ui(ui, |ui| {
                                    for name in &table_names {
                                        ui.selectable_value(&mut self.qb_table, name.clone(), name);
                                    }
                                });
                            ui.checkbox(&mut self.qb_join_enabled, "JOIN");
                            if self.qb_join_enabled {
                                egui::ComboBox::from_id_salt("qb_join_kind")
                                    .selected_text(self.qb_join_kind.sql_str())
                                    .width(105.0)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut self.qb_join_kind,
                                            base_ops::JoinKind::Inner,
                                            "INNER JOIN",
                                        );
                                        ui.selectable_value(
                                            &mut self.qb_join_kind,
                                            base_ops::JoinKind::Left,
                                            "LEFT JOIN",
                                        );
                                    });
                                egui::ComboBox::from_id_salt("qb_join_table")
                                    .selected_text(&self.qb_join_table)
                                    .width(110.0)
                                    .show_ui(ui, |ui| {
                                        for name in &table_names {
                                            ui.selectable_value(
                                                &mut self.qb_join_table,
                                                name.clone(),
                                                name,
                                            );
                                        }
                                    });
                                ui.label("ON");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.qb_join_left)
                                        .hint_text("left.col")
                                        .desired_width(110.0),
                                );
                                ui.label("=");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.qb_join_right)
                                        .hint_text("right.col")
                                        .desired_width(110.0),
                                );
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut self.qb_filter_enabled, "WHERE");
                            if self.qb_filter_enabled {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.qb_filter_col)
                                        .hint_text("column")
                                        .desired_width(110.0),
                                );
                                egui::ComboBox::from_id_salt("qb_filter_op")
                                    .selected_text(self.qb_filter_op.sql_str())
                                    .width(96.0)
                                    .show_ui(ui, |ui| {
                                        for op in [
                                            base_ops::FilterOp::Eq,
                                            base_ops::FilterOp::Neq,
                                            base_ops::FilterOp::Gt,
                                            base_ops::FilterOp::Lt,
                                            base_ops::FilterOp::Gte,
                                            base_ops::FilterOp::Lte,
                                            base_ops::FilterOp::Like,
                                            base_ops::FilterOp::IsNull,
                                            base_ops::FilterOp::IsNotNull,
                                        ] {
                                            ui.selectable_value(
                                                &mut self.qb_filter_op,
                                                op,
                                                op.sql_str(),
                                            );
                                        }
                                    });
                                if self.qb_filter_op.needs_value() {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.qb_filter_val)
                                            .hint_text("value")
                                            .desired_width(110.0),
                                    );
                                }
                            }
                            ui.label("ORDER BY");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.qb_order_col)
                                    .hint_text("column (opt)")
                                    .desired_width(110.0),
                            );
                            egui::ComboBox::from_id_salt("qb_order_dir")
                                .selected_text(self.qb_order_dir.sql_str())
                                .width(64.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.qb_order_dir,
                                        base_ops::SortDir::Asc,
                                        "ASC",
                                    );
                                    ui.selectable_value(
                                        &mut self.qb_order_dir,
                                        base_ops::SortDir::Desc,
                                        "DESC",
                                    );
                                });
                            ui.label("LIMIT");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.qb_limit)
                                    .hint_text("opt")
                                    .desired_width(50.0),
                            );
                            ui.label("OFFSET");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.qb_offset)
                                    .hint_text("opt")
                                    .desired_width(50.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            if ui.small_button("Generate SQL").clicked() {
                                let sql = self.build_query_builder_state().build_sql();
                                self.sql_input = sql;
                                self.set_ok("Generated SQL from Visual Query Builder");
                            }
                            if ui.small_button("Run Query").clicked() {
                                let sql = self.build_query_builder_state().build_sql();
                                self.sql_input = sql;
                                self.run_sql(false);
                            }
                        });
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("JOIN Template").clicked() {
                        self.sql_input = "SELECT customers.name, orders.item, orders.total FROM customers INNER JOIN orders ON customers.id = orders.customer_id ORDER BY orders.total DESC".into();
                    }
                    if ui.small_button("GROUP BY Template").clicked() {
                        self.sql_input = "SELECT customer_id, SUM(total), COUNT(*) FROM orders GROUP BY customer_id".into();
                    }
                    if ui.small_button("DISTINCT Template").clicked() {
                        self.sql_input = "SELECT DISTINCT city FROM customers".into();
                    }
                    if ui.small_button("Param Template (?)").clicked() {
                        self.sql_input = "SELECT * FROM orders WHERE customer_id = ? AND total >= ?".into();
                        self.sql_params = vec!["1".into(), "0".into()];
                    }
                });
                ui.add(
                    egui::TextEdit::multiline(&mut self.sql_input)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .code_editor(),
                );

                // Parameterized query tester.
                let placeholder_count = count_sql_placeholders(&self.sql_input);
                if placeholder_count > 0 {
                    if self.sql_params.len() != placeholder_count {
                        self.sql_params.resize(placeholder_count, String::new());
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.small("Params (?):");
                        for (idx, p) in self.sql_params.iter_mut().enumerate() {
                            ui.label(format!("${}:", idx + 1));
                            ui.add(
                                egui::TextEdit::singleline(p)
                                    .hint_text("value or NULL")
                                    .desired_width(100.0),
                            );
                        }
                    });
                }

                ui.horizontal(|ui| {
                    if ui
                        .button("Run SQL (Ctrl+Enter)")
                        .clicked()
                    {
                        self.run_sql(placeholder_count > 0);
                    }
                    if placeholder_count > 0
                        && ui.button("Run with Params").clicked()
                    {
                        self.run_sql(true);
                    }
                    if ui
                        .add_enabled(
                            self.query_result.is_some(),
                            egui::Button::new("Copy Result to Vellum Clipboard"),
                        )
                        .clicked()
                    {
                        self.copy_query_result_to_clipboard();
                    }
                });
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
                let layout = base_ops::ErDiagramLayout::from_database(&self.db, 3);
                ui.small(format!(
                    "Schema layout: {} table(s), {} inferred relationship edge(s)",
                    layout.nodes.len(),
                    layout.edges.len()
                ));
                if layout.edges.is_empty() {
                    ui.weak("No foreign key relationships defined.");
                } else {
                    egui::Grid::new("base_rel_grid")
                        .striped(true)
                        .show(ui, |ui| {
                            ui.strong("From");
                            ui.strong("Target");
                            ui.end_row();
                            for edge in &layout.edges {
                                ui.label(format!("{}.{}", edge.from_table, edge.from_column));
                                ui.label(format!("->  {}.{}", edge.to_table, edge.to_column));
                                ui.end_row();
                            }
                        });
                }
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Base — Offline Relational Database",
        [1140.0, 740.0],
        |cc| Box::new(BaseApp::new(cc)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starter_db() -> Database {
        let mut db = Database::new("TestDB");
        db.execute_script(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, city TEXT);\n\
             CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL REFERENCES customers(id), item TEXT, total REAL);\n\
             INSERT INTO customers VALUES (1, 'Asha', 'Bengaluru');\n\
             INSERT INTO customers VALUES (2, 'Marcus', 'Austin');\n\
             INSERT INTO orders VALUES (101, 1, 'License', 99.0);\n\
             INSERT INTO orders VALUES (102, 2, 'Support', 249.5);\n\
             INSERT INTO orders VALUES (103, 1, 'Training', 150.0);\n",
        )
        .unwrap();
        db
    }

    #[test]
    fn sample_row_computes_next_pk_and_valid_fk() {
        let mut db = starter_db();
        let row = build_sample_row(&db, "orders").unwrap();
        assert_eq!(row[0], Value::Integer(104));
        assert_eq!(row[1], Value::Integer(1));
        db.insert_row("orders", row).unwrap();
        assert_eq!(db.get_table("orders").unwrap().rows.len(), 4);
    }

    #[test]
    fn sample_row_handles_empty_table_and_missing_parent() {
        let mut db = Database::new("Empty");
        db.execute_script(
            "CREATE TABLE parents (id INTEGER PRIMARY KEY, label TEXT);\n\
             CREATE TABLE children (id INTEGER PRIMARY KEY, parent_id INTEGER NOT NULL REFERENCES parents(id));\n",
        )
        .unwrap();
        let p_row = build_sample_row(&db, "parents").unwrap();
        assert_eq!(p_row[0], Value::Integer(1));
        assert!(build_sample_row(&db, "children").is_err());
        db.insert_row("parents", p_row).unwrap();
        let c_row = build_sample_row(&db, "children").unwrap();
        assert_eq!(c_row, vec![Value::Integer(1), Value::Integer(1)]);
    }

    #[test]
    fn is_mutating_sql_detects_writes_and_ignores_select_and_comments() {
        assert!(!is_mutating_sql("SELECT * FROM customers"));
        assert!(!is_mutating_sql(
            "-- comment\n  select count(*) from orders;"
        ));
        assert!(!is_mutating_sql("/* block */ SELECT 1"));
        assert!(!is_mutating_sql("PRAGMA foreign_keys = ON;"));
        assert!(!is_mutating_sql("   "));
        assert!(is_mutating_sql(
            "INSERT INTO customers VALUES (3, 'Nia', 'NYC')"
        ));
        assert!(is_mutating_sql(
            "-- note\nUPDATE orders SET total = 5 WHERE id = 101"
        ));
        assert!(is_mutating_sql("DELETE FROM orders WHERE id = 101"));
        assert!(is_mutating_sql(
            "CREATE TABLE logs (id INTEGER PRIMARY KEY)"
        ));
        assert!(is_mutating_sql("ALTER TABLE logs ADD COLUMN msg TEXT"));
        assert!(is_mutating_sql("DROP TABLE logs"));
        assert!(is_mutating_sql("COMMIT;"));
        assert!(!is_mutating_sql("BEGIN;"));
        assert!(!is_mutating_sql("ROLLBACK;"));
    }

    #[test]
    fn count_sql_placeholders_ignores_quoted_strings() {
        assert_eq!(
            count_sql_placeholders("SELECT * FROM t WHERE a = ? AND b = ?"),
            2
        );
        assert_eq!(
            count_sql_placeholders("SELECT '?' FROM t WHERE \"col?\" = ?"),
            1
        );
        assert_eq!(count_sql_placeholders("SELECT * FROM t"), 0);
    }
}
