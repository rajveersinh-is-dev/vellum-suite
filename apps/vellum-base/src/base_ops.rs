//! Domain logic for Vellum Base:
//! Visual Query Builder SQL generation, Visual ER Diagram layout & FK inference,
//! Saved Form/Report definitions with paginated PDF export, and JSON table export/import.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use vellum_core::{Result, VellumError};
use vellum_pdf::PdfDocument;
use vellum_storage::rdb::{ColumnDef, Database, Table, Value};

fn quote_ident_part(part: &str) -> String {
    let trimmed = part.trim().trim_matches('"');
    format!("\"{}\"", trimmed.replace('"', "\"\""))
}

/// Quotes a SQL identifier, handling both bare (`col`) and qualified (`table.col`) names.
#[allow(dead_code)]
pub fn quote_sql_ident(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed == "*" {
        return "*".to_string();
    }
    if let Some((tbl, col)) = trimmed.split_once('.') {
        if col.trim() == "*" {
            format!("{}.*", quote_ident_part(tbl))
        } else {
            format!("{}.{}", quote_ident_part(tbl), quote_ident_part(col))
        }
    } else {
        quote_ident_part(trimmed)
    }
}

/// Formats a SQL filter value safely (numbers unquoted, strings single-quote escaped).
#[allow(dead_code)]
fn format_sql_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.parse::<i64>().is_ok()
        || trimmed.parse::<f64>().ok().is_some_and(|v| v.is_finite())
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("false")
    {
        trimmed.to_string()
    } else {
        format!("'{}'", raw.replace('\'', "''"))
    }
}

/// Comparison operator supported by the visual query builder.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterOp {
    Eq,
    Neq,
    Gt,
    Lt,
    Gte,
    Lte,
    Like,
    IsNull,
    IsNotNull,
}

#[allow(dead_code)]
impl FilterOp {
    pub fn sql_str(self) -> &'static str {
        match self {
            Self::Eq => "=",
            Self::Neq => "!=",
            Self::Gt => ">",
            Self::Lt => "<",
            Self::Gte => ">=",
            Self::Lte => "<=",
            Self::Like => "LIKE",
            Self::IsNull => "IS NULL",
            Self::IsNotNull => "IS NOT NULL",
        }
    }

    pub fn needs_value(self) -> bool {
        !matches!(self, Self::IsNull | Self::IsNotNull)
    }
}

/// A single WHERE predicate in `QueryBuilderState`.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryFilter {
    pub column: String,
    pub op: FilterOp,
    pub value: String,
}

/// JOIN kind supported by `QueryBuilderState`.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JoinKind {
    Inner,
    Left,
}

impl JoinKind {
    pub fn sql_str(self) -> &'static str {
        match self {
            Self::Inner => "INNER JOIN",
            Self::Left => "LEFT JOIN",
        }
    }
}

/// Optional JOIN clause in `QueryBuilderState`.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinSpec {
    pub join_kind: JoinKind,
    pub table: String,
    pub left_col: String,
    pub right_col: String,
}

/// Sort direction for `ORDER BY`.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortDir {
    Asc,
    Desc,
}

impl SortDir {
    pub fn sql_str(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

/// A single column sort directive in `ORDER BY`.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderBySpec {
    pub column: String,
    pub dir: SortDir,
}

/// Model for the visual query builder capable of generating safely quoted SQL.
#[allow(dead_code)]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryBuilderState {
    pub source_table: String,
    pub selected_columns: Vec<String>,
    pub join: Option<JoinSpec>,
    pub filters: Vec<QueryFilter>,
    pub group_by: Vec<String>,
    pub order_by: Vec<OrderBySpec>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[allow(dead_code)]
impl QueryBuilderState {
    pub fn new(source_table: impl Into<String>) -> Self {
        Self {
            source_table: source_table.into(),
            ..Default::default()
        }
    }

    /// Generates valid, safely quoted SQL executable by `vellum_storage::rdb::Database`.
    pub fn build_sql(&self) -> String {
        let cols = if self.selected_columns.is_empty() {
            "*".to_string()
        } else {
            self.selected_columns
                .iter()
                .map(|c| quote_sql_ident(c))
                .collect::<Vec<_>>()
                .join(", ")
        };

        let mut sql = format!("SELECT {cols} FROM {}", quote_sql_ident(&self.source_table));

        if let Some(j) = &self.join {
            sql.push_str(&format!(
                " {} {} ON {} = {}",
                j.join_kind.sql_str(),
                quote_sql_ident(&j.table),
                quote_sql_ident(&j.left_col),
                quote_sql_ident(&j.right_col),
            ));
        }

        if !self.filters.is_empty() {
            let clauses: Vec<String> = self
                .filters
                .iter()
                .map(|f| {
                    let col = quote_sql_ident(&f.column);
                    if f.op.needs_value() {
                        format!("{col} {} {}", f.op.sql_str(), format_sql_value(&f.value))
                    } else {
                        format!("{col} {}", f.op.sql_str())
                    }
                })
                .collect();
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }

        if !self.group_by.is_empty() {
            let grp = self
                .group_by
                .iter()
                .map(|c| quote_sql_ident(c))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(&format!(" GROUP BY {grp}"));
        }

        if !self.order_by.is_empty() {
            let ord = self
                .order_by
                .iter()
                .map(|o| format!("{} {}", quote_sql_ident(&o.column), o.dir.sql_str()))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(&format!(" ORDER BY {ord}"));
        }

        if let Some(limit) = self.limit {
            sql.push_str(&format!(" LIMIT {limit}"));
            if let Some(offset) = self.offset {
                sql.push_str(&format!(" OFFSET {offset}"));
            }
        } else if let Some(offset) = self.offset {
            sql.push_str(&format!(" OFFSET {offset}"));
        }

        sql
    }
}

/// Visual node position and size for a table in the ER diagram canvas.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErNode {
    pub table_name: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Directed foreign-key relationship edge between two tables.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ErEdge {
    pub from_table: String,
    pub from_column: String,
    pub to_table: String,
    pub to_column: String,
}

/// Auto-laid-out ER diagram derived from a `Database` schema.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ErDiagramLayout {
    pub nodes: Vec<ErNode>,
    pub edges: Vec<ErEdge>,
}

impl ErDiagramLayout {
    /// Builds an ER layout from `db`, inferring FK edges from column definitions
    /// and explicit `db.relationships` (deduplicated) and arranging nodes on a grid.
    pub fn from_database(db: &Database, cols_per_row: usize) -> Self {
        let mut nodes = Vec::new();
        let mut edge_set = HashSet::new();
        let mut edges = Vec::new();

        for name in db.unique_table_names() {
            let Some(table) = db.get_table(&name) else {
                continue;
            };
            let height = 40.0 + (table.columns.len() as f32 * 20.0);
            nodes.push(ErNode {
                table_name: table.name.clone(),
                x: 0.0,
                y: 0.0,
                width: 210.0,
                height,
            });
            for col in &table.columns {
                if let Some(fk) = &col.foreign_key {
                    let edge = ErEdge {
                        from_table: table.name.clone(),
                        from_column: col.name.clone(),
                        to_table: fk.table.clone(),
                        to_column: fk.column.clone(),
                    };
                    if edge_set.insert(edge.clone()) {
                        edges.push(edge);
                    }
                }
            }
        }

        for rel in &db.relationships {
            let edge = ErEdge {
                from_table: rel.from_table.clone(),
                from_column: rel.from_column.clone(),
                to_table: rel.to_table.clone(),
                to_column: rel.to_column.clone(),
            };
            if edge_set.insert(edge.clone()) {
                edges.push(edge);
            }
        }

        let mut layout = Self { nodes, edges };
        layout.auto_layout(cols_per_row);
        layout
    }

    /// Arranges all table nodes into a clean evenly spaced grid.
    pub fn auto_layout(&mut self, cols_per_row: usize) {
        let cols = cols_per_row.max(1);
        let pad_x = 40.0;
        let pad_y = 40.0;
        let cell_w = 260.0;
        let cell_h = 200.0;
        for (idx, node) in self.nodes.iter_mut().enumerate() {
            let col = idx % cols;
            let row = idx / cols;
            node.x = pad_x + (col as f32 * cell_w);
            node.y = pad_y + (row as f32 * cell_h);
        }
    }

    #[allow(dead_code)]
    pub fn node_for(&self, table_name: &str) -> Option<&ErNode> {
        self.nodes
            .iter()
            .find(|n| n.table_name.eq_ignore_ascii_case(table_name))
    }
}

/// Serializable saved form definition.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFormDef {
    pub name: String,
    pub table_name: String,
    pub title: String,
    pub visible_columns: Vec<String>,
    pub read_only: bool,
}

/// Serializable saved report definition for printable PDF export.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedReportDef {
    pub name: String,
    pub table_name: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub columns: Vec<String>,
    pub group_by: Option<String>,
    pub aggregate_col: Option<String>,
    pub landscape: bool,
}

/// Renders a `SavedReportDef` from `db` into formatted, paginated PDF bytes.
#[allow(dead_code)]
pub fn render_report_pdf(db: &Database, report: &SavedReportDef) -> Result<Vec<u8>> {
    let table = db
        .get_table(&report.table_name)
        .ok_or_else(|| VellumError::NotFound(format!("Table '{}' not found", report.table_name)))?;

    let col_indices: Vec<(usize, String)> = if report.columns.is_empty() {
        table
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| (i, c.name.clone()))
            .collect()
    } else {
        let mut selected = Vec::with_capacity(report.columns.len());
        for col_name in &report.columns {
            let idx = table.column_index(col_name).ok_or_else(|| {
                VellumError::NotFound(format!(
                    "Column '{}' not found in table '{}'",
                    col_name, report.table_name
                ))
            })?;
            selected.push((idx, table.columns[idx].name.clone()));
        }
        selected
    };

    let headers: Vec<String> = col_indices.iter().map(|(_, n)| n.clone()).collect();
    let rows: Vec<Vec<String>> = table
        .rows
        .iter()
        .map(|row| {
            col_indices
                .iter()
                .map(|(idx, _)| row.get(*idx).map(Value::as_display).unwrap_or_default())
                .collect()
        })
        .collect();

    let (page_w, page_h): (f32, f32) = if report.landscape {
        (792.0, 612.0)
    } else {
        (612.0, 792.0)
    };
    let usable_w = (page_w - 96.0).max(100.0);
    let col_count = headers.len().max(1);
    let col_widths = vec![usable_w / col_count as f32; col_count];

    let heading = match &report.subtitle {
        Some(sub) if !sub.trim().is_empty() => format!("{} — {}", report.title, sub.trim()),
        _ => report.title.clone(),
    };

    let mut doc = PdfDocument::new(&report.title);
    doc.set_creator("Vellum Base");
    doc.set_compress_streams(false);
    doc.add_paginated_table(&heading, &col_widths, &headers, &rows, page_w, page_h, 9.0);
    doc.to_bytes()
}

/// Serializable JSON snapshot of a single table schema and rows.
#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableJsonExport {
    pub table_name: String,
    pub columns: Vec<ColumnDef>,
    pub rows: Vec<Vec<Value>>,
}

/// Exports a single database table (schema + rows) to pretty JSON.
#[allow(dead_code)]
pub fn export_table_json(db: &Database, table_name: &str) -> Result<String> {
    let table = db
        .get_table(table_name)
        .ok_or_else(|| VellumError::NotFound(format!("Table '{table_name}' not found")))?;
    let payload = TableJsonExport {
        table_name: table.name.clone(),
        columns: table.columns.clone(),
        rows: table.rows.clone(),
    };
    serde_json::to_string_pretty(&payload)
        .map_err(|e| VellumError::Format(format!("JSON serialize failed: {e}")))
}

/// Imports a `TableJsonExport` JSON string into `db`, creating the table if absent
/// and inserting all exported rows. Returns the number of imported rows.
#[allow(dead_code)]
pub fn import_table_json(db: &mut Database, json_str: &str) -> Result<usize> {
    let payload: TableJsonExport = serde_json::from_str(json_str)
        .map_err(|e| VellumError::Format(format!("JSON parse failed: {e}")))?;
    if db.get_table(&payload.table_name).is_none() {
        db.create_table(Table {
            name: payload.table_name.clone(),
            columns: payload.columns,
            rows: Vec::new(),
            indexes: Vec::new(),
        })?;
    }
    let mut imported = 0usize;
    for row in payload.rows {
        db.insert_row(&payload.table_name, row)?;
        imported += 1;
    }
    Ok(imported)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_db() -> Database {
        let mut db = Database::new("OpsDB");
        db.execute_script(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, city TEXT);\n\
             CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), item TEXT, total REAL, note TEXT);\n\
             INSERT INTO customers VALUES (1, 'Asha Rao', 'Bengaluru');\n\
             INSERT INTO customers VALUES (2, 'Marcus Chen', 'Austin');\n\
             INSERT INTO customers VALUES (3, 'Nia Patel', 'Bengaluru');\n\
             INSERT INTO orders VALUES (101, 1, 'License', 120.0, 'urgent');\n\
             INSERT INTO orders VALUES (102, 2, 'Support', 249.5, NULL);\n\
             INSERT INTO orders VALUES (103, 1, 'Training', 150.0, 'onsite');\n\
             INSERT INTO orders VALUES (104, 3, 'Addon', 75.0, 'promo');\n",
        )
        .unwrap();
        db
    }

    #[test]
    fn query_builder_join_where_order_limit_offset_executes() {
        let mut db = sample_db();
        let qb = QueryBuilderState {
            source_table: "customers".into(),
            selected_columns: vec![
                "customers.name".into(),
                "orders.item".into(),
                "orders.total".into(),
            ],
            join: Some(JoinSpec {
                join_kind: JoinKind::Inner,
                table: "orders".into(),
                left_col: "customers.id".into(),
                right_col: "orders.customer_id".into(),
            }),
            filters: vec![QueryFilter {
                column: "orders.total".into(),
                op: FilterOp::Gte,
                value: "100".into(),
            }],
            group_by: Vec::new(),
            order_by: vec![
                OrderBySpec {
                    column: "orders.total".into(),
                    dir: SortDir::Desc,
                },
                OrderBySpec {
                    column: "customers.name".into(),
                    dir: SortDir::Asc,
                },
            ],
            limit: Some(2),
            offset: Some(1),
        };

        let sql = qb.build_sql();
        assert!(sql.contains(
            "INNER JOIN \"orders\" ON \"customers\".\"id\" = \"orders\".\"customer_id\""
        ));
        assert!(sql.contains("LIMIT 2 OFFSET 1"));

        let res = db.execute_sql(&sql).unwrap();
        assert_eq!(res.rows.len(), 2);
        assert_eq!(res.rows[0][1].as_display(), "Training");
        assert_eq!(res.rows[1][1].as_display(), "License");
    }

    #[test]
    fn query_builder_like_is_null_and_quote_escaping() {
        let mut db = sample_db();
        let qb_null = QueryBuilderState {
            source_table: "orders".into(),
            filters: vec![QueryFilter {
                column: "note".into(),
                op: FilterOp::IsNull,
                value: String::new(),
            }],
            ..Default::default()
        };
        let null_res = db.execute_sql(&qb_null.build_sql()).unwrap();
        assert_eq!(null_res.rows.len(), 1);
        assert_eq!(null_res.rows[0][2].as_display(), "Support");

        let qb_like = QueryBuilderState {
            source_table: "customers".into(),
            filters: vec![QueryFilter {
                column: "city".into(),
                op: FilterOp::Like,
                value: "Beng%".into(),
            }],
            order_by: vec![OrderBySpec {
                column: "name".into(),
                dir: SortDir::Asc,
            }],
            ..Default::default()
        };
        let like_res = db.execute_sql(&qb_like.build_sql()).unwrap();
        assert_eq!(like_res.rows.len(), 2);

        // Single quotes in values must be escaped cleanly.
        let qb_escaped = QueryBuilderState {
            source_table: "customers".into(),
            filters: vec![QueryFilter {
                column: "name".into(),
                op: FilterOp::Neq,
                value: "O'Brien".into(),
            }],
            ..Default::default()
        };
        assert!(qb_escaped.build_sql().contains("'O''Brien'"));
    }

    #[test]
    fn er_diagram_infers_fk_edges_and_lays_out_grid() {
        let db = sample_db();
        let layout = ErDiagramLayout::from_database(&db, 2);

        assert_eq!(layout.nodes.len(), 2);
        let c_node = layout.node_for("customers").unwrap();
        let o_node = layout.node_for("orders").unwrap();
        assert_ne!((c_node.x, c_node.y), (o_node.x, o_node.y));

        assert_eq!(layout.edges.len(), 1);
        let edge = &layout.edges[0];
        assert_eq!(edge.from_table, "orders");
        assert_eq!(edge.from_column, "customer_id");
        assert_eq!(edge.to_table, "customers");
        assert_eq!(edge.to_column, "id");
    }

    #[test]
    fn saved_form_and_report_json_serde_round_trip() {
        let form = SavedFormDef {
            name: "customer_entry".into(),
            table_name: "customers".into(),
            title: "Customer Entry".into(),
            visible_columns: vec!["id".into(), "name".into(), "city".into()],
            read_only: false,
        };
        let form_json = serde_json::to_string(&form).unwrap();
        let form_back: SavedFormDef = serde_json::from_str(&form_json).unwrap();
        assert_eq!(form, form_back);

        let report = SavedReportDef {
            name: "orders_summary".into(),
            table_name: "orders".into(),
            title: "Orders Summary".into(),
            subtitle: Some("Q4".into()),
            columns: vec!["id".into(), "item".into(), "total".into()],
            group_by: None,
            aggregate_col: Some("total".into()),
            landscape: true,
        };
        let report_json = serde_json::to_string(&report).unwrap();
        let report_back: SavedReportDef = serde_json::from_str(&report_json).unwrap();
        assert_eq!(report, report_back);
    }

    #[test]
    fn render_report_pdf_outputs_valid_pdf_with_headers_and_rows() {
        let db = sample_db();
        let report = SavedReportDef {
            name: "orders_pdf".into(),
            table_name: "orders".into(),
            title: "Orders Report".into(),
            subtitle: Some("All Regions".into()),
            columns: vec!["id".into(), "item".into(), "total".into()],
            group_by: None,
            aggregate_col: None,
            landscape: true,
        };

        let bytes = render_report_pdf(&db, &report).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("%PDF-1.4"), "expected PDF-1.4 header");
        assert!(text.contains("Orders Report"));
        assert!(text.contains("item"));
        assert!(text.contains("License"));
        assert!(text.contains("Support"));
    }

    #[test]
    fn render_report_pdf_missing_table_errors() {
        let db = sample_db();
        let report = SavedReportDef {
            name: "missing".into(),
            table_name: "does_not_exist".into(),
            title: "Missing".into(),
            subtitle: None,
            columns: Vec::new(),
            group_by: None,
            aggregate_col: None,
            landscape: false,
        };
        assert!(render_report_pdf(&db, &report).is_err());
    }

    #[test]
    fn json_table_export_import_round_trip() {
        let db = sample_db();
        let json = export_table_json(&db, "customers").unwrap();

        let mut target = Database::new("ImportedDB");
        let count = import_table_json(&mut target, &json).unwrap();
        assert_eq!(count, 3);
        let imported = target.get_table("customers").unwrap();
        assert_eq!(imported.columns.len(), 3);
        assert_eq!(imported.rows.len(), 3);
        assert_eq!(imported.rows[0][1].as_display(), "Asha Rao");
    }

    #[test]
    fn integration_with_rdb_view_explain_case_when_and_subquery() {
        let mut db = sample_db();
        db.execute_sql(
            "CREATE VIEW high_value_orders AS SELECT id, customer_id, item, total FROM orders WHERE total >= 120.0",
        )
        .unwrap();

        let sub = db
            .execute_sql(
                "SELECT name FROM customers WHERE id IN (SELECT customer_id FROM high_value_orders) ORDER BY name ASC",
            )
            .unwrap();
        let names: Vec<String> = sub.rows.iter().map(|r| r[0].as_display()).collect();
        assert_eq!(names, vec!["Asha Rao", "Marcus Chen"]);

        let cased = db
            .execute_sql(
                "SELECT id, CASE WHEN total >= 200.0 THEN 'enterprise' WHEN total >= 100.0 THEN 'mid' ELSE 'starter' END AS tier FROM orders ORDER BY id ASC",
            )
            .unwrap();
        assert_eq!(cased.rows[0][1].as_display(), "mid");
        assert_eq!(cased.rows[1][1].as_display(), "enterprise");
        assert_eq!(cased.rows[3][1].as_display(), "starter");

        let plan = db
            .execute_sql("EXPLAIN SELECT id FROM orders WHERE total > 100.0")
            .unwrap();
        assert!(!plan.rows.is_empty());
        let detail = plan.rows[0][2].as_display();
        assert!(detail.contains("SCAN") || detail.contains("LOOKUP"));
    }
}
