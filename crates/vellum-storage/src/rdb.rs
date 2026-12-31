//! Pure-Rust relational database engine with SQLite-compatible SQL syntax:
//! CREATE/DROP/ALTER TABLE, CREATE/DROP VIEW, PRIMARY/FOREIGN KEY, UNIQUE, NOT NULL, DEFAULT,
//! validation rules, hash-accelerated indexes, EXPLAIN query plans,
//! transactions (BEGIN/COMMIT/ROLLBACK), INNER/LEFT JOIN (hash equi-join),
//! GROUP BY + HAVING, DISTINCT, table & column aliases (with/without AS),
//! WHERE (AND/OR/NOT/LIKE/IS NULL/IN/BETWEEN/parens/subqueries/EXISTS/CASE WHEN),
//! multi-column ORDER BY (ASC/DESC, NULLS FIRST/LAST), LIMIT/OFFSET,
//! aggregates (COUNT/SUM/AVG/MIN/MAX), CASE WHEN projections,
//! parameterized execution, CSV/SQL import-export, and multi-statement SQL scripts.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use vellum_core::{Result, VellumError, csv_escape, csv_parse};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ColumnType {
    Integer,
    Real,
    Text,
    Boolean,
    Date,
    Blob,
}

impl ColumnType {
    pub fn sql_name(&self) -> &'static str {
        match self {
            Self::Integer => "INTEGER",
            Self::Real => "REAL",
            Self::Text => "TEXT",
            Self::Boolean => "BOOLEAN",
            Self::Date => "DATE",
            Self::Blob => "BLOB",
        }
    }

    pub fn from_sql(s: &str) -> Self {
        match s.to_ascii_uppercase().as_str() {
            "INT" | "INTEGER" | "BIGINT" | "SMALLINT" => Self::Integer,
            "REAL" | "FLOAT" | "DOUBLE" | "NUMERIC" | "DECIMAL" => Self::Real,
            "BOOL" | "BOOLEAN" => Self::Boolean,
            "DATE" | "DATETIME" | "TIMESTAMP" => Self::Date,
            "BLOB" => Self::Blob,
            _ => Self::Text,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Boolean(bool),
}

impl Value {
    pub fn as_display(&self) -> String {
        match self {
            Self::Null => String::new(),
            Self::Integer(v) => v.to_string(),
            Self::Real(v) => {
                if v.fract() == 0.0 && v.abs() < 1e15 {
                    format!("{v:.1}")
                } else {
                    format!("{v}")
                }
            }
            Self::Text(s) => s.clone(),
            Self::Boolean(b) => if *b { "true" } else { "false" }.to_string(),
        }
    }

    pub fn to_sql_literal(&self) -> String {
        match self {
            Self::Null => "NULL".to_string(),
            Self::Integer(v) => v.to_string(),
            Self::Real(v) if v.is_finite() => format!("{v}"),
            Self::Real(_) => "NULL".to_string(),
            Self::Text(s) => format!("'{}'", s.replace('\'', "''")),
            Self::Boolean(b) => if *b { "1" } else { "0" }.to_string(),
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Integer(v) => Some(*v as f64),
            Self::Real(v) if v.is_finite() => Some(*v),
            Self::Real(_) => None,
            Self::Boolean(b) => Some(if *b { 1.0 } else { 0.0 }),
            Self::Text(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
            Self::Null => None,
        }
    }

    pub fn cmp_order(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Null, Self::Null) => Ordering::Equal,
            (Self::Null, _) => Ordering::Less,
            (_, Self::Null) => Ordering::Greater,
            (Self::Integer(a), Self::Integer(b)) => a.cmp(b),
            (Self::Real(a), Self::Real(b)) => a.total_cmp(b),
            (Self::Integer(a), Self::Real(b)) => (*a as f64).total_cmp(b),
            (Self::Real(a), Self::Integer(b)) => a.total_cmp(&(*b as f64)),
            (Self::Boolean(a), Self::Boolean(b)) => a.cmp(b),
            (a, b) => a
                .as_display()
                .to_lowercase()
                .cmp(&b.as_display().to_lowercase()),
        }
    }

    pub fn parse_for_type(raw: &str, col_type: &ColumnType) -> Self {
        let t = raw.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("null") {
            return Self::Null;
        }
        match col_type {
            ColumnType::Integer => t
                .parse::<i64>()
                .map(Self::Integer)
                .unwrap_or_else(|_| Self::Text(t.to_string())),
            ColumnType::Real => match t.parse::<f64>() {
                Ok(v) if v.is_finite() => Self::Real(v),
                _ => Self::Text(t.to_string()),
            },
            ColumnType::Boolean => match t.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "y" => Self::Boolean(true),
                "false" | "0" | "no" | "n" => Self::Boolean(false),
                _ => Self::Text(t.to_string()),
            },
            _ => Self::Text(raw.to_string()),
        }
    }
}

/// SQL 3-valued comparison: returns `None` when either operand is `NULL`.
fn sql_cmp(a: &Value, b: &Value) -> Option<Ordering> {
    if matches!(a, Value::Null) || matches!(b, Value::Null) {
        None
    } else {
        Some(a.cmp_order(b))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum GroupKey {
    Null,
    Integer(i64),
    Real(u64),
    Boolean(bool),
    Text(String),
}

impl GroupKey {
    fn from_value(v: &Value) -> Self {
        match v {
            Value::Null => Self::Null,
            Value::Integer(i) => Self::Integer(*i),
            Value::Real(f) if f.is_finite() => {
                let norm = if *f == 0.0 { 0.0 } else { *f };
                Self::Real(norm.to_bits())
            }
            Value::Real(_) => Self::Null,
            Value::Boolean(b) => Self::Boolean(*b),
            Value::Text(s) => Self::Text(s.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum JoinKey {
    Int(i64),
    Real(u64),
    Bool(bool),
    Text(String),
}

fn to_join_key(v: &Value, force_real: bool) -> Option<JoinKey> {
    match v {
        Value::Null => None,
        Value::Integer(i) if force_real => {
            let f = *i as f64;
            let norm = if f == 0.0 { 0.0 } else { f };
            Some(JoinKey::Real(norm.to_bits()))
        }
        Value::Integer(i) => Some(JoinKey::Int(*i)),
        Value::Real(f) if f.is_finite() => {
            let norm = if *f == 0.0 { 0.0 } else { *f };
            Some(JoinKey::Real(norm.to_bits()))
        }
        Value::Real(_) => None,
        Value::Boolean(b) => Some(JoinKey::Bool(*b)),
        Value::Text(s) => Some(JoinKey::Text(s.to_lowercase())),
    }
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForeignKey {
    pub table: String,
    pub column: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub col_type: ColumnType,
    pub primary_key: bool,
    pub not_null: bool,
    pub unique: bool,
    pub default_value: Option<String>,
    pub foreign_key: Option<ForeignKey>,
    pub validation_rule: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Table {
    pub name: String,
    pub columns: Vec<ColumnDef>,
    pub rows: Vec<Vec<Value>>,
    pub indexes: Vec<String>,
}

impl Table {
    pub fn column_index(&self, name: &str) -> Option<usize> {
        let clean = unquote_ident(name);
        if let Some(p) = self
            .columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(&clean))
        {
            return Some(p);
        }
        if let Some((_, bare)) = clean.rsplit_once('.') {
            let b = unquote_ident(bare);
            return self
                .columns
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(&b));
        }
        None
    }

    pub fn pk_index(&self) -> Option<usize> {
        self.columns.iter().position(|c| c.primary_key)
    }

    pub fn to_csv(&self) -> String {
        let mut out = self
            .columns
            .iter()
            .map(|c| csv_escape(&c.name))
            .collect::<Vec<_>>()
            .join(",");
        out.push('\n');
        for row in &self.rows {
            let line = row
                .iter()
                .map(|v| csv_escape(&v.as_display()))
                .collect::<Vec<_>>()
                .join(",");
            out.push_str(&line);
            out.push('\n');
        }
        out
    }

    /// Imports CSV rows mapped by header column names while enforcing single-table constraints.
    pub fn import_csv(&mut self, csv_text: &str) -> Result<usize> {
        let parsed = csv_parse(csv_text);
        if parsed.is_empty() {
            return Ok(0);
        }
        let header = &parsed[0];
        let mut col_map: Vec<Option<usize>> = Vec::with_capacity(self.columns.len());
        let mut matched_any = false;
        for col in &self.columns {
            let idx = header
                .iter()
                .position(|h| h.trim().eq_ignore_ascii_case(&col.name));
            if idx.is_some() {
                matched_any = true;
            }
            col_map.push(idx);
        }
        // Fallback to positional mapping only if no header names match.
        if !matched_any {
            col_map = (0..self.columns.len())
                .map(|i| (i < header.len()).then_some(i))
                .collect();
        }

        let mut candidate_rows = Vec::with_capacity(parsed.len().saturating_sub(1));
        for record in parsed.iter().skip(1) {
            let mut row = Vec::with_capacity(self.columns.len());
            for (ci, col) in self.columns.iter().enumerate() {
                let val = match col_map[ci] {
                    Some(hi) => {
                        let raw = record.get(hi).map(|s| s.as_str()).unwrap_or("");
                        if raw.is_empty() {
                            col.default_value
                                .as_deref()
                                .map(|d| parse_sql_value(d, &col.col_type))
                                .unwrap_or(Value::Null)
                        } else {
                            Value::parse_for_type(raw, &col.col_type)
                        }
                    }
                    None => col
                        .default_value
                        .as_deref()
                        .map(|d| parse_sql_value(d, &col.col_type))
                        .unwrap_or(Value::Null),
                };
                if col.not_null && matches!(val, Value::Null) {
                    return Err(VellumError::Validation(format!(
                        "CSV import failed: column '{}' cannot be NULL",
                        col.name
                    )));
                }
                if let Some(rule) = &col.validation_rule {
                    check_validation_rule(&col.name, &val, rule)?;
                }
                if (col.primary_key || col.unique) && !matches!(val, Value::Null) {
                    let dup_existing = self.rows.iter().any(|r| r.get(ci) == Some(&val));
                    let dup_new = candidate_rows
                        .iter()
                        .any(|r: &Vec<Value>| r.get(ci) == Some(&val));
                    if dup_existing || dup_new {
                        return Err(VellumError::Validation(format!(
                            "CSV import failed: duplicate value '{}' for unique/PK column '{}'",
                            val.as_display(),
                            col.name
                        )));
                    }
                }
                row.push(val);
            }
            candidate_rows.push(row);
        }
        let count = candidate_rows.len();
        self.rows.extend(candidate_rows);
        Ok(count)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedQuery {
    pub name: String,
    pub sql: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewDef {
    pub name: String,
    pub sql: String,
}

#[derive(Debug, Default)]
struct IndexCache {
    maps: Mutex<HashMap<(String, String), HashMap<JoinKey, Vec<usize>>>>,
}

impl Clone for IndexCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl IndexCache {
    fn invalidate_table(&self, table_name: &str) {
        let key = table_name.to_ascii_lowercase();
        let mut guard = self.maps.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|(t, _), _| t != &key);
    }

    fn clear(&self) {
        let mut guard = self.maps.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }

    fn contains_key(&self, table: &Table, col_idx: usize, jk: &JoinKey) -> Option<bool> {
        let col = table.columns.get(col_idx)?;
        let cache_key = (
            table.name.to_ascii_lowercase(),
            col.name.to_ascii_lowercase(),
        );
        let guard = self.maps.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&cache_key).map(|m| m.contains_key(jk))
    }

    fn ensure_built(&self, table: &Table, col_idx: usize, force_real: bool) {
        let Some(col) = table.columns.get(col_idx) else {
            return;
        };
        let cache_key = (
            table.name.to_ascii_lowercase(),
            col.name.to_ascii_lowercase(),
        );
        let mut guard = self.maps.lock().unwrap_or_else(|e| e.into_inner());
        if guard.contains_key(&cache_key) {
            return;
        }
        let mut map: HashMap<JoinKey, Vec<usize>> = HashMap::with_capacity(table.rows.len());
        for (ri, row) in table.rows.iter().enumerate() {
            if let Some(val) = row.get(col_idx)
                && let Some(jk) = to_join_key(val, force_real)
            {
                map.entry(jk).or_default().push(ri);
            }
        }
        guard.insert(cache_key, map);
    }

    fn lookup(&self, table: &Table, col_idx: usize, jk: &JoinKey, force_real: bool) -> Vec<usize> {
        let Some(col) = table.columns.get(col_idx) else {
            return Vec::new();
        };
        let cache_key = (
            table.name.to_ascii_lowercase(),
            col.name.to_ascii_lowercase(),
        );
        self.ensure_built(table, col_idx, force_real);
        let guard = self.maps.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&cache_key)
            .and_then(|m| m.get(jk))
            .cloned()
            .unwrap_or_default()
    }

    fn on_insert(&self, table_key: &str, table: &Table, values: &[Value], row_idx: usize) {
        let mut guard = self.maps.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_empty() {
            return;
        }
        for (ci, col) in table.columns.iter().enumerate() {
            let ck = (table_key.to_string(), col.name.to_ascii_lowercase());
            if let Some(map) = guard.get_mut(&ck) {
                let force_real = matches!(col.col_type, ColumnType::Real);
                if let Some(val) = values.get(ci)
                    && let Some(jk) = to_join_key(val, force_real)
                {
                    map.entry(jk).or_default().push(row_idx);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormDef {
    pub name: String,
    pub table_name: String,
    pub visible_columns: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportDef {
    pub name: String,
    pub table_name: String,
    pub title: String,
    pub group_by: Option<String>,
    pub aggregate_col: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Relationship {
    pub from_table: String,
    pub from_column: String,
    pub to_table: String,
    pub to_column: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub message: String,
    pub affected_rows: usize,
}

#[derive(Debug, Clone)]
struct TxSnapshot {
    tables: BTreeMap<String, Table>,
    saved_queries: Vec<SavedQuery>,
    forms: Vec<FormDef>,
    reports: Vec<ReportDef>,
    relationships: Vec<Relationship>,
    views: BTreeMap<String, ViewDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Database {
    pub name: String,
    pub tables: BTreeMap<String, Table>,
    pub saved_queries: Vec<SavedQuery>,
    pub forms: Vec<FormDef>,
    pub reports: Vec<ReportDef>,
    pub relationships: Vec<Relationship>,
    #[serde(default)]
    pub views: BTreeMap<String, ViewDef>,
    #[serde(skip)]
    tx_snapshot: Option<TxSnapshot>,
    #[serde(skip)]
    index_cache: IndexCache,
}

impl Database {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            tables: BTreeMap::new(),
            saved_queries: Vec::new(),
            forms: Vec::new(),
            reports: Vec::new(),
            relationships: Vec::new(),
            views: BTreeMap::new(),
            tx_snapshot: None,
            index_cache: IndexCache::default(),
        }
    }

    pub fn in_transaction(&self) -> bool {
        self.tx_snapshot.is_some()
    }

    pub fn begin_transaction(&mut self) -> Result<()> {
        if self.tx_snapshot.is_some() {
            return Err(VellumError::Database("Transaction already active".into()));
        }
        self.tx_snapshot = Some(TxSnapshot {
            tables: self.tables.clone(),
            saved_queries: self.saved_queries.clone(),
            forms: self.forms.clone(),
            reports: self.reports.clone(),
            relationships: self.relationships.clone(),
            views: self.views.clone(),
        });
        Ok(())
    }

    pub fn commit(&mut self) -> Result<()> {
        if self.tx_snapshot.take().is_none() {
            return Err(VellumError::Database("No active transaction".into()));
        }
        Ok(())
    }

    pub fn rollback(&mut self) -> Result<()> {
        let Some(snap) = self.tx_snapshot.take() else {
            return Err(VellumError::Database("No active transaction".into()));
        };
        self.tables = snap.tables;
        self.saved_queries = snap.saved_queries;
        self.forms = snap.forms;
        self.reports = snap.reports;
        self.relationships = snap.relationships;
        self.views = snap.views;
        self.index_cache.clear();
        Ok(())
    }

    pub fn create_table(&mut self, table: Table) -> Result<()> {
        let key = table.name.to_ascii_lowercase();
        if self.tables.contains_key(&key) {
            return Err(VellumError::Database(format!(
                "Table '{}' already exists",
                table.name
            )));
        }
        for col in &table.columns {
            if let Some(fk) = &col.foreign_key {
                self.relationships.push(Relationship {
                    from_table: table.name.clone(),
                    from_column: col.name.clone(),
                    to_table: fk.table.clone(),
                    to_column: fk.column.clone(),
                });
            }
        }
        self.tables.insert(key, table);
        Ok(())
    }

    pub fn get_table(&self, name: &str) -> Option<&Table> {
        self.tables.get(&name.to_ascii_lowercase())
    }

    pub fn get_table_mut(&mut self, name: &str) -> Option<&mut Table> {
        self.index_cache.invalidate_table(name);
        self.tables.get_mut(&name.to_ascii_lowercase())
    }

    pub fn get_view(&self, name: &str) -> Option<&ViewDef> {
        self.views.get(&name.to_ascii_lowercase())
    }

    pub fn insert_row(&mut self, table_name: &str, values: Vec<Value>) -> Result<()> {
        let key = table_name.to_ascii_lowercase();
        let table = self
            .tables
            .get(&key)
            .ok_or_else(|| VellumError::Database(format!("Unknown table '{table_name}'")))?;
        if values.len() != table.columns.len() {
            return Err(VellumError::Database(format!(
                "Expected {} values for '{table_name}', got {}",
                table.columns.len(),
                values.len()
            )));
        }

        for (i, col) in table.columns.iter().enumerate() {
            let val = &values[i];
            if col.not_null && matches!(val, Value::Null) {
                return Err(VellumError::Validation(format!(
                    "Column '{}' cannot be NULL",
                    col.name
                )));
            }
            if let Some(rule) = &col.validation_rule {
                check_validation_rule(&col.name, val, rule)?;
            }
            if (col.primary_key || col.unique) && !matches!(val, Value::Null) {
                let force_real = matches!(col.col_type, ColumnType::Real);
                let is_dup = if let Some(jk) = to_join_key(val, force_real) {
                    if let Some(hit) = self.index_cache.contains_key(table, i, &jk) {
                        hit
                    } else if table.rows.len() >= 64 {
                        self.index_cache.ensure_built(table, i, force_real);
                        self.index_cache
                            .contains_key(table, i, &jk)
                            .unwrap_or(false)
                    } else {
                        table.rows.iter().any(|r| r.get(i) == Some(val))
                    }
                } else {
                    table.rows.iter().any(|r| r.get(i) == Some(val))
                };
                if is_dup {
                    return Err(VellumError::Validation(format!(
                        "Duplicate value '{}' for unique/PK column '{}'",
                        val.as_display(),
                        col.name
                    )));
                }
            }
            if let Some(fk) = &col.foreign_key
                && !matches!(val, Value::Null)
            {
                let target = self.get_table(&fk.table).ok_or_else(|| {
                    VellumError::Database(format!("FK target table '{}' not found", fk.table))
                })?;
                let target_col = target.column_index(&fk.column).ok_or_else(|| {
                    VellumError::Database(format!(
                        "FK target column '{}.{}' not found",
                        fk.table, fk.column
                    ))
                })?;
                let force_real = target
                    .columns
                    .get(target_col)
                    .is_some_and(|c| matches!(c.col_type, ColumnType::Real));
                let fk_exists = if target.rows.len() >= 64
                    && let Some(jk) = to_join_key(val, force_real)
                {
                    !self
                        .index_cache
                        .lookup(target, target_col, &jk, force_real)
                        .is_empty()
                } else {
                    target.rows.iter().any(|r| r.get(target_col) == Some(val))
                };
                if !fk_exists {
                    return Err(VellumError::Validation(format!(
                        "Foreign key constraint failed: {}.{} = '{}' not found in {}.{}",
                        table.name,
                        col.name,
                        val.as_display(),
                        fk.table,
                        fk.column
                    )));
                }
            }
        }

        if let Some(table_mut) = self.tables.get_mut(&key) {
            let row_idx = table_mut.rows.len();
            self.index_cache
                .on_insert(&key, table_mut, &values, row_idx);
            table_mut.rows.push(values);
        }
        Ok(())
    }

    pub fn export_sqlite_sql(&self) -> String {
        let mut out = String::from(
            "-- Exported by Vellum Base (SQLite compatible)\nPRAGMA foreign_keys = ON;\n\n",
        );
        for table in self.tables.values() {
            let qt = quote_ident(&table.name);
            out.push_str(&format!("CREATE TABLE {qt} (\n"));
            let defs: Vec<String> = table
                .columns
                .iter()
                .map(|c| {
                    let mut s = format!("    {} {}", quote_ident(&c.name), c.col_type.sql_name());
                    if c.primary_key {
                        s.push_str(" PRIMARY KEY");
                    }
                    if c.not_null {
                        s.push_str(" NOT NULL");
                    }
                    if c.unique && !c.primary_key {
                        s.push_str(" UNIQUE");
                    }
                    if let Some(def) = &c.default_value {
                        s.push_str(&format!(" DEFAULT {def}"));
                    }
                    if let Some(fk) = &c.foreign_key {
                        s.push_str(&format!(
                            " REFERENCES {}({})",
                            quote_ident(&fk.table),
                            quote_ident(&fk.column)
                        ));
                    }
                    s
                })
                .collect();
            out.push_str(&defs.join(",\n"));
            out.push_str("\n);\n");
            for idx in &table.indexes {
                let idx_name = quote_ident(&format!("idx_{}_{}", table.name, idx));
                out.push_str(&format!(
                    "CREATE INDEX {idx_name} ON {qt}({});\n",
                    quote_ident(idx)
                ));
            }
            for row in &table.rows {
                let vals = row
                    .iter()
                    .map(|v| v.to_sql_literal())
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!("INSERT INTO {qt} VALUES ({vals});\n"));
            }
            out.push('\n');
        }
        for view in self.views.values() {
            out.push_str(&format!(
                "CREATE VIEW {} AS {};\n",
                quote_ident(&view.name),
                view.sql
            ));
        }
        out
    }

    /// Executes a multi-statement SQL script atomically (unless the script manages
    /// its own transaction or a transaction is already active), stripping `--` and
    /// `/* ... */` comments outside quotes and ignoring `PRAGMA` statements.
    pub fn execute_script(&mut self, script: &str) -> Result<usize> {
        let cleaned = strip_sql_comments(script);
        let stmts: Vec<String> = split_statements(&cleaned)
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !starts_with_word_ci(s, "PRAGMA"))
            .collect();

        let manages_tx = stmts.iter().any(|s| {
            let up = s.trim_end_matches(';').trim().to_ascii_uppercase();
            matches!(
                up.as_str(),
                "BEGIN" | "BEGIN TRANSACTION" | "COMMIT" | "END" | "ROLLBACK"
            )
        });
        let started_tx = !self.in_transaction() && !manages_tx && !stmts.is_empty();
        if started_tx {
            self.begin_transaction()?;
        }

        let mut count = 0usize;
        for s in &stmts {
            if let Err(e) = self.execute_sql(s) {
                if started_tx && self.in_transaction() {
                    let _ = self.rollback();
                }
                return Err(e);
            }
            count += 1;
        }
        if started_tx && self.in_transaction() {
            self.commit()?;
        }
        Ok(count)
    }

    /// Executes a SQL statement with `?` placeholders safely bound to `params`.
    pub fn execute_sql_params(&mut self, sql: &str, params: &[Value]) -> Result<QueryResult> {
        let bound = bind_sql_params(sql, params)?;
        self.execute_sql(&bound)
    }

    pub fn execute_sql(&mut self, sql: &str) -> Result<QueryResult> {
        let cleaned = strip_sql_comments(sql);
        let stmt = cleaned.trim().trim_end_matches(';').trim();
        if stmt.is_empty() {
            return Ok(QueryResult {
                columns: vec![],
                rows: vec![],
                message: "Empty statement".into(),
                affected_rows: 0,
            });
        }
        let upper = stmt.to_ascii_uppercase();
        if upper == "BEGIN" || upper == "BEGIN TRANSACTION" {
            self.begin_transaction()?;
            Ok(QueryResult {
                columns: vec![],
                rows: vec![],
                message: "Transaction started".into(),
                affected_rows: 0,
            })
        } else if upper == "COMMIT" || upper == "END" {
            self.commit()?;
            Ok(QueryResult {
                columns: vec![],
                rows: vec![],
                message: "Transaction committed".into(),
                affected_rows: 0,
            })
        } else if upper == "ROLLBACK" {
            self.rollback()?;
            Ok(QueryResult {
                columns: vec![],
                rows: vec![],
                message: "Transaction rolled back".into(),
                affected_rows: 0,
            })
        } else if let Some(rest) = strip_leading_kw(stmt, "EXPLAIN") {
            self.exec_explain(rest)
        } else if let Some(rest) = strip_leading_kw(stmt, "SELECT") {
            self.exec_select_with_depth(rest, 0)
        } else if let Some(rest) = strip_leading_kw(stmt, "CREATE VIEW") {
            self.exec_create_view(rest)
        } else if let Some(rest) = strip_leading_kw(stmt, "DROP VIEW") {
            self.exec_drop_view(rest)
        } else if let Some(rest) = strip_leading_kw(stmt, "CREATE TABLE") {
            self.exec_create_table(rest)
        } else if let Some(rest) = strip_leading_kw(stmt, "ALTER TABLE") {
            self.exec_alter_table(rest)
        } else if let Some(rest) = strip_leading_kw(stmt, "DROP TABLE") {
            self.exec_drop_table(rest)
        } else if let Some(rest) = strip_leading_kw(stmt, "CREATE INDEX") {
            self.exec_create_index(rest)
        } else if let Some(rest) = strip_leading_kw(stmt, "INSERT INTO") {
            self.exec_insert(rest)
        } else if let Some(rest) = strip_leading_kw(stmt, "DELETE FROM") {
            self.exec_delete(rest)
        } else if let Some(rest) = strip_leading_kw(stmt, "UPDATE") {
            self.exec_update(rest)
        } else {
            Err(VellumError::Unsupported(format!(
                "Unsupported SQL statement: {stmt}"
            )))
        }
    }

    fn exec_drop_table(&mut self, rest: &str) -> Result<QueryResult> {
        let (if_exists, after) = match strip_leading_kw(rest, "IF EXISTS") {
            Some(r) => (true, r),
            None => (false, rest.trim()),
        };
        let name = unquote_ident(after);
        let key = name.to_ascii_lowercase();
        if !self.tables.contains_key(&key) {
            if if_exists {
                return Ok(QueryResult {
                    columns: vec![],
                    rows: vec![],
                    message: format!("Table '{name}' does not exist"),
                    affected_rows: 0,
                });
            }
            return Err(VellumError::Database(format!("Table '{name}' not found")));
        }
        // Reject dropping a table still referenced by another table's FK.
        for (other_key, other_table) in &self.tables {
            if other_key == &key {
                continue;
            }
            for col in &other_table.columns {
                if let Some(fk) = &col.foreign_key
                    && fk.table.eq_ignore_ascii_case(&name)
                {
                    return Err(VellumError::Validation(format!(
                        "Cannot drop table '{name}': referenced by {}.{}",
                        other_table.name, col.name
                    )));
                }
            }
        }
        self.tables.remove(&key);
        self.index_cache.invalidate_table(&name);
        self.relationships
            .retain(|r| !r.from_table.eq_ignore_ascii_case(&name));
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Dropped table '{name}'"),
            affected_rows: 0,
        })
    }

    fn exec_create_view(&mut self, rest: &str) -> Result<QueryResult> {
        let (if_not_exists, after) = match strip_leading_kw(rest, "IF NOT EXISTS") {
            Some(r) => (true, r),
            None => (false, rest.trim()),
        };
        let (as_start, as_end) = find_keyword_span_ci_outside_quotes(after, "AS")
            .ok_or_else(|| VellumError::Database("Missing AS in CREATE VIEW".into()))?;
        let name = unquote_ident(&after[..as_start]);
        if name.is_empty() {
            return Err(VellumError::Database(
                "Missing view name in CREATE VIEW".into(),
            ));
        }
        let query_sql = after[as_end..].trim().trim_end_matches(';').trim();
        if !starts_with_word_ci(query_sql, "SELECT") {
            return Err(VellumError::Database(
                "CREATE VIEW query must start with SELECT".into(),
            ));
        }
        let key = name.to_ascii_lowercase();
        if self.tables.contains_key(&key) {
            return Err(VellumError::Database(format!(
                "Cannot create view '{name}': a table with that name already exists"
            )));
        }
        if self.views.contains_key(&key) {
            if if_not_exists {
                return Ok(QueryResult {
                    columns: vec![],
                    rows: vec![],
                    message: format!("View '{name}' already exists"),
                    affected_rows: 0,
                });
            }
            return Err(VellumError::Database(format!(
                "View '{name}' already exists"
            )));
        }
        self.views.insert(
            key,
            ViewDef {
                name: name.clone(),
                sql: query_sql.to_string(),
            },
        );
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Created view '{name}'"),
            affected_rows: 0,
        })
    }

    fn exec_drop_view(&mut self, rest: &str) -> Result<QueryResult> {
        let (if_exists, after) = match strip_leading_kw(rest, "IF EXISTS") {
            Some(r) => (true, r),
            None => (false, rest.trim()),
        };
        let name = unquote_ident(after);
        let key = name.to_ascii_lowercase();
        if self.views.remove(&key).is_none() {
            if if_exists {
                return Ok(QueryResult {
                    columns: vec![],
                    rows: vec![],
                    message: format!("View '{name}' does not exist"),
                    affected_rows: 0,
                });
            }
            return Err(VellumError::Database(format!("View '{name}' not found")));
        }
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Dropped view '{name}'"),
            affected_rows: 0,
        })
    }

    fn exec_explain(&self, rest: &str) -> Result<QueryResult> {
        let Some(select_rest) = strip_leading_kw(rest, "SELECT") else {
            return Err(VellumError::Unsupported(format!(
                "EXPLAIN currently supports SELECT statements, got: {rest}"
            )));
        };
        let (from_start, from_end) = find_keyword_span_ci_outside_quotes(select_rest, "FROM")
            .ok_or_else(|| VellumError::Database("Missing FROM in EXPLAIN SELECT".into()))?;
        let raw_select = select_rest[..from_start].trim();
        let (distinct, select_part) = match strip_leading_kw(raw_select, "DISTINCT") {
            Some(s) => (true, s),
            None => (false, raw_select),
        };
        let after_from = select_rest[from_end..].trim();
        let (base_name, base_alias, mut remainder) = parse_table_and_alias(after_from);
        let mut plan_rows: Vec<Vec<Value>> = Vec::new();
        let mut step = 1i64;

        let mut push_step = |op: &str, detail: String| {
            plan_rows.push(vec![
                Value::Integer(step),
                Value::Text(op.to_string()),
                Value::Text(detail),
            ]);
            step += 1;
        };

        let mut has_joins = false;
        let mut join_steps: Vec<String> = Vec::new();
        loop {
            let (kind, after_join) = if let Some(r) = strip_leading_kw(remainder, "LEFT OUTER JOIN")
            {
                ("HASH LEFT OUTER JOIN", r)
            } else if let Some(r) = strip_leading_kw(remainder, "LEFT JOIN") {
                ("HASH LEFT JOIN", r)
            } else if let Some(r) = strip_leading_kw(remainder, "INNER JOIN") {
                ("HASH INNER JOIN", r)
            } else if let Some(r) = strip_leading_kw(remainder, "JOIN") {
                ("HASH INNER JOIN", r)
            } else {
                break;
            };
            has_joins = true;
            let (join_tbl_name, join_alias, rest_after_tbl) = parse_table_and_alias(after_join);
            let after_on = strip_leading_kw(rest_after_tbl, "ON")
                .ok_or_else(|| VellumError::Database("JOIN requires ON clause".into()))?;
            let cond_end = earliest_kw_pos(
                after_on,
                &[
                    "WHERE",
                    "GROUP BY",
                    "HAVING",
                    "ORDER BY",
                    "LIMIT",
                    "INNER JOIN",
                    "LEFT OUTER JOIN",
                    "LEFT JOIN",
                    "JOIN",
                ],
            )
            .unwrap_or(after_on.len());
            let on_cond = after_on[..cond_end].trim();
            let alias_disp = join_alias
                .as_deref()
                .map(|a| format!(" AS {a}"))
                .unwrap_or_default();
            join_steps.push(format!("{kind} {join_tbl_name}{alias_disp} ON {on_cond}"));
            remainder = after_on[cond_end..].trim();
        }

        let where_span = find_keyword_span_ci_outside_quotes(remainder, "WHERE");
        let gb_span = find_keyword_span_ci_outside_quotes(remainder, "GROUP BY");
        let having_span = find_keyword_span_ci_outside_quotes(remainder, "HAVING");
        let ob_span = find_keyword_span_ci_outside_quotes(remainder, "ORDER BY");
        let lim_span = find_keyword_span_ci_outside_quotes(remainder, "LIMIT");

        let clause_end = |after_pos: usize| -> usize {
            [where_span, gb_span, having_span, ob_span, lim_span]
                .into_iter()
                .flatten()
                .map(|(s, _)| s)
                .filter(|&s| s >= after_pos)
                .min()
                .unwrap_or(remainder.len())
        };

        let where_cond = where_span.map(|(_, ws)| remainder[ws..clause_end(ws)].trim());
        let alias_disp = base_alias
            .as_deref()
            .map(|a| format!(" AS {a}"))
            .unwrap_or_default();
        let mut used_index_lookup = false;

        if let Some(table) = self.get_table(&base_name) {
            let eff_alias = base_alias.as_deref().unwrap_or(&table.name);
            let qmap: Vec<String> = table
                .columns
                .iter()
                .map(|c| format!("{eff_alias}.{}", c.name).to_ascii_lowercase())
                .collect();
            if !has_joins
                && let Some(cond) = where_cond
                && let Some(idx_plan) = try_plan_index_lookup(table, &qmap, cond)
            {
                used_index_lookup = true;
                push_step(
                    "SCAN",
                    format!(
                        "INDEX LOOKUP ON {}{alias_disp} ({} = {})",
                        table.name,
                        idx_plan.col_name,
                        idx_plan.literal.to_sql_literal()
                    ),
                );
                if let Some(extra) = idx_plan.extra_where {
                    push_step("FILTER", format!("RESIDUAL WHERE {extra}"));
                }
            } else {
                push_step(
                    "SCAN",
                    format!(
                        "FULL TABLE SCAN ON {}{alias_disp} ({} rows)",
                        table.name,
                        table.rows.len()
                    ),
                );
            }
        } else if let Some(view) = self.get_view(&base_name) {
            push_step(
                "SCAN",
                format!("VIEW SCAN ON {}{alias_disp} ({})", view.name, view.sql),
            );
        } else {
            return Err(VellumError::Database(format!(
                "Table or view '{base_name}' not found"
            )));
        }

        for j in join_steps {
            push_step("JOIN", j);
        }

        if let Some(cond) = where_cond
            && !used_index_lookup
        {
            let mut flags = Vec::new();
            if contains_word_ci_in_parens(cond, "SELECT") {
                flags.push("subquery");
            }
            if contains_word_ci_outside_quotes(cond, "CASE") {
                flags.push("CASE");
            }
            let suffix = if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(", "))
            };
            push_step("FILTER", format!("WHERE {cond}{suffix}"));
        }

        if let Some((_, gs)) = gb_span {
            let gb_spec = remainder[gs..clause_end(gs)].trim();
            push_step("AGGREGATE", format!("GROUP BY {gb_spec}"));
        }
        if let Some((_, hs)) = having_span {
            let h_spec = remainder[hs..clause_end(hs)].trim();
            push_step("FILTER", format!("HAVING {h_spec}"));
        }
        if distinct {
            push_step("DISTINCT", "DEDUPLICATE ROWS".to_string());
        }
        if let Some((_, os)) = ob_span {
            let ob_spec = remainder[os..clause_end(os)].trim();
            push_step("SORT", format!("ORDER BY {ob_spec}"));
        }
        if let Some((_, ls)) = lim_span {
            let lim_spec = remainder[ls..clause_end(ls)].trim();
            let (lim, off) = parse_limit_offset(lim_spec)?;
            push_step("LIMIT", format!("LIMIT {lim} OFFSET {off}"));
        }
        push_step("PROJECT", select_part.to_string());

        let n = plan_rows.len();
        Ok(QueryResult {
            columns: vec!["step".into(), "operation".into(), "detail".into()],
            rows: plan_rows,
            message: format!("{n} plan step(s)"),
            affected_rows: n,
        })
    }

    fn exec_alter_table(&mut self, rest: &str) -> Result<QueryResult> {
        let (raw_tname, action) = split_clause(rest);
        let tname = unquote_ident(raw_tname);
        let spec = if let Some(s) = strip_leading_kw(action, "ADD COLUMN") {
            s
        } else if let Some(s) = strip_leading_kw(action, "ADD") {
            s
        } else {
            return Err(VellumError::Unsupported(format!(
                "Unsupported ALTER TABLE: {action}"
            )));
        };
        let toks = split_sql_tokens(spec);
        let col_name = toks
            .first()
            .ok_or_else(|| VellumError::Database("Missing column name".into()))
            .map(|s| unquote_ident(s))?;
        let col_type = toks
            .get(1)
            .map(|s| ColumnType::from_sql(s))
            .unwrap_or(ColumnType::Text);
        let constraint_toks = if toks.len() > 2 { &toks[2..] } else { &[] };
        let not_null = has_word_seq(constraint_toks, &["NOT", "NULL"]);
        let unique = has_word(constraint_toks, "UNIQUE");
        let default_value = parse_default_token(constraint_toks);

        let table = self
            .get_table_mut(&tname)
            .ok_or_else(|| VellumError::Database(format!("Table '{tname}' not found")))?;
        if table
            .columns
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(&col_name))
        {
            return Err(VellumError::Database(format!(
                "Duplicate column '{col_name}' in table '{tname}'"
            )));
        }
        let backfill = default_value
            .as_deref()
            .map(|d| parse_sql_value(d, &col_type))
            .unwrap_or(Value::Null);
        if not_null && !table.rows.is_empty() && matches!(backfill, Value::Null) {
            return Err(VellumError::Validation(format!(
                "Cannot add NOT NULL column '{col_name}' to non-empty table '{tname}' without non-null DEFAULT"
            )));
        }
        if unique && table.rows.len() > 1 {
            return Err(VellumError::Validation(format!(
                "Cannot add UNIQUE column '{col_name}' with identical backfilled values to table '{tname}'"
            )));
        }
        table.columns.push(ColumnDef {
            name: col_name.clone(),
            col_type,
            primary_key: false,
            not_null,
            unique,
            default_value,
            foreign_key: None,
            validation_rule: None,
        });
        for row in &mut table.rows {
            row.push(backfill.clone());
        }
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Added column '{col_name}' to '{tname}'"),
            affected_rows: 0,
        })
    }

    fn exec_create_table(&mut self, rest: &str) -> Result<QueryResult> {
        let open = find_char_outside_quotes(rest, '(')
            .ok_or_else(|| VellumError::Database("Missing '(' in CREATE TABLE".into()))?;
        let close = rfind_char_outside_quotes(rest, ')')
            .ok_or_else(|| VellumError::Database("Missing ')' in CREATE TABLE".into()))?;
        if close <= open {
            return Err(VellumError::Database(
                "Mismatched parentheses in CREATE TABLE".into(),
            ));
        }
        let header = rest[..open].trim();
        let raw_name = strip_leading_kw(header, "IF NOT EXISTS").unwrap_or(header);
        let name = unquote_ident(raw_name);
        if name.is_empty() {
            return Err(VellumError::Database(
                "Missing table name in CREATE TABLE".into(),
            ));
        }

        let body = &rest[open + 1..close];
        let mut columns: Vec<ColumnDef> = Vec::new();
        let mut table_pks: Vec<String> = Vec::new();
        let mut table_uniques: Vec<String> = Vec::new();
        let mut table_fks: Vec<(String, ForeignKey)> = Vec::new();

        for part in split_top_level_outside_quotes(body, ',') {
            let ptrim = part.trim();
            if ptrim.is_empty() {
                continue;
            }
            let effective = if let Some(after_c) = strip_leading_kw(ptrim, "CONSTRAINT") {
                let (_, after_name) = split_clause(after_c);
                after_name
            } else {
                ptrim
            };

            if let Some(pk_rest) = strip_leading_kw(effective, "PRIMARY KEY") {
                if let Some(cols) = parse_paren_list(pk_rest)? {
                    table_pks.extend(cols);
                }
                continue;
            }
            if let Some(uq_rest) = strip_leading_kw(effective, "UNIQUE") {
                if let Some(cols) = parse_paren_list(uq_rest)? {
                    table_uniques.extend(cols);
                }
                continue;
            }
            if let Some(fk_rest) = strip_leading_kw(effective, "FOREIGN KEY") {
                let (cols_opt, ref_part) = match find_char_outside_quotes(fk_rest, ')') {
                    Some(c) => (parse_paren_list(&fk_rest[..=c])?, fk_rest[c + 1..].trim()),
                    None => (None, fk_rest),
                };
                if let (Some(cols), Some(fk)) = (cols_opt, parse_references(ref_part)?)
                    && let Some(col_name) = cols.into_iter().next()
                {
                    table_fks.push((col_name, fk));
                }
                continue;
            }
            if starts_with_word_ci(effective, "CHECK") {
                continue;
            }

            let tokens = split_sql_tokens(ptrim);
            if tokens.is_empty() {
                continue;
            }
            let col_name = unquote_ident(&tokens[0]);
            if columns
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case(&col_name))
            {
                return Err(VellumError::Database(format!(
                    "Duplicate column '{col_name}' in CREATE TABLE '{name}'"
                )));
            }
            let col_type = tokens
                .get(1)
                .map(|t| ColumnType::from_sql(t))
                .unwrap_or(ColumnType::Text);
            let ctoks = if tokens.len() > 2 { &tokens[2..] } else { &[] };
            let primary_key = has_word_seq(ctoks, &["PRIMARY", "KEY"]);
            let not_null = has_word_seq(ctoks, &["NOT", "NULL"]) || primary_key;
            let unique = has_word(ctoks, "UNIQUE") || primary_key;
            let default_value = parse_default_token(ctoks);
            let foreign_key = parse_references(ptrim)?;
            columns.push(ColumnDef {
                name: col_name,
                col_type,
                primary_key,
                not_null,
                unique,
                default_value,
                foreign_key,
                validation_rule: None,
            });
        }

        for pk_col in table_pks {
            if let Some(col) = columns
                .iter_mut()
                .find(|c| c.name.eq_ignore_ascii_case(&pk_col))
            {
                col.primary_key = true;
                col.not_null = true;
                col.unique = true;
            }
        }
        for uq_col in table_uniques {
            if let Some(col) = columns
                .iter_mut()
                .find(|c| c.name.eq_ignore_ascii_case(&uq_col))
            {
                col.unique = true;
            }
        }
        for (fk_col, fk) in table_fks {
            if let Some(col) = columns
                .iter_mut()
                .find(|c| c.name.eq_ignore_ascii_case(&fk_col))
            {
                col.foreign_key = Some(fk);
            }
        }

        self.create_table(Table {
            name: name.clone(),
            columns,
            rows: Vec::new(),
            indexes: Vec::new(),
        })?;
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Created table '{name}'"),
            affected_rows: 0,
        })
    }

    fn exec_create_index(&mut self, rest: &str) -> Result<QueryResult> {
        let (_, on_end) = find_keyword_span_ci_outside_quotes(rest, "ON")
            .ok_or_else(|| VellumError::Database("Missing ON in CREATE INDEX".into()))?;
        let after_on = rest[on_end..].trim();
        let open = find_char_outside_quotes(after_on, '(')
            .ok_or_else(|| VellumError::Database("Missing '(' in CREATE INDEX".into()))?;
        let close = rfind_char_outside_quotes(after_on, ')')
            .ok_or_else(|| VellumError::Database("Missing ')' in CREATE INDEX".into()))?;
        if close <= open {
            return Err(VellumError::Database(
                "Mismatched parentheses in CREATE INDEX".into(),
            ));
        }
        let table_name = unquote_ident(&after_on[..open]);
        let col_name = unquote_ident(&after_on[open + 1..close]);
        let table = self
            .get_table_mut(&table_name)
            .ok_or_else(|| VellumError::Database(format!("Table '{table_name}' not found")))?;
        if !table.indexes.contains(&col_name) {
            table.indexes.push(col_name.clone());
        }
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Created index on {table_name}({col_name})"),
            affected_rows: 0,
        })
    }

    fn exec_insert(&mut self, rest: &str) -> Result<QueryResult> {
        let (val_start, val_end) = find_keyword_span_ci_outside_quotes(rest, "VALUES")
            .ok_or_else(|| VellumError::Database("Missing VALUES in INSERT".into()))?;
        let before = rest[..val_start].trim();
        let (table_name, explicit_cols) = if let Some(p) = find_char_outside_quotes(before, '(') {
            let close = rfind_char_outside_quotes(before, ')')
                .ok_or_else(|| VellumError::Database("Missing ')' in INSERT column list".into()))?;
            if close <= p {
                return Err(VellumError::Database(
                    "Mismatched parentheses in INSERT column list".into(),
                ));
            }
            let cols: Vec<String> = split_top_level_outside_quotes(&before[p + 1..close], ',')
                .into_iter()
                .map(|c| unquote_ident(&c))
                .collect();
            (unquote_ident(&before[..p]), Some(cols))
        } else {
            (unquote_ident(before), None)
        };
        let after = rest[val_end..].trim();
        let open = find_char_outside_quotes(after, '(')
            .ok_or_else(|| VellumError::Database("Missing '(' after VALUES".into()))?;
        let close = rfind_char_outside_quotes(after, ')')
            .ok_or_else(|| VellumError::Database("Missing ')' after VALUES".into()))?;
        if close <= open {
            return Err(VellumError::Database(
                "Mismatched parentheses in INSERT VALUES".into(),
            ));
        }
        let raw_vals = split_top_level_outside_quotes(&after[open + 1..close], ',');

        let schema = self
            .get_table(&table_name)
            .ok_or_else(|| VellumError::Database(format!("Table '{table_name}' not found")))?
            .columns
            .clone();
        let table_ref = self
            .get_table(&table_name)
            .ok_or_else(|| VellumError::Database(format!("Table '{table_name}' not found")))?;

        let row = if let Some(cols) = explicit_cols {
            if cols.len() != raw_vals.len() {
                return Err(VellumError::Database(format!(
                    "INSERT column count ({}) does not match value count ({})",
                    cols.len(),
                    raw_vals.len()
                )));
            }
            let mut full: Vec<Value> = schema
                .iter()
                .map(|c| {
                    c.default_value
                        .as_deref()
                        .map(|d| parse_sql_value(d, &c.col_type))
                        .unwrap_or(Value::Null)
                })
                .collect();
            for (cname, raw) in cols.iter().zip(raw_vals.iter()) {
                let ci = table_ref
                    .column_index(cname)
                    .ok_or_else(|| VellumError::Database(format!("Unknown column '{cname}'")))?;
                full[ci] = parse_sql_value(raw, &schema[ci].col_type);
            }
            full
        } else {
            raw_vals
                .iter()
                .enumerate()
                .map(|(i, raw)| {
                    let ct = schema
                        .get(i)
                        .map(|c| &c.col_type)
                        .unwrap_or(&ColumnType::Text);
                    parse_sql_value(raw, ct)
                })
                .collect()
        };
        self.insert_row(&table_name, row)?;
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Inserted 1 row into '{table_name}'"),
            affected_rows: 1,
        })
    }

    fn exec_select_with_depth(&self, stmt_after_select: &str, depth: usize) -> Result<QueryResult> {
        if depth > MAX_QUERY_DEPTH {
            return Err(VellumError::Database(
                "Maximum view/subquery nesting depth exceeded".into(),
            ));
        }
        let (from_start, from_end) = find_keyword_span_ci_outside_quotes(stmt_after_select, "FROM")
            .ok_or_else(|| VellumError::Database("Missing FROM in SELECT".into()))?;
        let raw_select = stmt_after_select[..from_start].trim();
        let (distinct, select_part) = match strip_leading_kw(raw_select, "DISTINCT") {
            Some(s) => (true, s),
            None => (false, raw_select),
        };
        let after_from = stmt_after_select[from_end..].trim();
        let (base_name, base_alias, mut remainder) = parse_table_and_alias(after_from);

        let owned_base: Option<Table>;
        let base_table: &Table = if let Some(t) = self.get_table(&base_name) {
            owned_base = None;
            t
        } else if let Some(v) = self.get_view(&base_name) {
            let v_select = strip_leading_kw(&v.sql, "SELECT").ok_or_else(|| {
                VellumError::Database(format!("View '{}' does not contain a SELECT", v.name))
            })?;
            let v_res = self.exec_select_with_depth(v_select, depth + 1)?;
            owned_base = Some(query_result_to_table(&v.name, v_res));
            owned_base.as_ref().expect("owned_base just initialized")
        } else {
            return Err(VellumError::Database(format!(
                "Table or view '{base_name}' not found"
            )));
        };

        let base_qual = base_alias
            .as_deref()
            .unwrap_or(&base_table.name)
            .to_ascii_lowercase();
        let mut qual_map: Vec<String> = base_table
            .columns
            .iter()
            .map(|c| format!("{base_qual}.{}", c.name).to_ascii_lowercase())
            .collect();
        let mut owned_working: Option<Table> = None;
        let mut has_joins = false;

        // Optional INNER JOIN / LEFT [OUTER] JOIN (hash equi-join).
        loop {
            let (is_left, after_join) =
                if let Some(r) = strip_leading_kw(remainder, "LEFT OUTER JOIN") {
                    (true, r)
                } else if let Some(r) = strip_leading_kw(remainder, "LEFT JOIN") {
                    (true, r)
                } else if let Some(r) = strip_leading_kw(remainder, "INNER JOIN") {
                    (false, r)
                } else if let Some(r) = strip_leading_kw(remainder, "JOIN") {
                    (false, r)
                } else {
                    break;
                };
            has_joins = true;
            let (join_tbl_name, join_alias, rest_after_tbl) = parse_table_and_alias(after_join);
            let owned_jt: Option<Table>;
            let jt: &Table = if let Some(t) = self.get_table(&join_tbl_name) {
                t
            } else if let Some(v) = self.get_view(&join_tbl_name) {
                let v_select = strip_leading_kw(&v.sql, "SELECT").ok_or_else(|| {
                    VellumError::Database(format!("View '{}' does not contain a SELECT", v.name))
                })?;
                let v_res = self.exec_select_with_depth(v_select, depth + 1)?;
                owned_jt = Some(query_result_to_table(&v.name, v_res));
                owned_jt.as_ref().expect("owned_jt just initialized")
            } else {
                return Err(VellumError::Database(format!(
                    "JOIN table or view '{join_tbl_name}' not found"
                )));
            };
            let after_on = strip_leading_kw(rest_after_tbl, "ON")
                .ok_or_else(|| VellumError::Database("JOIN requires ON clause".into()))?;
            let cond_end = earliest_kw_pos(
                after_on,
                &[
                    "WHERE",
                    "GROUP BY",
                    "HAVING",
                    "ORDER BY",
                    "LIMIT",
                    "INNER JOIN",
                    "LEFT OUTER JOIN",
                    "LEFT JOIN",
                    "JOIN",
                ],
            )
            .unwrap_or(after_on.len());
            let on_cond = after_on[..cond_end].trim();
            let eq_pos = find_op_outside_quotes(on_cond, "=")
                .ok_or_else(|| VellumError::Database("JOIN ON must use '='".into()))?;
            let unquote_qual = |s: &str| -> String {
                s.trim()
                    .split('.')
                    .map(|part| part.trim().trim_matches(['"', '`']))
                    .collect::<Vec<_>>()
                    .join(".")
                    .to_ascii_lowercase()
            };
            let lhs_clean = unquote_qual(&on_cond[..eq_pos]);
            let rhs_clean = unquote_qual(&on_cond[eq_pos + 1..]);

            let jt_qual_prefix = join_alias
                .as_deref()
                .unwrap_or(&jt.name)
                .to_ascii_lowercase();
            let mut jt_qual: Vec<String> = jt
                .columns
                .iter()
                .map(|c| format!("{jt_qual_prefix}.{}", c.name).to_ascii_lowercase())
                .collect();

            let left_ref = owned_working.as_ref().unwrap_or(base_table);
            let (li, ri) = if let (Some(l), Some(r)) = (
                find_col_idx(left_ref, &qual_map, &lhs_clean),
                find_col_idx(jt, &jt_qual, &rhs_clean),
            ) {
                (l, r)
            } else if let (Some(l), Some(r)) = (
                find_col_idx(left_ref, &qual_map, &rhs_clean),
                find_col_idx(jt, &jt_qual, &lhs_clean),
            ) {
                (l, r)
            } else {
                return Err(VellumError::Database(format!(
                    "Could not resolve JOIN condition: {on_cond}"
                )));
            };

            let force_real = matches!(
                (
                    left_ref.columns.get(li).map(|c| &c.col_type),
                    jt.columns.get(ri).map(|c| &c.col_type)
                ),
                (Some(ColumnType::Real), Some(ColumnType::Integer))
                    | (Some(ColumnType::Integer), Some(ColumnType::Real))
            );
            // Build hash index on right table; NULL keys never match.
            let mut right_index: HashMap<JoinKey, Vec<usize>> = HashMap::new();
            for (ridx, rrow) in jt.rows.iter().enumerate() {
                if let Some(rval) = rrow.get(ri)
                    && let Some(key) = to_join_key(rval, force_real)
                {
                    right_index.entry(key).or_default().push(ridx);
                }
            }

            let mut joined_rows = Vec::new();
            for lrow in &left_ref.rows {
                let mut matched = false;
                if let Some(lval) = lrow.get(li)
                    && let Some(key) = to_join_key(lval, force_real)
                    && let Some(matches) = right_index.get(&key)
                {
                    for &ridx in matches {
                        let rrow = &jt.rows[ridx];
                        let mut combined = Vec::with_capacity(lrow.len() + jt.columns.len());
                        combined.extend(lrow.iter().cloned());
                        for ci in 0..jt.columns.len() {
                            combined.push(rrow.get(ci).cloned().unwrap_or(Value::Null));
                        }
                        joined_rows.push(combined);
                        matched = true;
                    }
                }
                if is_left && !matched {
                    let mut combined = Vec::with_capacity(lrow.len() + jt.columns.len());
                    combined.extend(lrow.iter().cloned());
                    combined.resize(lrow.len() + jt.columns.len(), Value::Null);
                    joined_rows.push(combined);
                }
            }

            let mut new_cols = left_ref.columns.clone();
            for c in &jt.columns {
                let mut cc = c.clone();
                if new_cols
                    .iter()
                    .any(|existing| existing.name.eq_ignore_ascii_case(&cc.name))
                {
                    cc.name = format!("{}.{}", jt.name, c.name);
                }
                new_cols.push(cc);
            }
            qual_map.append(&mut jt_qual);
            owned_working = Some(Table {
                name: left_ref.name.clone(),
                columns: new_cols,
                rows: joined_rows,
                indexes: Vec::new(),
            });
            remainder = after_on[cond_end..].trim();
        }

        let working = owned_working.as_ref().unwrap_or(base_table);

        // Extract top-level clauses cleanly outside quotes, parens, and CASE..END.
        let where_span = find_keyword_span_ci_outside_quotes(remainder, "WHERE");
        let gb_span = find_keyword_span_ci_outside_quotes(remainder, "GROUP BY");
        let having_span = find_keyword_span_ci_outside_quotes(remainder, "HAVING");
        let ob_span = find_keyword_span_ci_outside_quotes(remainder, "ORDER BY");
        let lim_span = find_keyword_span_ci_outside_quotes(remainder, "LIMIT");

        let clause_end = |after_pos: usize| -> usize {
            [where_span, gb_span, having_span, ob_span, lim_span]
                .into_iter()
                .flatten()
                .map(|(s, _)| s)
                .filter(|&s| s >= after_pos)
                .min()
                .unwrap_or(remainder.len())
        };

        let mut subq_cache = SubqueryCache::default();
        let mut filtered: Vec<&Vec<Value>> = Vec::new();
        if let Some((_, ws)) = where_span {
            let cond = remainder[ws..clause_end(ws)].trim();
            // Hash index acceleration for single-table indexed equality predicates.
            if !has_joins
                && owned_base.is_none()
                && let Some(idx_plan) = try_plan_index_lookup(working, &qual_map, cond)
            {
                let force_real = working
                    .columns
                    .get(idx_plan.col_idx)
                    .is_some_and(|c| matches!(c.col_type, ColumnType::Real));
                if let Some(jk) = to_join_key(&idx_plan.literal, force_real) {
                    let row_indices =
                        self.index_cache
                            .lookup(working, idx_plan.col_idx, &jk, force_real);
                    for ri in row_indices {
                        if let Some(r) = working.rows.get(ri) {
                            let ok = match &idx_plan.extra_where {
                                Some(extra) => eval_where(
                                    Some(self),
                                    working,
                                    &qual_map,
                                    r,
                                    extra,
                                    &mut subq_cache,
                                    depth,
                                )?,
                                None => true,
                            };
                            if ok {
                                filtered.push(r);
                            }
                        }
                    }
                }
            } else {
                filtered.reserve(working.rows.len());
                for r in &working.rows {
                    if eval_where(
                        Some(self),
                        working,
                        &qual_map,
                        r,
                        cond,
                        &mut subq_cache,
                        depth,
                    )? {
                        filtered.push(r);
                    }
                }
            }
        } else {
            filtered.extend(working.rows.iter());
        }

        // GROUP BY (+ optional HAVING, multi-col ORDER BY, LIMIT/OFFSET, aliases)
        if let Some((_, gs)) = gb_span {
            let gb_col_raw = remainder[gs..clause_end(gs)].trim().to_ascii_lowercase();
            let gb_ci = find_col_idx(working, &qual_map, &gb_col_raw).ok_or_else(|| {
                VellumError::Database(format!("GROUP BY column '{gb_col_raw}' not found"))
            })?;
            let having_cond = having_span.map(|(_, hs)| remainder[hs..clause_end(hs)].trim());

            let mut groups: BTreeMap<GroupKey, (Value, Vec<&Vec<Value>>)> = BTreeMap::new();
            for row in filtered {
                let gv = row.get(gb_ci).cloned().unwrap_or(Value::Null);
                let gkey = GroupKey::from_value(&gv);
                groups
                    .entry(gkey)
                    .or_insert_with(|| (gv, Vec::new()))
                    .1
                    .push(row);
            }

            let raw_items = split_top_level_outside_quotes(select_part, ',');
            let parsed_items: Vec<(&str, String)> = raw_items
                .iter()
                .map(|s| {
                    let (expr, alias) = split_select_alias(s.trim());
                    let display = alias.unwrap_or_else(|| expr.trim().to_string());
                    (expr.trim(), display)
                })
                .collect();
            let out_cols: Vec<String> = parsed_items.iter().map(|(_, d)| d.clone()).collect();
            let raw_exprs: Vec<String> = parsed_items.iter().map(|(e, _)| e.to_string()).collect();

            let mut out_rows = Vec::new();
            for (_, (gval, grows)) in groups {
                if let Some(hc) = having_cond
                    && !eval_having(working, &qual_map, &grows, &gval, hc)?
                {
                    continue;
                }
                let mut row_out = Vec::with_capacity(parsed_items.len());
                for (expr, _) in &parsed_items {
                    if is_aggregate_expr(expr) {
                        row_out.push(eval_aggregate(working, &qual_map, &grows, expr)?);
                    } else {
                        row_out.push(gval.clone());
                    }
                }
                out_rows.push(row_out);
            }

            if distinct {
                let mut seen: HashSet<Vec<GroupKey>> = HashSet::new();
                out_rows.retain(|r| seen.insert(r.iter().map(GroupKey::from_value).collect()));
            }

            if let Some((_, os)) = ob_span {
                let ob_spec = remainder[os..clause_end(os)].trim();
                let specs = parse_order_by_specs(ob_spec);
                let resolved: Vec<(usize, bool, NullsOrder)> = specs
                    .iter()
                    .filter_map(|s| {
                        let oi = out_cols
                            .iter()
                            .position(|c| c.eq_ignore_ascii_case(&s.expr))
                            .or_else(|| {
                                raw_exprs
                                    .iter()
                                    .position(|e| e.eq_ignore_ascii_case(&s.expr))
                            })?;
                        Some((oi, s.desc, s.nulls))
                    })
                    .collect();
                if !resolved.is_empty() {
                    out_rows.sort_by(|a, b| {
                        for &(oi, desc, nulls) in &resolved {
                            let av = a.get(oi).unwrap_or(&Value::Null);
                            let bv = b.get(oi).unwrap_or(&Value::Null);
                            let ord = cmp_with_nulls(av, bv, desc, nulls);
                            if ord != Ordering::Equal {
                                return ord;
                            }
                        }
                        Ordering::Equal
                    });
                }
            }

            if let Some((_, ls)) = lim_span {
                let (lim, off) = parse_limit_offset(remainder[ls..clause_end(ls)].trim())?;
                apply_limit_offset(&mut out_rows, lim, off);
            }

            let n = out_rows.len();
            return Ok(QueryResult {
                columns: out_cols,
                rows: out_rows,
                message: format!("{n} group(s)"),
                affected_rows: n,
            });
        }

        // Single-row aggregate query without GROUP BY (supports alias, e.g. COUNT(*) AS cnt)
        if split_top_level_outside_quotes(select_part, ',').len() == 1 {
            let (expr, alias) = split_select_alias(select_part);
            if is_aggregate_expr(expr) {
                let val = eval_aggregate(working, &qual_map, &filtered, expr)?;
                let col_name = alias.unwrap_or_else(|| expr.to_string());
                return Ok(QueryResult {
                    columns: vec![col_name],
                    rows: vec![vec![val]],
                    message: "1 row".into(),
                    affected_rows: 1,
                });
            }
        }

        // Parse SELECT projections (supports *, column aliases, CASE WHEN, literals, subqueries).
        enum SelectItem {
            Column(usize),
            Expr(String),
        }
        let (out_cols, proj_items): (Vec<String>, Vec<SelectItem>) = if select_part == "*" {
            (
                working.columns.iter().map(|c| c.name.clone()).collect(),
                (0..working.columns.len()).map(SelectItem::Column).collect(),
            )
        } else {
            let mut names = Vec::new();
            let mut items = Vec::new();
            for raw in split_top_level_outside_quotes(select_part, ',') {
                let (expr_str, alias_opt) = split_select_alias(raw.trim());
                let expr_trimmed = expr_str.trim();
                if starts_with_word_ci(expr_trimmed, "CASE")
                    || (expr_trimmed.starts_with('\'') && expr_trimmed.ends_with('\''))
                    || expr_trimmed.eq_ignore_ascii_case("NULL")
                    || expr_trimmed.eq_ignore_ascii_case("TRUE")
                    || expr_trimmed.eq_ignore_ascii_case("FALSE")
                    || expr_trimmed.parse::<i64>().is_ok()
                    || expr_trimmed.parse::<f64>().is_ok()
                    || (expr_trimmed.starts_with('(')
                        && expr_trimmed.ends_with(')')
                        && contains_word_ci_in_parens(expr_trimmed, "SELECT"))
                {
                    let display = alias_opt.unwrap_or_else(|| expr_trimmed.to_string());
                    names.push(display);
                    items.push(SelectItem::Expr(expr_trimmed.to_string()));
                } else {
                    let cname = unquote_ident(expr_trimmed);
                    let ci = find_col_idx(working, &qual_map, &cname.to_ascii_lowercase())
                        .ok_or_else(|| {
                            VellumError::Database(format!("Column '{cname}' not found"))
                        })?;
                    names.push(alias_opt.unwrap_or(cname));
                    items.push(SelectItem::Column(ci));
                }
            }
            (names, items)
        };

        // Project rows while retaining reference to source row so ORDER BY can sort on
        // either projected aliases or non-projected base columns.
        let mut paired: Vec<(&Vec<Value>, Vec<Value>)> = Vec::with_capacity(filtered.len());
        for r in filtered {
            let mut row_out = Vec::with_capacity(proj_items.len());
            for item in &proj_items {
                match item {
                    SelectItem::Column(ci) => {
                        row_out.push(r.get(*ci).cloned().unwrap_or(Value::Null));
                    }
                    SelectItem::Expr(expr) => {
                        row_out.push(eval_scalar_expr(
                            Some(self),
                            working,
                            &qual_map,
                            r,
                            expr,
                            &mut subq_cache,
                            depth,
                        )?);
                    }
                }
            }
            paired.push((r, row_out));
        }

        if distinct {
            let mut seen: HashSet<Vec<GroupKey>> = HashSet::new();
            paired.retain(|(_, out)| seen.insert(out.iter().map(GroupKey::from_value).collect()));
        }

        // Multi-column ORDER BY with NULLS FIRST / NULLS LAST
        if let Some((_, os)) = ob_span {
            let ob_spec = remainder[os..clause_end(os)].trim();
            let specs = parse_order_by_specs(ob_spec);
            enum OrderTarget {
                OutCol(usize),
                BaseCol(usize),
            }
            let resolved: Vec<(OrderTarget, bool, NullsOrder)> = specs
                .iter()
                .filter_map(|s| {
                    let clean = unquote_ident(&s.expr);
                    if let Some(oi) = out_cols.iter().position(|c| c.eq_ignore_ascii_case(&clean)) {
                        Some((OrderTarget::OutCol(oi), s.desc, s.nulls))
                    } else {
                        find_col_idx(working, &qual_map, &clean.to_ascii_lowercase())
                            .map(|ci| (OrderTarget::BaseCol(ci), s.desc, s.nulls))
                    }
                })
                .collect();
            if !resolved.is_empty() {
                paired.sort_by(|(ra, oa), (rb, ob)| {
                    for &(ref target, desc, nulls) in &resolved {
                        let (av, bv) = match target {
                            OrderTarget::OutCol(oi) => (
                                oa.get(*oi).unwrap_or(&Value::Null),
                                ob.get(*oi).unwrap_or(&Value::Null),
                            ),
                            OrderTarget::BaseCol(ci) => (
                                ra.get(*ci).unwrap_or(&Value::Null),
                                rb.get(*ci).unwrap_or(&Value::Null),
                            ),
                        };
                        let ord = cmp_with_nulls(av, bv, desc, nulls);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    Ordering::Equal
                });
            }
        }

        let mut out_rows: Vec<Vec<Value>> = paired.into_iter().map(|(_, r)| r).collect();

        if let Some((_, ls)) = lim_span {
            let (lim, off) = parse_limit_offset(remainder[ls..clause_end(ls)].trim())?;
            apply_limit_offset(&mut out_rows, lim, off);
        }

        let n = out_rows.len();
        Ok(QueryResult {
            columns: out_cols,
            rows: out_rows,
            message: format!("{n} row(s)"),
            affected_rows: n,
        })
    }

    fn exec_delete(&mut self, rest: &str) -> Result<QueryResult> {
        let (raw_tname, rem) = split_clause(rest);
        let table_name = unquote_ident(raw_tname);
        let key = table_name.to_ascii_lowercase();
        let where_cond =
            find_keyword_span_ci_outside_quotes(rem, "WHERE").map(|(_, ws)| rem[ws..].trim());

        let (schema_cols, schema_name, delete_indices) = {
            let table = self
                .tables
                .get(&key)
                .ok_or_else(|| VellumError::Database(format!("Table '{table_name}' not found")))?;
            let qmap: Vec<String> = table
                .columns
                .iter()
                .map(|c| format!("{}.{}", table.name, c.name).to_ascii_lowercase())
                .collect();
            let mut del = HashSet::new();
            let mut subq_cache = SubqueryCache::default();
            for (ri, row) in table.rows.iter().enumerate() {
                let matched = match where_cond {
                    Some(c) => eval_where(Some(self), table, &qmap, row, c, &mut subq_cache, 0)?,
                    None => true,
                };
                if matched {
                    del.insert(ri);
                }
            }
            (table.columns.clone(), table.name.clone(), del)
        };

        if delete_indices.is_empty() {
            return Ok(QueryResult {
                columns: vec![],
                rows: vec![],
                message: "Deleted 0 row(s)".into(),
                affected_rows: 0,
            });
        }

        // Enforce FK restrict against referencing tables (including self-references).
        let parent_rows = &self.tables[&key].rows;
        for (child_key, child_table) in &self.tables {
            let is_self = child_key == &key;
            for (cci, col) in child_table.columns.iter().enumerate() {
                let Some(fk) = &col.foreign_key else {
                    continue;
                };
                if !fk.table.eq_ignore_ascii_case(&schema_name) {
                    continue;
                }
                let Some(parent_ci) = schema_cols
                    .iter()
                    .position(|c| c.name.eq_ignore_ascii_case(&fk.column))
                else {
                    continue;
                };
                let deleted_keys: Vec<&Value> = delete_indices
                    .iter()
                    .filter_map(|&ri| parent_rows.get(ri).and_then(|r| r.get(parent_ci)))
                    .filter(|v| !matches!(v, Value::Null))
                    .collect();
                if deleted_keys.is_empty() {
                    continue;
                }
                for (cri, crow) in child_table.rows.iter().enumerate() {
                    if is_self && delete_indices.contains(&cri) {
                        continue;
                    }
                    let Some(cval) = crow.get(cci) else {
                        continue;
                    };
                    if matches!(cval, Value::Null) {
                        continue;
                    }
                    if deleted_keys.iter().any(|dk| *dk == cval) {
                        return Err(VellumError::Validation(format!(
                            "Cannot delete from '{schema_name}': value '{}' is referenced by {}.{}",
                            cval.as_display(),
                            child_table.name,
                            col.name
                        )));
                    }
                }
            }
        }

        let deleted = delete_indices.len();
        if let Some(table_mut) = self.tables.get_mut(&key) {
            let mut idx = 0usize;
            table_mut.rows.retain(|_| {
                let keep = !delete_indices.contains(&idx);
                idx += 1;
                keep
            });
        }
        self.index_cache.invalidate_table(&key);
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Deleted {deleted} row(s)"),
            affected_rows: deleted,
        })
    }

    fn exec_update(&mut self, rest: &str) -> Result<QueryResult> {
        let (set_start, set_end) = find_keyword_span_ci_outside_quotes(rest, "SET")
            .ok_or_else(|| VellumError::Database("Missing SET in UPDATE".into()))?;
        let table_name = unquote_ident(&rest[..set_start]);
        let key = table_name.to_ascii_lowercase();
        let after_set = &rest[set_end..];
        let (assignments, where_cond) =
            match find_keyword_span_ci_outside_quotes(after_set, "WHERE") {
                Some((ws, we)) => (&after_set[..ws], Some(after_set[we..].trim())),
                None => (after_set, None),
            };

        let table = self
            .tables
            .get(&key)
            .ok_or_else(|| VellumError::Database(format!("Table '{table_name}' not found")))?;
        let qmap: Vec<String> = table
            .columns
            .iter()
            .map(|c| format!("{}.{}", table.name, c.name).to_ascii_lowercase())
            .collect();

        let mut updates = Vec::new();
        for assign in split_top_level_outside_quotes(assignments, ',') {
            let trimmed = assign.trim();
            if trimmed.is_empty() {
                continue;
            }
            let eq = find_op_outside_quotes(trimmed, "=").ok_or_else(|| {
                VellumError::Database(format!("Invalid SET assignment: '{trimmed}'"))
            })?;
            let col = unquote_ident(&trimmed[..eq]);
            let raw_val = &trimmed[eq + 1..];
            let ci = table
                .column_index(&col)
                .ok_or_else(|| VellumError::Database(format!("Unknown column '{col}'")))?;
            updates.push((ci, parse_sql_value(raw_val, &table.columns[ci].col_type)));
        }

        let mut candidate_rows = table.rows.clone();
        let mut modified_indices = Vec::new();
        let mut subq_cache = SubqueryCache::default();
        for (ri, row) in candidate_rows.iter_mut().enumerate() {
            let matches = match where_cond {
                Some(c) => eval_where(Some(self), table, &qmap, row, c, &mut subq_cache, 0)?,
                None => true,
            };
            if matches {
                for (ci, v) in &updates {
                    if row.len() <= *ci {
                        row.resize(*ci + 1, Value::Null);
                    }
                    row[*ci] = v.clone();
                }
                modified_indices.push(ri);
            }
        }

        // Validate constraints atomically across all modified rows before committing.
        for &ri in &modified_indices {
            let row = &candidate_rows[ri];
            for (ci, col) in table.columns.iter().enumerate() {
                let val = row.get(ci).unwrap_or(&Value::Null);
                if col.not_null && matches!(val, Value::Null) {
                    return Err(VellumError::Validation(format!(
                        "Column '{}' cannot be NULL",
                        col.name
                    )));
                }
                if let Some(rule) = &col.validation_rule {
                    check_validation_rule(&col.name, val, rule)?;
                }
                if (col.primary_key || col.unique)
                    && !matches!(val, Value::Null)
                    && candidate_rows
                        .iter()
                        .enumerate()
                        .any(|(oi, other)| oi != ri && other.get(ci) == Some(val))
                {
                    return Err(VellumError::Validation(format!(
                        "Duplicate value '{}' for unique/PK column '{}'",
                        val.as_display(),
                        col.name
                    )));
                }
                if let Some(fk) = &col.foreign_key
                    && !matches!(val, Value::Null)
                {
                    let target_key = fk.table.to_ascii_lowercase();
                    let target = self.tables.get(&target_key).ok_or_else(|| {
                        VellumError::Database(format!("FK target table '{}' not found", fk.table))
                    })?;
                    let target_col = target.column_index(&fk.column).ok_or_else(|| {
                        VellumError::Database(format!(
                            "FK target column '{}.{}' not found",
                            fk.table, fk.column
                        ))
                    })?;
                    let target_rows = if target_key == key {
                        &candidate_rows
                    } else {
                        &target.rows
                    };
                    if !target_rows.iter().any(|r| r.get(target_col) == Some(val)) {
                        return Err(VellumError::Validation(format!(
                            "Foreign key constraint failed: {}.{} = '{}' not found in {}.{}",
                            table.name,
                            col.name,
                            val.as_display(),
                            fk.table,
                            fk.column
                        )));
                    }
                }
            }
        }

        let affected = modified_indices.len();
        if let Some(table_mut) = self.tables.get_mut(&key) {
            table_mut.rows = candidate_rows;
        }
        self.index_cache.invalidate_table(&key);
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Updated {affected} row(s)"),
            affected_rows: affected,
        })
    }

    pub fn unique_table_names(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut names: Vec<String> = self
            .tables
            .values()
            .filter(|t| seen.insert(t.name.clone()))
            .map(|t| t.name.clone())
            .collect();
        names.sort_by(|a, b| {
            a.to_ascii_lowercase()
                .cmp(&b.to_ascii_lowercase())
                .then_with(|| a.cmp(b))
        });
        names
    }
}

fn check_validation_rule(col_name: &str, val: &Value, rule: &str) -> Result<()> {
    let r = rule.trim();
    if r.eq_ignore_ascii_case("NOT EMPTY") && val.as_display().trim().is_empty() {
        return Err(VellumError::Validation(format!(
            "'{col_name}' must not be empty"
        )));
    }
    if let Some(rest) = r.strip_prefix(">=") {
        if let (Some(v), Ok(t)) = (val.as_f64(), rest.trim().parse::<f64>())
            && v < t
        {
            return Err(VellumError::Validation(format!(
                "'{col_name}' must be >= {t}"
            )));
        }
    } else if let Some(rest) = r.strip_prefix('>')
        && let (Some(v), Ok(t)) = (val.as_f64(), rest.trim().parse::<f64>())
        && v <= t
    {
        return Err(VellumError::Validation(format!(
            "'{col_name}' must be > {t}"
        )));
    }
    Ok(())
}

fn is_aggregate_expr(s: &str) -> bool {
    let up = s.trim().to_ascii_uppercase();
    ["COUNT(", "SUM(", "AVG(", "MIN(", "MAX("]
        .iter()
        .any(|p| up.starts_with(p))
}

fn eval_aggregate(
    table: &Table,
    qmap: &[String],
    rows: &[&Vec<Value>],
    expr: &str,
) -> Result<Value> {
    let fn_name = expr
        .split('(')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let open = expr
        .find('(')
        .ok_or_else(|| VellumError::Database(format!("Malformed aggregate '{expr}'")))?;
    let close = expr
        .rfind(')')
        .ok_or_else(|| VellumError::Database(format!("Malformed aggregate '{expr}'")))?;
    if close <= open {
        return Err(VellumError::Database(format!(
            "Malformed aggregate '{expr}'"
        )));
    }
    let arg = expr[open + 1..close].trim();
    if fn_name == "COUNT" {
        if arg == "*" {
            return Ok(Value::Integer(rows.len() as i64));
        }
        let ci = find_col_idx(table, qmap, &arg.to_ascii_lowercase())
            .ok_or_else(|| VellumError::Database(format!("Column '{arg}' not found")))?;
        return Ok(Value::Integer(
            rows.iter()
                .filter(|r| !matches!(r.get(ci), Some(Value::Null) | None))
                .count() as i64,
        ));
    }
    let ci = find_col_idx(table, qmap, &arg.to_ascii_lowercase())
        .ok_or_else(|| VellumError::Database(format!("Column '{arg}' not found")))?;
    let nums: Vec<f64> = rows
        .iter()
        .filter_map(|r| r.get(ci).and_then(|v| v.as_f64()))
        .collect();
    if nums.is_empty() {
        return Ok(Value::Null);
    }
    Ok(match fn_name.as_str() {
        "SUM" => Value::Real(nums.iter().sum()),
        "AVG" => Value::Real(nums.iter().sum::<f64>() / nums.len() as f64),
        "MIN" => Value::Real(nums.into_iter().fold(f64::INFINITY, f64::min)),
        "MAX" => Value::Real(nums.into_iter().fold(f64::NEG_INFINITY, f64::max)),
        _ => Value::Null,
    })
}

fn find_col_idx(table: &Table, qmap: &[String], raw_lower: &str) -> Option<usize> {
    let clean = unquote_ident(raw_lower);
    if let Some(p) = qmap.iter().position(|q| q == &clean) {
        return Some(p);
    }
    if let Some(pos) = table.column_index(&clean) {
        return Some(pos);
    }
    let norm = raw_lower
        .trim()
        .split('.')
        .map(|part| unquote_ident(part).to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(".");
    if let Some(p) = qmap.iter().position(|q| q == &norm) {
        return Some(p);
    }
    table.column_index(&norm)
}

fn unquote_ident(raw: &str) -> String {
    let t = raw.trim();
    // Handle qualified identifiers like `"table"."col"` without stripping only outer quotes.
    if let Some(dot) = find_dot_outside_quotes(t) {
        let lhs = unquote_single_ident(&t[..dot]);
        let rhs = unquote_single_ident(&t[dot + 1..]);
        return format!("{lhs}.{rhs}");
    }
    unquote_single_ident(t)
}

fn unquote_single_ident(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with('"') && t.ends_with('"') && t.len() >= 2 {
        t[1..t.len() - 1].replace("\"\"", "\"")
    } else if t.starts_with('`') && t.ends_with('`') && t.len() >= 2 {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn find_dot_outside_quotes(s: &str) -> Option<usize> {
    let mut in_dq = false;
    let mut in_bt = false;
    for (i, ch) in s.char_indices() {
        match ch {
            '"' if !in_bt => in_dq = !in_dq,
            '`' if !in_dq => in_bt = !in_bt,
            '.' if !in_dq && !in_bt => return Some(i),
            _ => {}
        }
    }
    None
}

fn parse_sql_value(raw: &str, col_type: &ColumnType) -> Value {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("null") {
        return Value::Null;
    }
    if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
        let inner = trimmed[1..trimmed.len() - 1].replace("''", "'");
        if matches!(col_type, ColumnType::Text | ColumnType::Date) {
            return Value::Text(inner);
        }
        return Value::parse_for_type(&inner, col_type);
    }
    Value::parse_for_type(trimmed, col_type)
}

fn split_clause(s: &str) -> (&str, &str) {
    let bytes = s.as_bytes();
    let mut in_double = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            if in_double && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                i += 2;
                continue;
            }
            in_double = !in_double;
        } else if !in_double && b.is_ascii_whitespace() {
            return (&s[..i], s[i..].trim());
        }
        i += 1;
    }
    (s, "")
}

/// Strips `--` line comments and `/* ... */` block comments outside quotes.
fn strip_sql_comments(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;

    while let Some(c) = chars.next() {
        if in_single {
            out.push(c);
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    if let Some(esc) = chars.next() {
                        out.push(esc);
                    }
                } else {
                    in_single = false;
                }
            }
        } else if in_double {
            out.push(c);
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    if let Some(esc) = chars.next() {
                        out.push(esc);
                    }
                } else {
                    in_double = false;
                }
            }
        } else if c == '\'' {
            in_single = true;
            out.push(c);
        } else if c == '"' {
            in_double = true;
            out.push(c);
        } else if c == '-' && chars.peek() == Some(&'-') {
            chars.next();
            for nc in chars.by_ref() {
                if nc == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            out.push(' ');
            while let Some(nc) = chars.next() {
                if nc == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn bind_sql_params(sql: &str, params: &[Value]) -> Result<String> {
    let mut out = String::with_capacity(sql.len() + params.len() * 8);
    let mut chars = sql.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    let mut p_idx = 0usize;

    while let Some(c) = chars.next() {
        if in_single {
            out.push(c);
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    if let Some(esc) = chars.next() {
                        out.push(esc);
                    }
                } else {
                    in_single = false;
                }
            }
        } else if in_double {
            out.push(c);
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    if let Some(esc) = chars.next() {
                        out.push(esc);
                    }
                } else {
                    in_double = false;
                }
            }
        } else if c == '\'' {
            in_single = true;
            out.push(c);
        } else if c == '"' {
            in_double = true;
            out.push(c);
        } else if c == '-' && chars.peek() == Some(&'-') {
            out.push(c);
            if let Some(d2) = chars.next() {
                out.push(d2);
            }
            for nc in chars.by_ref() {
                out.push(nc);
                if nc == '\n' {
                    break;
                }
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            out.push(c);
            if let Some(star) = chars.next() {
                out.push(star);
            }
            while let Some(nc) = chars.next() {
                out.push(nc);
                if nc == '*' && chars.peek() == Some(&'/') {
                    if let Some(sl) = chars.next() {
                        out.push(sl);
                    }
                    break;
                }
            }
        } else if c == '?' {
            let val = params.get(p_idx).ok_or_else(|| {
                VellumError::Database(format!(
                    "Missing SQL parameter for placeholder #{}",
                    p_idx + 1
                ))
            })?;
            out.push_str(&val.to_sql_literal());
            p_idx += 1;
        } else {
            out.push(c);
        }
    }
    if p_idx != params.len() {
        return Err(VellumError::Database(format!(
            "Unused SQL parameter(s): got {}, expected {p_idx}",
            params.len()
        )));
    }
    Ok(out)
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn match_words_ci_at(bytes: &[u8], start: usize, words: &[&str]) -> Option<usize> {
    if words.is_empty() {
        return None;
    }
    if start > 0 && is_ident_byte(bytes[start - 1]) {
        return None;
    }
    let mut pos = start;
    for (wi, &word) in words.iter().enumerate() {
        if wi > 0 {
            let ws_start = pos;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos == ws_start {
                return None;
            }
        }
        let wb = word.as_bytes();
        if pos + wb.len() > bytes.len() {
            return None;
        }
        if !bytes[pos..pos + wb.len()].eq_ignore_ascii_case(wb) {
            return None;
        }
        pos += wb.len();
    }
    if pos < bytes.len() && is_ident_byte(bytes[pos]) {
        return None;
    }
    Some(pos)
}

fn strip_leading_kw<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let trimmed = s.trim_start();
    let words: Vec<&str> = kw.split_whitespace().collect();
    let end = match_words_ci_at(trimmed.as_bytes(), 0, &words)?;
    Some(trimmed[end..].trim())
}

fn starts_with_word_ci(s: &str, word: &str) -> bool {
    strip_leading_kw(s, word).is_some()
}

const MAX_QUERY_DEPTH: usize = 16;

#[derive(Default)]
struct SubqueryCache {
    results: HashMap<String, QueryResult>,
    in_sets: HashMap<String, (Vec<Value>, HashSet<GroupKey>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NullsOrder {
    Default,
    First,
    Last,
}

struct OrderBySpec {
    expr: String,
    desc: bool,
    nulls: NullsOrder,
}

struct IndexLookupPlan {
    col_name: String,
    col_idx: usize,
    literal: Value,
    extra_where: Option<String>,
}

struct CaseExpr {
    subject: Option<String>,
    branches: Vec<(String, String)>,
    else_expr: Option<String>,
}

fn query_result_to_table(name: &str, res: QueryResult) -> Table {
    let col_count = res.columns.len();
    let columns = res
        .columns
        .into_iter()
        .enumerate()
        .map(|(ci, cname)| {
            let col_type = res
                .rows
                .iter()
                .filter_map(|r| r.get(ci))
                .find_map(|v| match v {
                    Value::Null => None,
                    Value::Integer(_) => Some(ColumnType::Integer),
                    Value::Real(_) => Some(ColumnType::Real),
                    Value::Boolean(_) => Some(ColumnType::Boolean),
                    Value::Text(_) => Some(ColumnType::Text),
                })
                .unwrap_or(ColumnType::Text);
            ColumnDef {
                name: cname,
                col_type,
                primary_key: false,
                not_null: false,
                unique: false,
                default_value: None,
                foreign_key: None,
                validation_rule: None,
            }
        })
        .take(col_count)
        .collect();
    Table {
        name: name.to_string(),
        columns,
        rows: res.rows,
        indexes: Vec::new(),
    }
}

fn is_clause_keyword(word_upper: &str) -> bool {
    matches!(
        word_upper,
        "WHERE"
            | "JOIN"
            | "INNER"
            | "LEFT"
            | "OUTER"
            | "RIGHT"
            | "CROSS"
            | "ON"
            | "GROUP"
            | "HAVING"
            | "ORDER"
            | "LIMIT"
            | "OFFSET"
            | "UNION"
            | "INTERSECT"
            | "EXCEPT"
            | "AS"
    )
}

fn parse_table_and_alias(s: &str) -> (String, Option<String>, &str) {
    let trimmed = s.trim();
    let (raw_tbl, after_tbl) = split_clause(trimmed);
    let table_name = unquote_ident(raw_tbl);
    if after_tbl.is_empty() {
        return (table_name, None, "");
    }
    if let Some(after_as) = strip_leading_kw(after_tbl, "AS") {
        let (raw_alias, rest) = split_clause(after_as);
        return (table_name, Some(unquote_ident(raw_alias)), rest);
    }
    let (next_tok, rest) = split_clause(after_tbl);
    let next_up = unquote_ident(next_tok).to_ascii_uppercase();
    if !next_up.is_empty() && !is_clause_keyword(&next_up) {
        (table_name, Some(unquote_ident(next_tok)), rest)
    } else {
        (table_name, None, after_tbl)
    }
}

fn split_select_alias(raw: &str) -> (&str, Option<String>) {
    let s = raw.trim();
    if s.is_empty() {
        return (s, None);
    }
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut depth = 0usize;
    let mut case_depth = 0usize;
    let mut last_as: Option<(usize, usize)> = None;
    let mut last_top_ws: Option<usize> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
        } else if in_double {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_double = false;
            }
        } else {
            match b {
                b'\'' => in_single = true,
                b'"' => in_double = true,
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ if depth == 0 && case_depth == 0 => {
                    if b.is_ascii_whitespace() {
                        last_top_ws = Some(i);
                    } else if let Some(end) = match_words_ci_at(bytes, i, &["AS"]) {
                        last_as = Some((i, end));
                        i = end;
                        continue;
                    } else if let Some(end) = update_case_depth(bytes, i, &mut case_depth) {
                        i = end;
                        continue;
                    }
                }
                _ if depth == 0 => {
                    if let Some(end) = update_case_depth(bytes, i, &mut case_depth) {
                        i = end;
                        continue;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }

    if let Some((as_s, as_e)) = last_as {
        let alias = unquote_ident(&s[as_e..]);
        if !alias.is_empty() {
            return (s[..as_s].trim(), Some(alias));
        }
    }

    if let Some(ws) = last_top_ws {
        let expr_part = s[..ws].trim();
        let tail = s[ws..].trim();
        if !expr_part.is_empty() && !tail.is_empty() {
            let is_quoted = tail.starts_with('"') && tail.ends_with('"') && tail.len() >= 2;
            let is_ident = is_quoted
                || (!tail.is_empty()
                    && tail
                        .bytes()
                        .next()
                        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                    && tail.bytes().all(is_ident_byte));
            if is_ident {
                let tail_up = unquote_ident(tail).to_ascii_uppercase();
                let reserved = matches!(
                    tail_up.as_str(),
                    "END"
                        | "NULL"
                        | "TRUE"
                        | "FALSE"
                        | "ASC"
                        | "DESC"
                        | "WHEN"
                        | "THEN"
                        | "ELSE"
                        | "AND"
                        | "OR"
                        | "NOT"
                        | "IS"
                        | "IN"
                        | "LIKE"
                        | "BETWEEN"
                        | "AS"
                        | "CASE"
                );
                if !reserved {
                    return (expr_part, Some(unquote_ident(tail)));
                }
            }
        }
    }
    (s, None)
}

fn parse_limit_offset(spec: &str) -> Result<(usize, usize)> {
    let trimmed = spec.trim();
    if let Some((off_s, off_e)) = find_keyword_span_ci_outside_quotes(trimmed, "OFFSET") {
        let lim_str = trimmed[..off_s].trim();
        let off_str = trimmed[off_e..].trim();
        let lim = lim_str
            .parse::<usize>()
            .map_err(|_| VellumError::Database(format!("Invalid LIMIT value '{lim_str}'")))?;
        let off = off_str
            .parse::<usize>()
            .map_err(|_| VellumError::Database(format!("Invalid OFFSET value '{off_str}'")))?;
        return Ok((lim, off));
    }
    let parts = split_top_level_outside_quotes(trimmed, ',');
    if parts.len() == 2 {
        let off_str = parts[0].trim();
        let lim_str = parts[1].trim();
        let off = off_str
            .parse::<usize>()
            .map_err(|_| VellumError::Database(format!("Invalid LIMIT offset '{off_str}'")))?;
        let lim = lim_str
            .parse::<usize>()
            .map_err(|_| VellumError::Database(format!("Invalid LIMIT count '{lim_str}'")))?;
        return Ok((lim, off));
    }
    let lim = trimmed
        .parse::<usize>()
        .map_err(|_| VellumError::Database(format!("Invalid LIMIT value '{trimmed}'")))?;
    Ok((lim, 0))
}

fn apply_limit_offset<T>(rows: &mut Vec<T>, limit: usize, offset: usize) {
    if offset >= rows.len() {
        rows.clear();
        return;
    }
    if offset > 0 {
        rows.drain(0..offset);
    }
    rows.truncate(limit);
}

fn parse_order_by_specs(ob_spec: &str) -> Vec<OrderBySpec> {
    split_top_level_outside_quotes(ob_spec, ',')
        .into_iter()
        .filter_map(|item| {
            let t = item.trim();
            if t.is_empty() {
                return None;
            }
            let mut rest = t;
            let mut nulls = NullsOrder::Default;
            let up = rest.to_ascii_uppercase();
            if up.ends_with("NULLS FIRST") {
                nulls = NullsOrder::First;
                rest = rest[..rest.len() - "NULLS FIRST".len()].trim();
            } else if up.ends_with("NULLS LAST") {
                nulls = NullsOrder::Last;
                rest = rest[..rest.len() - "NULLS LAST".len()].trim();
            }
            let mut desc = false;
            let up2 = rest.to_ascii_uppercase();
            if up2.ends_with(" DESC") {
                desc = true;
                rest = rest[..rest.len() - " DESC".len()].trim();
            } else if up2.ends_with(" ASC") {
                rest = rest[..rest.len() - " ASC".len()].trim();
            }
            if rest.is_empty() {
                None
            } else {
                Some(OrderBySpec {
                    expr: rest.to_string(),
                    desc,
                    nulls,
                })
            }
        })
        .collect()
}

fn cmp_with_nulls(a: &Value, b: &Value, desc: bool, nulls: NullsOrder) -> Ordering {
    let a_null = matches!(a, Value::Null);
    let b_null = matches!(b, Value::Null);
    if a_null && b_null {
        return Ordering::Equal;
    }
    if a_null || b_null {
        return match nulls {
            NullsOrder::First => {
                if a_null {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            NullsOrder::Last => {
                if a_null {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            NullsOrder::Default => {
                let ord = a.cmp_order(b);
                if desc { ord.reverse() } else { ord }
            }
        };
    }
    let ord = a.cmp_order(b);
    if desc { ord.reverse() } else { ord }
}

fn is_column_indexed(table: &Table, col_idx: usize) -> bool {
    let Some(col) = table.columns.get(col_idx) else {
        return false;
    };
    col.primary_key
        || col.unique
        || table
            .indexes
            .iter()
            .any(|idx| idx.eq_ignore_ascii_case(&col.name))
}

fn try_parse_indexed_eq(table: &Table, qmap: &[String], expr: &str) -> Option<IndexLookupPlan> {
    let cond = strip_outer_parens(expr);
    if cond.is_empty() {
        return None;
    }
    for kw in [
        "OR", "AND", "CASE", "NOT", "LIKE", "IN", "BETWEEN", "IS", "EXISTS",
    ] {
        if find_keyword_span_ci_outside_quotes(cond, kw).is_some() {
            return None;
        }
    }
    let eq_pos = find_op_outside_quotes(cond, "=")?;
    let lhs = cond[..eq_pos].trim().to_ascii_lowercase();
    let rhs = cond[eq_pos + 1..].trim();
    if rhs.is_empty()
        || rhs.starts_with('(')
        || rhs.eq_ignore_ascii_case("NULL")
        || contains_word_ci_in_parens(rhs, "SELECT")
    {
        return None;
    }
    let ci = find_col_idx(table, qmap, &lhs)?;
    if !is_column_indexed(table, ci) {
        return None;
    }
    let col = &table.columns[ci];
    let literal = parse_sql_value(rhs, &col.col_type);
    if matches!(literal, Value::Null) {
        return None;
    }
    Some(IndexLookupPlan {
        col_name: col.name.clone(),
        col_idx: ci,
        literal,
        extra_where: None,
    })
}

fn try_plan_index_lookup(table: &Table, qmap: &[String], cond: &str) -> Option<IndexLookupPlan> {
    let cond = strip_outer_parens(cond);
    if find_keyword_span_ci_outside_quotes(cond, "OR").is_some() {
        return None;
    }
    if let Some((lhs, rhs)) = split_top_level_and(cond) {
        if let Some(mut plan) = try_parse_indexed_eq(table, qmap, lhs) {
            plan.extra_where = Some(rhs.to_string());
            return Some(plan);
        }
        if let Some(mut plan) = try_parse_indexed_eq(table, qmap, rhs) {
            plan.extra_where = Some(lhs.to_string());
            return Some(plan);
        }
        return None;
    }
    try_parse_indexed_eq(table, qmap, cond)
}

fn update_case_depth(bytes: &[u8], i: usize, case_depth: &mut usize) -> Option<usize> {
    if let Some(end) = match_words_ci_at(bytes, i, &["CASE"]) {
        *case_depth += 1;
        return Some(end);
    }
    if *case_depth > 0
        && let Some(end) = match_words_ci_at(bytes, i, &["END"])
    {
        *case_depth -= 1;
        return Some(end);
    }
    None
}

fn contains_word_ci_outside_quotes(s: &str, word: &str) -> bool {
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
        } else if in_double {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_double = false;
            }
        } else if b == b'\'' {
            in_single = true;
        } else if b == b'"' {
            in_double = true;
        } else if match_words_ci_at(bytes, i, &[word]).is_some() {
            return true;
        }
        i += 1;
    }
    false
}

fn contains_word_ci_in_parens(s: &str, word: &str) -> bool {
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
        } else if in_double {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_double = false;
            }
        } else {
            match b {
                b'\'' => in_single = true,
                b'"' => in_double = true,
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ if depth > 0 && match_words_ci_at(bytes, i, &[word]).is_some() => return true,
                _ => {}
            }
        }
        i += 1;
    }
    false
}

fn parse_case_expr(expr: &str) -> Result<CaseExpr> {
    let after_case = strip_leading_kw(expr, "CASE")
        .ok_or_else(|| VellumError::Database(format!("Expected CASE in '{expr}'")))?;
    let bytes = after_case.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut paren_depth = 0usize;
    let mut case_depth = 0usize;
    let mut end_pos: Option<usize> = None;

    // Collect top-level WHEN / THEN / ELSE tokens within this CASE..END.
    #[derive(Clone, Copy)]
    enum Marker {
        When,
        Then,
        Else,
    }
    let mut markers: Vec<(Marker, usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
        } else if in_double {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_double = false;
            }
        } else {
            match b {
                b'\'' => in_single = true,
                b'"' => in_double = true,
                b'(' => paren_depth += 1,
                b')' => paren_depth = paren_depth.saturating_sub(1),
                _ if paren_depth == 0 => {
                    if let Some(end) = match_words_ci_at(bytes, i, &["CASE"]) {
                        case_depth += 1;
                        i = end;
                        continue;
                    }
                    if let Some(end) = match_words_ci_at(bytes, i, &["END"]) {
                        if case_depth == 0 {
                            end_pos = Some(i);
                            break;
                        }
                        case_depth -= 1;
                        i = end;
                        continue;
                    }
                    if case_depth == 0 {
                        if let Some(end) = match_words_ci_at(bytes, i, &["WHEN"]) {
                            markers.push((Marker::When, i, end));
                            i = end;
                            continue;
                        }
                        if let Some(end) = match_words_ci_at(bytes, i, &["THEN"]) {
                            markers.push((Marker::Then, i, end));
                            i = end;
                            continue;
                        }
                        if let Some(end) = match_words_ci_at(bytes, i, &["ELSE"]) {
                            markers.push((Marker::Else, i, end));
                            i = end;
                            continue;
                        }
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }

    let end_i =
        end_pos.ok_or_else(|| VellumError::Database(format!("CASE missing END in '{expr}'")))?;
    let first_when_start = markers
        .first()
        .ok_or_else(|| VellumError::Database(format!("CASE requires WHEN branch in '{expr}'")))?
        .1;
    let subj_raw = after_case[..first_when_start].trim();
    let subject = if subj_raw.is_empty() {
        None
    } else {
        Some(subj_raw.to_string())
    };

    let mut branches = Vec::new();
    let mut else_expr = None;
    let mut idx = 0usize;
    while idx < markers.len() {
        match markers[idx].0 {
            Marker::When => {
                let w_start = markers[idx].2;
                let Some(next) = markers.get(idx + 1) else {
                    return Err(VellumError::Database(format!(
                        "CASE WHEN missing THEN in '{expr}'"
                    )));
                };
                if !matches!(next.0, Marker::Then) {
                    return Err(VellumError::Database(format!(
                        "CASE WHEN missing THEN in '{expr}'"
                    )));
                }
                let cond_str = after_case[w_start..next.1].trim().to_string();
                let t_start = next.2;
                let t_end = markers.get(idx + 2).map(|m| m.1).unwrap_or(end_i);
                let val_str = after_case[t_start..t_end].trim().to_string();
                branches.push((cond_str, val_str));
                idx += 2;
            }
            Marker::Else => {
                let e_start = markers[idx].2;
                else_expr = Some(after_case[e_start..end_i].trim().to_string());
                break;
            }
            Marker::Then => {
                return Err(VellumError::Database(format!(
                    "Unexpected THEN without WHEN in CASE '{expr}'"
                )));
            }
        }
    }

    if branches.is_empty() {
        return Err(VellumError::Database(format!(
            "CASE expression has no WHEN branches in '{expr}'"
        )));
    }
    Ok(CaseExpr {
        subject,
        branches,
        else_expr,
    })
}

fn eval_scalar_expr(
    db: Option<&Database>,
    table: &Table,
    qmap: &[String],
    row: &[Value],
    expr: &str,
    subq_cache: &mut SubqueryCache,
    depth: usize,
) -> Result<Value> {
    let trimmed = expr.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("NULL") {
        return Ok(Value::Null);
    }
    if starts_with_word_ci(trimmed, "CASE") {
        let ce = parse_case_expr(trimmed)?;
        return eval_case_expr(db, table, qmap, row, &ce, subq_cache, depth);
    }
    if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
        return Ok(Value::Text(
            trimmed[1..trimmed.len() - 1].replace("''", "'"),
        ));
    }
    if trimmed.eq_ignore_ascii_case("TRUE") {
        return Ok(Value::Boolean(true));
    }
    if trimmed.eq_ignore_ascii_case("FALSE") {
        return Ok(Value::Boolean(false));
    }
    if trimmed.starts_with('(') && trimmed.ends_with(')') {
        let inner = strip_outer_parens(trimmed);
        if let Some(sub_sql) = strip_leading_kw(inner, "SELECT") {
            let db_ref = db.ok_or_else(|| {
                VellumError::Database("Subquery requires database context".into())
            })?;
            return eval_scalar_subquery(db_ref, sub_sql, subq_cache, depth);
        }
        return eval_scalar_expr(db, table, qmap, row, inner, subq_cache, depth);
    }
    if let Ok(i) = trimmed.parse::<i64>() {
        return Ok(Value::Integer(i));
    }
    if let Ok(f) = trimmed.parse::<f64>()
        && f.is_finite()
    {
        return Ok(Value::Real(f));
    }
    if let Some(ci) = find_col_idx(table, qmap, &trimmed.to_ascii_lowercase()) {
        return Ok(row.get(ci).cloned().unwrap_or(Value::Null));
    }
    Err(VellumError::Database(format!(
        "Cannot evaluate expression '{trimmed}'"
    )))
}

fn eval_case_expr(
    db: Option<&Database>,
    table: &Table,
    qmap: &[String],
    row: &[Value],
    ce: &CaseExpr,
    subq_cache: &mut SubqueryCache,
    depth: usize,
) -> Result<Value> {
    let subj_val = match &ce.subject {
        Some(s) => Some(eval_scalar_expr(
            db, table, qmap, row, s, subq_cache, depth,
        )?),
        None => None,
    };
    for (when_s, then_s) in &ce.branches {
        let matched = match &subj_val {
            Some(sv) => {
                let wv = eval_scalar_expr(db, table, qmap, row, when_s, subq_cache, depth)?;
                sql_cmp(sv, &wv) == Some(Ordering::Equal)
            }
            None => eval_where(db, table, qmap, row, when_s, subq_cache, depth)?,
        };
        if matched {
            return eval_scalar_expr(db, table, qmap, row, then_s, subq_cache, depth);
        }
    }
    match &ce.else_expr {
        Some(e) => eval_scalar_expr(db, table, qmap, row, e, subq_cache, depth),
        None => Ok(Value::Null),
    }
}

fn exec_cached_subquery<'a>(
    db: &Database,
    select_after_kw: &str,
    subq_cache: &'a mut SubqueryCache,
    depth: usize,
) -> Result<&'a QueryResult> {
    let key = select_after_kw.trim().to_string();
    if !subq_cache.results.contains_key(&key) {
        let res = db.exec_select_with_depth(&key, depth + 1)?;
        subq_cache.results.insert(key.clone(), res);
    }
    Ok(subq_cache
        .results
        .get(&key)
        .expect("subquery result just inserted"))
}

fn eval_scalar_subquery(
    db: &Database,
    select_after_kw: &str,
    subq_cache: &mut SubqueryCache,
    depth: usize,
) -> Result<Value> {
    let res = exec_cached_subquery(db, select_after_kw, subq_cache, depth)?;
    if res.rows.len() > 1 {
        return Err(VellumError::Database(
            "Scalar subquery returned more than 1 row".into(),
        ));
    }
    Ok(res
        .rows
        .first()
        .and_then(|r| r.first())
        .cloned()
        .unwrap_or(Value::Null))
}

fn value_is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Boolean(b) => *b,
        Value::Integer(i) => *i != 0,
        Value::Real(f) => f.is_finite() && *f != 0.0,
        Value::Text(s) => !s.is_empty(),
    }
}

/// Finds the first `(start, end)` byte span of `kw` (ASCII case-insensitive, word-bounded)
/// at top level (paren depth 0, CASE depth 0) outside single and double quotes.
fn find_keyword_span_ci_outside_quotes(s: &str, kw: &str) -> Option<(usize, usize)> {
    let words: Vec<&str> = kw.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut depth = 0usize;
    let mut case_depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
        } else if in_double {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_double = false;
            }
        } else {
            match b {
                b'\'' => in_single = true,
                b'"' => in_double = true,
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ if depth == 0 && case_depth == 0 => {
                    if let Some(end) = match_words_ci_at(bytes, i, &words) {
                        return Some((i, end));
                    }
                    if let Some(end) = update_case_depth(bytes, i, &mut case_depth) {
                        i = end;
                        continue;
                    }
                }
                _ if depth == 0 => {
                    if let Some(end) = update_case_depth(bytes, i, &mut case_depth) {
                        i = end;
                        continue;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

#[allow(dead_code)]
fn find_keyword_ci_outside_quotes(s: &str, kw: &str) -> Option<usize> {
    find_keyword_span_ci_outside_quotes(s, kw).map(|(start, _)| start)
}

fn earliest_kw_pos(s: &str, keywords: &[&str]) -> Option<usize> {
    keywords
        .iter()
        .filter_map(|kw| find_keyword_span_ci_outside_quotes(s, kw).map(|(st, _)| st))
        .min()
}

fn find_char_outside_quotes(s: &str, target: char) -> Option<usize> {
    let mut in_single = false;
    let mut in_double = false;
    let mut iter = s.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        if in_single {
            if c == '\'' {
                if iter.peek().is_some_and(|&(_, nc)| nc == '\'') {
                    iter.next();
                } else {
                    in_single = false;
                }
            }
        } else if in_double {
            if c == '"' {
                if iter.peek().is_some_and(|&(_, nc)| nc == '"') {
                    iter.next();
                } else {
                    in_double = false;
                }
            }
        } else if c == '\'' {
            in_single = true;
        } else if c == '"' {
            in_double = true;
        } else if c == target {
            return Some(i);
        }
    }
    None
}

fn rfind_char_outside_quotes(s: &str, target: char) -> Option<usize> {
    let mut in_single = false;
    let mut in_double = false;
    let mut last = None;
    let mut iter = s.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        if in_single {
            if c == '\'' {
                if iter.peek().is_some_and(|&(_, nc)| nc == '\'') {
                    iter.next();
                } else {
                    in_single = false;
                }
            }
        } else if in_double {
            if c == '"' {
                if iter.peek().is_some_and(|&(_, nc)| nc == '"') {
                    iter.next();
                } else {
                    in_double = false;
                }
            }
        } else if c == '\'' {
            in_single = true;
        } else if c == '"' {
            in_double = true;
        } else if c == target {
            last = Some(i);
        }
    }
    last
}

fn find_op_outside_quotes(s: &str, op: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let opb = op.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut depth = 0usize;
    let mut case_depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
        } else if in_double {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_double = false;
            }
        } else {
            match b {
                b'\'' => in_single = true,
                b'"' => in_double = true,
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ if depth == 0 && case_depth == 0 => {
                    if i + opb.len() <= bytes.len() && &bytes[i..i + opb.len()] == opb {
                        let prev = (i > 0).then(|| bytes[i - 1]);
                        let next = bytes.get(i + opb.len()).copied();
                        let part_of_longer = match op {
                            "=" => matches!(prev, Some(b'<' | b'>' | b'!')),
                            "<" => matches!(next, Some(b'=' | b'>')),
                            ">" => matches!(prev, Some(b'<')) || matches!(next, Some(b'=')),
                            _ => false,
                        };
                        if !part_of_longer {
                            return Some(i);
                        }
                    } else if let Some(end) = update_case_depth(bytes, i, &mut case_depth) {
                        i = end;
                        continue;
                    }
                }
                _ if depth == 0 => {
                    if let Some(end) = update_case_depth(bytes, i, &mut case_depth) {
                        i = end;
                        continue;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn split_statements(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = script.chars().peekable();
    while let Some(c) = chars.next() {
        if in_single {
            cur.push(c);
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    if let Some(esc) = chars.next() {
                        cur.push(esc);
                    }
                } else {
                    in_single = false;
                }
            }
        } else if in_double {
            cur.push(c);
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    if let Some(esc) = chars.next() {
                        cur.push(esc);
                    }
                } else {
                    in_double = false;
                }
            }
        } else {
            match c {
                '\'' => {
                    in_single = true;
                    cur.push(c);
                }
                '"' => {
                    in_double = true;
                    cur.push(c);
                }
                ';' => out.push(std::mem::take(&mut cur)),
                _ => cur.push(c),
            }
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

fn split_top_level_outside_quotes(s: &str, delim: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if in_single {
            cur.push(c);
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    if let Some(esc) = chars.next() {
                        cur.push(esc);
                    }
                } else {
                    in_single = false;
                }
            }
        } else if in_double {
            cur.push(c);
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    if let Some(esc) = chars.next() {
                        cur.push(esc);
                    }
                } else {
                    in_double = false;
                }
            }
        } else if c == '\'' {
            in_single = true;
            cur.push(c);
        } else if c == '"' {
            in_double = true;
            cur.push(c);
        } else if c == '(' {
            depth += 1;
            cur.push(c);
        } else if c == ')' {
            depth = depth.saturating_sub(1);
            cur.push(c);
        } else if c == delim && depth == 0 {
            parts.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    if !cur.trim().is_empty() {
        parts.push(cur);
    }
    parts
}

/// Splits a SQL spec string on whitespace while preserving quoted strings.
fn split_sql_tokens(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if in_single {
            cur.push(c);
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    if let Some(esc) = chars.next() {
                        cur.push(esc);
                    }
                } else {
                    in_single = false;
                }
            }
        } else if in_double {
            cur.push(c);
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    if let Some(esc) = chars.next() {
                        cur.push(esc);
                    }
                } else {
                    in_double = false;
                }
            }
        } else if c == '\'' {
            in_single = true;
            cur.push(c);
        } else if c == '"' {
            in_double = true;
            cur.push(c);
        } else if c.is_whitespace() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn has_word(tokens: &[String], word: &str) -> bool {
    tokens.iter().any(|t| t.eq_ignore_ascii_case(word))
}

fn has_word_seq(tokens: &[String], seq: &[&str]) -> bool {
    if seq.is_empty() || tokens.len() < seq.len() {
        return false;
    }
    tokens.windows(seq.len()).any(|w| {
        w.iter()
            .zip(seq.iter())
            .all(|(t, s)| t.eq_ignore_ascii_case(s))
    })
}

fn parse_default_token(tokens: &[String]) -> Option<String> {
    let idx = tokens
        .iter()
        .position(|t| t.eq_ignore_ascii_case("DEFAULT"))?;
    tokens.get(idx + 1).cloned()
}

fn parse_paren_list(s: &str) -> Result<Option<Vec<String>>> {
    let t = s.trim();
    if !t.starts_with('(') {
        return Ok(None);
    }
    let close = find_char_outside_quotes(t, ')')
        .ok_or_else(|| VellumError::Database(format!("Missing ')' in '{t}'")))?;
    if close == 0 {
        return Err(VellumError::Database(format!(
            "Mismatched parentheses in '{t}'"
        )));
    }
    let items = split_top_level_outside_quotes(&t[1..close], ',')
        .into_iter()
        .map(|c| unquote_ident(&c))
        .collect();
    Ok(Some(items))
}

fn parse_references(part: &str) -> Result<Option<ForeignKey>> {
    let Some((_, ref_end)) = find_keyword_span_ci_outside_quotes(part, "REFERENCES") else {
        return Ok(None);
    };
    let rest = part[ref_end..].trim();
    let open = find_char_outside_quotes(rest, '(')
        .ok_or_else(|| VellumError::Database("Missing '(' in REFERENCES clause".into()))?;
    let close = find_char_outside_quotes(rest, ')')
        .ok_or_else(|| VellumError::Database("Missing ')' in REFERENCES clause".into()))?;
    if close <= open {
        return Err(VellumError::Database(
            "Mismatched parentheses in REFERENCES clause".into(),
        ));
    }
    Ok(Some(ForeignKey {
        table: unquote_ident(&rest[..open]),
        column: unquote_ident(&rest[open + 1..close]),
    }))
}

fn strip_outer_parens(s: &str) -> &str {
    let mut cur = s.trim();
    loop {
        if !(cur.starts_with('(') && cur.ends_with(')')) {
            break;
        }
        let mut depth = 0usize;
        let mut in_single = false;
        let mut in_double = false;
        let mut wraps_all = true;
        let mut iter = cur.char_indices().peekable();
        while let Some((idx, c)) = iter.next() {
            if in_single {
                if c == '\'' {
                    if iter.peek().is_some_and(|&(_, nc)| nc == '\'') {
                        iter.next();
                    } else {
                        in_single = false;
                    }
                }
            } else if in_double {
                if c == '"' {
                    if iter.peek().is_some_and(|&(_, nc)| nc == '"') {
                        iter.next();
                    } else {
                        in_double = false;
                    }
                }
            } else if c == '\'' {
                in_single = true;
            } else if c == '"' {
                in_double = true;
            } else if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth = depth.saturating_sub(1);
                if depth == 0 && idx + 1 < cur.len() {
                    wraps_all = false;
                    break;
                }
            }
        }
        if wraps_all && depth == 0 {
            cur = cur[1..cur.len() - 1].trim();
        } else {
            break;
        }
    }
    cur
}

/// Splits on top-level `AND`, skipping `BETWEEN ... AND ...` and `CASE ... END`.
fn split_top_level_and(cond: &str) -> Option<(&str, &str)> {
    let bytes = cond.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut depth = 0usize;
    let mut case_depth = 0usize;
    let mut skip_next_and = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
        } else if in_double {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_double = false;
            }
        } else {
            match b {
                b'\'' => in_single = true,
                b'"' => in_double = true,
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ if depth == 0 && case_depth == 0 => {
                    if let Some(end) = update_case_depth(bytes, i, &mut case_depth) {
                        i = end;
                        continue;
                    }
                    if let Some(end) = match_words_ci_at(bytes, i, &["BETWEEN"]) {
                        skip_next_and = true;
                        i = end;
                        continue;
                    }
                    if let Some(end) = match_words_ci_at(bytes, i, &["AND"]) {
                        if skip_next_and {
                            skip_next_and = false;
                            i = end;
                            continue;
                        }
                        return Some((cond[..i].trim(), cond[end..].trim()));
                    }
                }
                _ if depth == 0 => {
                    if let Some(end) = update_case_depth(bytes, i, &mut case_depth) {
                        i = end;
                        continue;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// O(n*m) SQL `LIKE` pattern matcher supporting arbitrary `%` (0+ chars) and `_` (1 char).
fn like_match(text: &str, pattern: &str) -> bool {
    let tc: Vec<char> = text.chars().collect();
    let pc: Vec<char> = pattern.chars().collect();
    let m = pc.len();
    let mut prev = vec![false; m + 1];
    let mut cur = vec![false; m + 1];
    prev[0] = true;
    for j in 0..m {
        if pc[j] == '%' {
            prev[j + 1] = prev[j];
        }
    }
    for &tch in &tc {
        cur[0] = false;
        for j in 0..m {
            cur[j + 1] = match pc[j] {
                '%' => prev[j + 1] || cur[j],
                '_' => prev[j],
                pch => prev[j] && pch == tch,
            };
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[m]
}

fn eval_where(
    db: Option<&Database>,
    table: &Table,
    qmap: &[String],
    row: &[Value],
    cond: &str,
    subq_cache: &mut SubqueryCache,
    depth: usize,
) -> Result<bool> {
    let cond = strip_outer_parens(cond);
    if cond.is_empty() {
        return Err(VellumError::Database("Empty WHERE condition".into()));
    }
    if let Some((or_s, or_e)) = find_keyword_span_ci_outside_quotes(cond, "OR") {
        let lhs = eval_where(db, table, qmap, row, &cond[..or_s], subq_cache, depth)?;
        if lhs {
            return Ok(true);
        }
        return eval_where(db, table, qmap, row, &cond[or_e..], subq_cache, depth);
    }
    if let Some((lhs, rhs)) = split_top_level_and(cond) {
        if !eval_where(db, table, qmap, row, lhs, subq_cache, depth)? {
            return Ok(false);
        }
        return eval_where(db, table, qmap, row, rhs, subq_cache, depth);
    }
    if let Some(inner) = strip_leading_kw(cond, "NOT") {
        return Ok(!eval_where(db, table, qmap, row, inner, subq_cache, depth)?);
    }
    // EXISTS (SELECT ...)
    if let Some(rest) = strip_leading_kw(cond, "EXISTS") {
        let inner = strip_outer_parens(rest);
        let sub_sql = strip_leading_kw(inner, "SELECT")
            .ok_or_else(|| VellumError::Database("EXISTS requires a SELECT subquery".into()))?;
        let db_ref =
            db.ok_or_else(|| VellumError::Database("EXISTS requires database context".into()))?;
        let res = exec_cached_subquery(db_ref, sub_sql, subq_cache, depth)?;
        return Ok(!res.rows.is_empty());
    }
    if let Some((pos, _)) = find_keyword_span_ci_outside_quotes(cond, "IS NOT NULL") {
        let lhs = cond[..pos].trim().to_ascii_lowercase();
        let ci = find_col_idx(table, qmap, &lhs)
            .ok_or_else(|| VellumError::Database(format!("Unknown column '{lhs}' in WHERE")))?;
        return Ok(!matches!(row.get(ci), Some(Value::Null) | None));
    }
    if let Some((pos, _)) = find_keyword_span_ci_outside_quotes(cond, "IS NULL") {
        let lhs = cond[..pos].trim().to_ascii_lowercase();
        let ci = find_col_idx(table, qmap, &lhs)
            .ok_or_else(|| VellumError::Database(format!("Unknown column '{lhs}' in WHERE")))?;
        return Ok(matches!(row.get(ci), Some(Value::Null) | None));
    }
    if let Some((neg, bs, be)) = find_keyword_span_ci_outside_quotes(cond, "NOT BETWEEN")
        .map(|(s, e)| (true, s, e))
        .or_else(|| {
            find_keyword_span_ci_outside_quotes(cond, "BETWEEN").map(|(s, e)| (false, s, e))
        })
    {
        let lhs = cond[..bs].trim().to_ascii_lowercase();
        let rest = cond[be..].trim();
        let (and_s, and_e) = find_keyword_span_ci_outside_quotes(rest, "AND")
            .ok_or_else(|| VellumError::Database("BETWEEN requires AND".into()))?;
        let ci = find_col_idx(table, qmap, &lhs)
            .ok_or_else(|| VellumError::Database(format!("Unknown column '{lhs}' in WHERE")))?;
        let lv = row.get(ci).unwrap_or(&Value::Null);
        let lo = parse_sql_value(&rest[..and_s], &table.columns[ci].col_type);
        let hi = parse_sql_value(&rest[and_e..], &table.columns[ci].col_type);
        if matches!(lv, Value::Null) || matches!(lo, Value::Null) || matches!(hi, Value::Null) {
            return Ok(false);
        }
        let in_range = sql_cmp(lv, &lo).is_some_and(|o| o != Ordering::Less)
            && sql_cmp(lv, &hi).is_some_and(|o| o != Ordering::Greater);
        return Ok(if neg { !in_range } else { in_range });
    }
    if let Some((neg, pos, end)) = find_keyword_span_ci_outside_quotes(cond, "NOT IN")
        .map(|(s, e)| (true, s, e))
        .or_else(|| find_keyword_span_ci_outside_quotes(cond, "IN").map(|(s, e)| (false, s, e)))
    {
        let lhs = cond[..pos].trim().to_ascii_lowercase();
        let rest = cond[end..].trim();
        let open = find_char_outside_quotes(rest, '(')
            .ok_or_else(|| VellumError::Database("IN requires '('".into()))?;
        let close = rfind_char_outside_quotes(rest, ')')
            .ok_or_else(|| VellumError::Database("IN requires ')'".into()))?;
        if close <= open {
            return Err(VellumError::Database("Mismatched parentheses in IN".into()));
        }
        let ci = find_col_idx(table, qmap, &lhs)
            .ok_or_else(|| VellumError::Database(format!("Unknown column '{lhs}' in WHERE")))?;
        let lv = row.get(ci).unwrap_or(&Value::Null);
        if matches!(lv, Value::Null) {
            return Ok(false);
        }
        let inside = rest[open + 1..close].trim();
        let found = if let Some(sub_sql) = strip_leading_kw(inside, "SELECT") {
            let db_ref =
                db.ok_or_else(|| VellumError::Database("IN subquery requires db context".into()))?;
            let sub_key = sub_sql.trim().to_string();
            if !subq_cache.in_sets.contains_key(&sub_key) {
                let res = exec_cached_subquery(db_ref, &sub_key, subq_cache, depth)?;
                let mut vals = Vec::with_capacity(res.rows.len());
                let mut set = HashSet::with_capacity(res.rows.len());
                for r in &res.rows {
                    if let Some(v) = r.first()
                        && !matches!(v, Value::Null)
                    {
                        set.insert(GroupKey::from_value(v));
                        vals.push(v.clone());
                    }
                }
                subq_cache.in_sets.insert(sub_key.clone(), (vals, set));
            }
            let (vals, set) = subq_cache
                .in_sets
                .get(&sub_key)
                .expect("in_set just inserted");
            if set.contains(&GroupKey::from_value(lv)) {
                true
            } else {
                // Fallback for cross-type numeric / case-insensitive text comparisons.
                vals.iter()
                    .any(|rv| sql_cmp(lv, rv) == Some(Ordering::Equal))
            }
        } else {
            split_top_level_outside_quotes(inside, ',')
                .iter()
                .any(|item| {
                    let rv = parse_sql_value(item, &table.columns[ci].col_type);
                    sql_cmp(lv, &rv) == Some(Ordering::Equal)
                })
        };
        return Ok(if neg { !found } else { found });
    }
    if let Some((neg, pos, end)) = find_keyword_span_ci_outside_quotes(cond, "NOT LIKE")
        .map(|(s, e)| (true, s, e))
        .or_else(|| find_keyword_span_ci_outside_quotes(cond, "LIKE").map(|(s, e)| (false, s, e)))
    {
        let lhs = cond[..pos].trim().to_ascii_lowercase();
        let ci = find_col_idx(table, qmap, &lhs)
            .ok_or_else(|| VellumError::Database(format!("Unknown column '{lhs}' in WHERE")))?;
        let lv = row.get(ci).unwrap_or(&Value::Null);
        if matches!(lv, Value::Null) {
            return Ok(false);
        }
        let pat_val = parse_sql_value(&cond[end..], &ColumnType::Text);
        if matches!(pat_val, Value::Null) {
            return Ok(false);
        }
        let matched = like_match(
            &lv.as_display().to_lowercase(),
            &pat_val.as_display().to_lowercase(),
        );
        return Ok(if neg { !matched } else { matched });
    }
    for op in ["!=", "<>", "<=", ">=", "=", "<", ">"] {
        if let Some(pos) = find_op_outside_quotes(cond, op) {
            let lhs_raw = cond[..pos].trim();
            let rhs_raw = cond[pos + op.len()..].trim();
            let lv = if starts_with_word_ci(lhs_raw, "CASE")
                || (lhs_raw.starts_with('(') && contains_word_ci_in_parens(lhs_raw, "SELECT"))
            {
                eval_scalar_expr(db, table, qmap, row, lhs_raw, subq_cache, depth)?
            } else {
                let ci =
                    find_col_idx(table, qmap, &lhs_raw.to_ascii_lowercase()).ok_or_else(|| {
                        VellumError::Database(format!("Unknown column '{lhs_raw}' in WHERE"))
                    })?;
                row.get(ci).cloned().unwrap_or(Value::Null)
            };
            let rv = if starts_with_word_ci(rhs_raw, "CASE") {
                eval_scalar_expr(db, table, qmap, row, rhs_raw, subq_cache, depth)?
            } else if rhs_raw.starts_with('(') && rhs_raw.ends_with(')') {
                let inner = strip_outer_parens(rhs_raw);
                if let Some(sub_sql) = strip_leading_kw(inner, "SELECT") {
                    let db_ref = db.ok_or_else(|| {
                        VellumError::Database("Scalar subquery requires db context".into())
                    })?;
                    eval_scalar_subquery(db_ref, sub_sql, subq_cache, depth)?
                } else {
                    eval_scalar_expr(db, table, qmap, row, inner, subq_cache, depth)?
                }
            } else if let Some(ci) = find_col_idx(table, qmap, &lhs_raw.to_ascii_lowercase()) {
                parse_sql_value(rhs_raw, &table.columns[ci].col_type)
            } else {
                eval_scalar_expr(db, table, qmap, row, rhs_raw, subq_cache, depth)?
            };
            let Some(ord) = sql_cmp(&lv, &rv) else {
                return Ok(false);
            };
            return Ok(match op {
                "=" => ord == Ordering::Equal,
                "!=" | "<>" => ord != Ordering::Equal,
                "<" => ord == Ordering::Less,
                "<=" => ord != Ordering::Greater,
                ">" => ord == Ordering::Greater,
                ">=" => ord != Ordering::Less,
                _ => false,
            });
        }
    }
    // Standalone boolean CASE WHEN ... END in WHERE clause
    if starts_with_word_ci(cond, "CASE") {
        let val = eval_scalar_expr(db, table, qmap, row, cond, subq_cache, depth)?;
        return Ok(value_is_truthy(&val));
    }
    Err(VellumError::Database(format!(
        "Invalid or unsupported WHERE condition: '{cond}'"
    )))
}

fn eval_having_operand(
    table: &Table,
    qmap: &[String],
    rows: &[&Vec<Value>],
    gval: &Value,
    expr: &str,
) -> Result<Value> {
    let trimmed = expr.trim();
    if is_aggregate_expr(trimmed) {
        return eval_aggregate(table, qmap, rows, trimmed);
    }
    if trimmed.eq_ignore_ascii_case("null") {
        return Ok(Value::Null);
    }
    if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
        return Ok(Value::Text(
            trimmed[1..trimmed.len() - 1].replace("''", "'"),
        ));
    }
    if let Ok(i) = trimmed.parse::<i64>() {
        return Ok(Value::Integer(i));
    }
    if let Ok(f) = trimmed.parse::<f64>()
        && f.is_finite()
    {
        return Ok(Value::Real(f));
    }
    if find_col_idx(table, qmap, &trimmed.to_ascii_lowercase()).is_some() {
        return Ok(gval.clone());
    }
    Ok(Value::Text(trimmed.to_string()))
}

fn eval_having(
    table: &Table,
    qmap: &[String],
    rows: &[&Vec<Value>],
    gval: &Value,
    cond: &str,
) -> Result<bool> {
    let cond = strip_outer_parens(cond);
    if cond.is_empty() {
        return Err(VellumError::Database("Empty HAVING condition".into()));
    }
    if let Some((or_s, or_e)) = find_keyword_span_ci_outside_quotes(cond, "OR") {
        let lhs = eval_having(table, qmap, rows, gval, &cond[..or_s])?;
        if lhs {
            return Ok(true);
        }
        return eval_having(table, qmap, rows, gval, &cond[or_e..]);
    }
    if let Some((lhs, rhs)) = split_top_level_and(cond) {
        if !eval_having(table, qmap, rows, gval, lhs)? {
            return Ok(false);
        }
        return eval_having(table, qmap, rows, gval, rhs);
    }
    if let Some(inner) = strip_leading_kw(cond, "NOT") {
        return Ok(!eval_having(table, qmap, rows, gval, inner)?);
    }
    for op in ["!=", "<>", "<=", ">=", "=", "<", ">"] {
        if let Some(pos) = find_op_outside_quotes(cond, op) {
            let lv = eval_having_operand(table, qmap, rows, gval, &cond[..pos])?;
            let rv = eval_having_operand(table, qmap, rows, gval, &cond[pos + op.len()..])?;
            let Some(ord) = sql_cmp(&lv, &rv) else {
                return Ok(false);
            };
            return Ok(match op {
                "=" => ord == Ordering::Equal,
                "!=" | "<>" => ord != Ordering::Equal,
                "<" => ord == Ordering::Less,
                "<=" => ord != Ordering::Greater,
                ">" => ord == Ordering::Greater,
                ">=" => ord != Ordering::Less,
                _ => false,
            });
        }
    }
    Err(VellumError::Database(format!(
        "Invalid or unsupported HAVING condition: '{cond}'"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_join_group_by_distinct_and_transactions() {
        let mut db = Database::new("TestDB");
        db.execute_script(
            "-- Schema\n\
             /* Block comment */\n\
             CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, city TEXT);\n\
             CREATE TABLE orders (id INTEGER PRIMARY KEY, cust_id INTEGER REFERENCES customers(id), total REAL);\n\
             INSERT INTO customers VALUES (1, 'Alice', 'NYC');\n\
             INSERT INTO customers VALUES (2, 'Bob', 'NYC');\n\
             INSERT INTO customers VALUES (3, 'Carol', 'LA');\n\
             INSERT INTO orders VALUES (10, 1, 100.0);\n\
             INSERT INTO orders VALUES (11, 2, 50.0);\n\
             INSERT INTO orders VALUES (12, 1, 25.0);\n",
        )
        .unwrap();

        let joined = db
            .execute_sql("SELECT customers.name, orders.total FROM customers INNER JOIN orders ON customers.id = orders.cust_id ORDER BY orders.total DESC")
            .unwrap();
        assert_eq!(joined.rows.len(), 3);
        assert_eq!(joined.rows[0][0], Value::Text("Alice".into()));

        let left = db
            .execute_sql("SELECT customers.name, orders.total FROM customers LEFT JOIN orders ON customers.id = orders.cust_id")
            .unwrap();
        assert_eq!(left.rows.len(), 4);

        let grouped = db
            .execute_sql(
                "SELECT cust_id, SUM(total) FROM orders GROUP BY cust_id HAVING SUM(total) > 60",
            )
            .unwrap();
        assert_eq!(grouped.rows.len(), 1);
        assert_eq!(grouped.rows[0][0], Value::Integer(1));

        let distinct = db
            .execute_sql("SELECT DISTINCT city FROM customers")
            .unwrap();
        assert_eq!(distinct.rows.len(), 2);

        // Transaction rollback restores tables AND relationships.
        db.execute_sql("BEGIN").unwrap();
        db.execute_sql("INSERT INTO customers VALUES (4, 'Temp', 'SF')")
            .unwrap();
        db.execute_sql(
            "CREATE TABLE child (id INTEGER PRIMARY KEY, cid INTEGER REFERENCES customers(id))",
        )
        .unwrap();
        assert_eq!(db.relationships.len(), 2);
        db.execute_sql("ROLLBACK").unwrap();
        assert_eq!(db.get_table("customers").unwrap().rows.len(), 3);
        assert!(db.get_table("child").is_none());
        assert_eq!(db.relationships.len(), 1);

        // ALTER TABLE
        db.execute_sql("ALTER TABLE customers ADD COLUMN tier TEXT DEFAULT 'std'")
            .unwrap();
        assert_eq!(db.get_table("customers").unwrap().columns.len(), 4);
        assert_eq!(
            db.get_table("customers").unwrap().rows[0][3],
            Value::Text("std".into())
        );

        // Script round-trip
        let dump = db.export_sqlite_sql();
        let mut db2 = Database::new("Clone");
        db2.execute_script(&dump).unwrap();
        assert_eq!(db2.get_table("orders").unwrap().rows.len(), 3);
    }

    #[test]
    fn sql_in_is_null_and_fk_validation() {
        let mut db = Database::new("ValDB");
        db.execute_sql("CREATE TABLE t (id INTEGER PRIMARY KEY, tag TEXT)")
            .unwrap();
        db.execute_sql("INSERT INTO t (id, tag) VALUES (1, 'alpha')")
            .unwrap();
        db.execute_sql("INSERT INTO t (id, tag) VALUES (2, NULL)")
            .unwrap();
        db.execute_sql("INSERT INTO t (id, tag) VALUES (3, 'beta')")
            .unwrap();

        let nulls = db.execute_sql("SELECT * FROM t WHERE tag IS NULL").unwrap();
        assert_eq!(nulls.rows.len(), 1);
        let ins = db
            .execute_sql("SELECT * FROM t WHERE tag IN ('alpha', 'beta')")
            .unwrap();
        assert_eq!(ins.rows.len(), 2);
        assert!(db.execute_sql("INSERT INTO t VALUES (1, 'dup')").is_err());
        // Column count mismatch must error.
        assert!(
            db.execute_sql("INSERT INTO t (id, tag) VALUES (4)")
                .is_err()
        );
    }

    #[test]
    fn quotes_comments_where_operators_and_like() {
        let mut db = Database::new("ExprDB");
        db.execute_script(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, note TEXT, price REAL, unique_id INTEGER);\n\
             INSERT INTO items VALUES (1, 'a WHERE b -- not comment', 10.0, 7);\n\
             INSERT INTO items VALUES (2, 'alpha_beta_c', 20.0, 7);\n\
             INSERT INTO items VALUES (3, 'gamma', NULL, 8);\n",
        )
        .unwrap();

        // `unique_id` must NOT trigger UNIQUE constraint.
        assert!(!db.get_table("items").unwrap().columns[3].unique);

        let q = db
            .execute_sql("SELECT * FROM items WHERE note = 'a WHERE b -- not comment'")
            .unwrap();
        assert_eq!(q.rows.len(), 1);

        let btw = db
            .execute_sql("SELECT * FROM items WHERE price BETWEEN 5 AND 15 AND id = 1")
            .unwrap();
        assert_eq!(btw.rows.len(), 1);

        let not_q = db
            .execute_sql("SELECT * FROM items WHERE NOT (id = 1 OR id = 2)")
            .unwrap();
        assert_eq!(not_q.rows.len(), 1);
        assert_eq!(not_q.rows[0][0], Value::Integer(3));

        let like_q = db
            .execute_sql("SELECT * FROM items WHERE note LIKE 'a%b_c'")
            .unwrap();
        assert_eq!(like_q.rows.len(), 0);
        let like_q2 = db
            .execute_sql("SELECT * FROM items WHERE note LIKE 'a%beta_c'")
            .unwrap();
        assert_eq!(like_q2.rows.len(), 1);

        // Unrecognized WHERE must error instead of matching everything.
        assert!(
            db.execute_sql("SELECT * FROM items WHERE nonsense")
                .is_err()
        );

        // Malformed parens must not panic.
        assert!(db.execute_sql("CREATE TABLE bad )(").is_err());
        assert!(db.execute_sql("INSERT INTO items VALUES )(").is_err());

        // NaN/Inf rejected as Real.
        assert!(matches!(
            Value::parse_for_type("NaN", &ColumnType::Real),
            Value::Text(_)
        ));
        assert!(matches!(
            Value::parse_for_type("inf", &ColumnType::Real),
            Value::Text(_)
        ));
    }

    #[test]
    fn null_semantics_join_and_group_by_distinction() {
        let mut db = Database::new("NullDB");
        db.execute_script(
            "CREATE TABLE a (id INTEGER PRIMARY KEY, k TEXT);\n\
             CREATE TABLE b (id INTEGER PRIMARY KEY, k TEXT);\n\
             INSERT INTO a VALUES (1, NULL);\n\
             INSERT INTO a VALUES (2, '');\n\
             INSERT INTO a VALUES (3, 'x');\n\
             INSERT INTO b VALUES (10, NULL);\n\
             INSERT INTO b VALUES (11, 'x');\n",
        )
        .unwrap();

        assert_eq!(
            db.execute_sql("SELECT * FROM a WHERE k = NULL")
                .unwrap()
                .rows
                .len(),
            0
        );
        assert_eq!(
            db.execute_sql("SELECT * FROM a WHERE k <> 'x'")
                .unwrap()
                .rows
                .len(),
            1
        );
        assert_eq!(
            db.execute_sql("SELECT * FROM a WHERE k < 'z'")
                .unwrap()
                .rows
                .len(),
            2
        );

        // JOIN never matches NULL = NULL.
        let joined = db
            .execute_sql("SELECT a.id, b.id FROM a INNER JOIN b ON a.k = b.k")
            .unwrap();
        assert_eq!(joined.rows.len(), 1);
        assert_eq!(joined.rows[0][0], Value::Integer(3));

        // GROUP BY keeps NULL and empty string distinct.
        let grouped = db
            .execute_sql("SELECT k, COUNT(*) FROM a GROUP BY k")
            .unwrap();
        assert_eq!(grouped.rows.len(), 3);
    }

    #[test]
    fn update_delete_drop_fk_and_constraints() {
        let mut db = Database::new("FkDB");
        db.execute_script(
            "CREATE TABLE parents (id INTEGER PRIMARY KEY, code TEXT UNIQUE NOT NULL);\n\
             CREATE TABLE kids (id INTEGER PRIMARY KEY, pid INTEGER REFERENCES parents(id));\n\
             INSERT INTO parents VALUES (1, 'A');\n\
             INSERT INTO parents VALUES (2, 'B');\n\
             INSERT INTO kids VALUES (10, 1);\n",
        )
        .unwrap();

        // UPDATE rejects unknown col, duplicate UNIQUE, NOT NULL, bad FK.
        assert!(db.execute_sql("UPDATE parents SET missing = 'x'").is_err());
        assert!(
            db.execute_sql("UPDATE parents SET code = 'A' WHERE id = 2")
                .is_err()
        );
        assert!(
            db.execute_sql("UPDATE parents SET code = NULL WHERE id = 2")
                .is_err()
        );
        assert!(
            db.execute_sql("UPDATE kids SET pid = 999 WHERE id = 10")
                .is_err()
        );

        // DELETE and DROP enforce FK restrict.
        assert!(db.execute_sql("DELETE FROM parents WHERE id = 1").is_err());
        assert!(db.execute_sql("DROP TABLE parents").is_err());
        assert!(db.execute_sql("DELETE FROM parents WHERE id = 2").is_ok());

        // Dropping referencing table cleans up relationships.
        assert!(db.execute_sql("DROP TABLE kids").is_ok());
        assert!(db.relationships.is_empty());
    }

    #[test]
    fn script_rollback_params_csv_header_and_export_escaping() {
        let mut db = Database::new("UtilDB");
        db.execute_sql("CREATE TABLE \"my\"\"tbl\" (id INTEGER PRIMARY KEY, name TEXT NOT NULL)")
            .unwrap();
        let res = db.execute_sql_params(
            "INSERT INTO \"my\"\"tbl\" VALUES (?, ?)",
            &[Value::Integer(1), Value::Text("O'Brien ?".into())],
        );
        assert!(res.is_ok());
        let found = db
            .execute_sql_params(
                "SELECT name FROM \"my\"\"tbl\" WHERE id = ?",
                &[Value::Integer(1)],
            )
            .unwrap();
        assert_eq!(found.rows[0][0], Value::Text("O'Brien ?".into()));

        // Export escapes double quotes in identifier.
        let dump = db.export_sqlite_sql();
        assert!(dump.contains("\"my\"\"tbl\""));

        // Failing script rolls back earlier statements.
        assert!(
            db.execute_script(
                "INSERT INTO \"my\"\"tbl\" VALUES (2, 'Two');\n\
                 INSERT INTO \"my\"\"tbl\" VALUES (1, 'Dup');\n"
            )
            .is_err()
        );
        assert_eq!(db.get_table("my\"tbl").unwrap().rows.len(), 1);

        // Table::import_csv maps by header names and enforces constraints.
        let t = db.get_table_mut("my\"tbl").unwrap();
        let n = t.import_csv("name,id\nAlice,3\nBob,4\n").unwrap();
        assert_eq!(n, 2);
        assert_eq!(t.rows[1][0], Value::Integer(3));
        assert_eq!(t.rows[1][1], Value::Text("Alice".into()));
        assert!(t.import_csv("id,name\n3,Dup\n").is_err());

        // Ragged row SELECT doesn't panic.
        t.rows.push(vec![Value::Integer(99)]);
        let sel = db
            .execute_sql("SELECT id, name FROM \"my\"\"tbl\"")
            .unwrap();
        assert_eq!(sel.rows.last().unwrap()[1], Value::Null);

        // unique_table_names is sorted deterministically.
        db.execute_sql("CREATE TABLE zebra (id INTEGER PRIMARY KEY)")
            .unwrap();
        db.execute_sql("CREATE TABLE apple (id INTEGER PRIMARY KEY)")
            .unwrap();
        assert_eq!(db.unique_table_names(), vec!["apple", "my\"tbl", "zebra"]);
    }
}

#[cfg(test)]
#[path = "rdb_tests.rs"]
mod extra_tests;
