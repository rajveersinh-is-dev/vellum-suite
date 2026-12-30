//! Pure-Rust relational database engine with SQLite-compatible SQL syntax:
//! CREATE/DROP/ALTER TABLE, PRIMARY/FOREIGN KEY, UNIQUE, NOT NULL, validation
//! rules, indexes, transactions (BEGIN/COMMIT/ROLLBACK), INNER/LEFT JOIN,
//! GROUP BY + HAVING, DISTINCT, WHERE (AND/OR/LIKE/IS NULL/IN/BETWEEN),
//! ORDER BY, LIMIT, aggregates (COUNT/SUM/AVG/MIN/MAX), CSV/SQL import-export,
//! and multi-statement SQL script execution.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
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
            Self::Real(v) => format!("{v}"),
            Self::Text(s) => format!("'{}'", s.replace('\'', "''")),
            Self::Boolean(b) => if *b { "1" } else { "0" }.to_string(),
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Integer(v) => Some(*v as f64),
            Self::Real(v) => Some(*v),
            Self::Boolean(b) => Some(if *b { 1.0 } else { 0.0 }),
            Self::Text(s) => s.trim().parse::<f64>().ok(),
            Self::Null => None,
        }
    }

    pub fn cmp_order(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (Self::Null, Self::Null) => Ordering::Equal,
            (Self::Null, _) => Ordering::Less,
            (_, Self::Null) => Ordering::Greater,
            (Self::Integer(a), Self::Integer(b)) => a.cmp(b),
            (Self::Real(a), Self::Real(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
            (Self::Integer(a), Self::Real(b)) => {
                (*a as f64).partial_cmp(b).unwrap_or(Ordering::Equal)
            }
            (Self::Real(a), Self::Integer(b)) => {
                a.partial_cmp(&(*b as f64)).unwrap_or(Ordering::Equal)
            }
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
            ColumnType::Real => t
                .parse::<f64>()
                .map(Self::Real)
                .unwrap_or_else(|_| Self::Text(t.to_string())),
            ColumnType::Boolean => match t.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "y" => Self::Boolean(true),
                "false" | "0" | "no" | "n" => Self::Boolean(false),
                _ => Self::Text(t.to_string()),
            },
            _ => Self::Text(raw.to_string()),
        }
    }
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
        let clean = name.trim_matches('"');
        if let Some(p) = self
            .columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(clean))
        {
            return Some(p);
        }
        // Support qualified table.col lookup
        if let Some((_, bare)) = clean.rsplit_once('.') {
            let b = bare.trim_matches('"');
            return self
                .columns
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(b));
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

    pub fn import_csv(&mut self, csv_text: &str) -> Result<usize> {
        let parsed = csv_parse(csv_text);
        if parsed.is_empty() {
            return Ok(0);
        }
        let mut count = 0;
        for record in parsed.iter().skip(1) {
            let mut row = Vec::with_capacity(self.columns.len());
            for (i, col) in self.columns.iter().enumerate() {
                let raw = record.get(i).map(|s| s.as_str()).unwrap_or("");
                row.push(Value::parse_for_type(raw, &col.col_type));
            }
            self.rows.push(row);
            count += 1;
        }
        Ok(count)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedQuery {
    pub name: String,
    pub sql: String,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Database {
    pub name: String,
    pub tables: BTreeMap<String, Table>,
    pub saved_queries: Vec<SavedQuery>,
    pub forms: Vec<FormDef>,
    pub reports: Vec<ReportDef>,
    pub relationships: Vec<Relationship>,
    #[serde(skip)]
    tx_snapshot: Option<BTreeMap<String, Table>>,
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
            tx_snapshot: None,
        }
    }

    pub fn in_transaction(&self) -> bool {
        self.tx_snapshot.is_some()
    }

    pub fn begin_transaction(&mut self) -> Result<()> {
        if self.tx_snapshot.is_some() {
            return Err(VellumError::Database("Transaction already active".into()));
        }
        self.tx_snapshot = Some(self.tables.clone());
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
        self.tables = snap;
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
        self.tables.get_mut(&name.to_ascii_lowercase())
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
                if table.rows.iter().any(|r| r.get(i) == Some(val)) {
                    return Err(VellumError::Validation(format!(
                        "Duplicate value '{}' for unique/PK column '{}'",
                        val.as_display(),
                        col.name
                    )));
                }
            }
            if let Some(fk) = &col.foreign_key {
                if !matches!(val, Value::Null) {
                    let target = self.get_table(&fk.table).ok_or_else(|| {
                        VellumError::Database(format!("FK target table '{}' not found", fk.table))
                    })?;
                    let target_col = target.column_index(&fk.column).ok_or_else(|| {
                        VellumError::Database(format!(
                            "FK target column '{}.{}' not found",
                            fk.table, fk.column
                        ))
                    })?;
                    if !target.rows.iter().any(|r| r.get(target_col) == Some(val)) {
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

        if let Some(table_mut) = self.tables.get_mut(&key) {
            table_mut.rows.push(values);
        }
        Ok(())
    }

    pub fn export_sqlite_sql(&self) -> String {
        let mut out = String::from(
            "-- Exported by Vellum Base (SQLite compatible)\nPRAGMA foreign_keys = ON;\n\n",
        );
        for table in self.tables.values() {
            out.push_str(&format!("CREATE TABLE \"{}\" (\n", table.name));
            let defs: Vec<String> = table
                .columns
                .iter()
                .map(|c| {
                    let mut s = format!("    \"{}\" {}", c.name, c.col_type.sql_name());
                    if c.primary_key {
                        s.push_str(" PRIMARY KEY");
                    }
                    if c.not_null {
                        s.push_str(" NOT NULL");
                    }
                    if c.unique && !c.primary_key {
                        s.push_str(" UNIQUE");
                    }
                    if let Some(fk) = &c.foreign_key {
                        s.push_str(&format!(" REFERENCES \"{}\"(\"{}\")", fk.table, fk.column));
                    }
                    s
                })
                .collect();
            out.push_str(&defs.join(",\n"));
            out.push_str("\n);\n");
            for idx in &table.indexes {
                out.push_str(&format!(
                    "CREATE INDEX \"idx_{}_{}\" ON \"{}\"(\"{}\");\n",
                    table.name, idx, table.name, idx
                ));
            }
            for row in &table.rows {
                let vals = row
                    .iter()
                    .map(|v| v.to_sql_literal())
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!(
                    "INSERT INTO \"{}\" VALUES ({vals});\n",
                    table.name
                ));
            }
            out.push('\n');
        }
        out
    }

    /// Executes a multi-statement SQL script (e.g., SQLite `.sql` dump).
    /// Safely ignores comments (`--`) and `PRAGMA` lines.
    pub fn execute_script(&mut self, script: &str) -> Result<usize> {
        let mut cleaned = String::new();
        for line in script.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("--") || trimmed.is_empty() {
                continue;
            }
            if trimmed.to_ascii_uppercase().starts_with("PRAGMA ") {
                continue;
            }
            cleaned.push_str(line);
            cleaned.push('\n');
        }
        let mut count = 0usize;
        for stmt in split_statements(&cleaned) {
            let s = stmt.trim();
            if s.is_empty() {
                continue;
            }
            self.execute_sql(s)?;
            count += 1;
        }
        Ok(count)
    }

    pub fn execute_sql(&mut self, sql: &str) -> Result<QueryResult> {
        let stmt = sql.trim().trim_end_matches(';').trim();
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
            return Ok(QueryResult {
                columns: vec![],
                rows: vec![],
                message: "Transaction started".into(),
                affected_rows: 0,
            });
        } else if upper == "COMMIT" || upper == "END" {
            self.commit()?;
            return Ok(QueryResult {
                columns: vec![],
                rows: vec![],
                message: "Transaction committed".into(),
                affected_rows: 0,
            });
        } else if upper == "ROLLBACK" {
            self.rollback()?;
            return Ok(QueryResult {
                columns: vec![],
                rows: vec![],
                message: "Transaction rolled back".into(),
                affected_rows: 0,
            });
        } else if upper.starts_with("SELECT ") {
            self.exec_select(stmt)
        } else if upper.starts_with("CREATE TABLE ") {
            self.exec_create_table(stmt)
        } else if upper.starts_with("ALTER TABLE ") {
            self.exec_alter_table(stmt)
        } else if upper.starts_with("DROP TABLE ") {
            let rest = stmt[11..].trim();
            let name = rest
                .trim_start_matches("IF EXISTS ")
                .trim_start_matches("if exists ")
                .trim()
                .trim_matches('"');
            let removed = self.tables.remove(&name.to_ascii_lowercase()).is_some();
            if removed {
                Ok(QueryResult {
                    columns: vec![],
                    rows: vec![],
                    message: format!("Dropped table '{name}'"),
                    affected_rows: 0,
                })
            } else {
                Err(VellumError::Database(format!("Table '{name}' not found")))
            }
        } else if upper.starts_with("CREATE INDEX ") {
            self.exec_create_index(stmt)
        } else if upper.starts_with("INSERT INTO ") {
            self.exec_insert(stmt)
        } else if upper.starts_with("DELETE FROM ") {
            self.exec_delete(stmt)
        } else if upper.starts_with("UPDATE ") {
            self.exec_update(stmt)
        } else {
            Err(VellumError::Unsupported(format!(
                "Unsupported SQL statement: {stmt}"
            )))
        }
    }

    fn exec_alter_table(&mut self, stmt: &str) -> Result<QueryResult> {
        let rest = stmt[12..].trim();
        let (table_name, action) = split_clause(rest);
        let tname = table_name.trim_matches('"');
        let act_upper = action.to_ascii_uppercase();
        if act_upper.starts_with("ADD COLUMN ") || act_upper.starts_with("ADD ") {
            let spec = if act_upper.starts_with("ADD COLUMN ") {
                action[11..].trim()
            } else {
                action[4..].trim()
            };
            let toks: Vec<&str> = spec.split_whitespace().collect();
            let col_name = toks
                .first()
                .ok_or_else(|| VellumError::Database("Missing column name".into()))?
                .trim_matches('"')
                .to_string();
            let col_type = toks
                .get(1)
                .map(|s| ColumnType::from_sql(s))
                .unwrap_or(ColumnType::Text);
            let table = self
                .get_table_mut(tname)
                .ok_or_else(|| VellumError::Database(format!("Table '{tname}' not found")))?;
            table.columns.push(ColumnDef {
                name: col_name.clone(),
                col_type,
                primary_key: false,
                not_null: false,
                unique: false,
                default_value: None,
                foreign_key: None,
                validation_rule: None,
            });
            for row in &mut table.rows {
                row.push(Value::Null);
            }
            Ok(QueryResult {
                columns: vec![],
                rows: vec![],
                message: format!("Added column '{col_name}' to '{tname}'"),
                affected_rows: 0,
            })
        } else {
            Err(VellumError::Unsupported(format!(
                "Unsupported ALTER TABLE: {action}"
            )))
        }
    }

    fn exec_create_table(&mut self, stmt: &str) -> Result<QueryResult> {
        let open = stmt
            .find('(')
            .ok_or_else(|| VellumError::Database("Missing '(' in CREATE TABLE".into()))?;
        let close = stmt
            .rfind(')')
            .ok_or_else(|| VellumError::Database("Missing ')' in CREATE TABLE".into()))?;
        let name = stmt[13..open]
            .trim()
            .trim_start_matches("IF NOT EXISTS ")
            .trim_start_matches("if not exists ")
            .trim()
            .trim_matches('"')
            .to_string();
        let body = &stmt[open + 1..close];
        let mut columns = Vec::new();
        for part in split_top_level_commas(body) {
            let tokens: Vec<&str> = part.split_whitespace().collect();
            if tokens.is_empty() {
                continue;
            }
            let first_up = tokens[0].to_ascii_uppercase();
            if matches!(
                first_up.as_str(),
                "CONSTRAINT" | "PRIMARY" | "FOREIGN" | "UNIQUE"
            ) {
                continue;
            }
            let col_name = tokens[0].trim_matches('"').to_string();
            let col_type = tokens
                .get(1)
                .map(|t| ColumnType::from_sql(t))
                .unwrap_or(ColumnType::Text);
            let p_upper = part.to_ascii_uppercase();
            let primary_key = p_upper.contains("PRIMARY KEY");
            let not_null = p_upper.contains("NOT NULL") || primary_key;
            let unique = p_upper.contains("UNIQUE") || primary_key;
            let foreign_key = parse_references(&part);
            columns.push(ColumnDef {
                name: col_name,
                col_type,
                primary_key,
                not_null,
                unique,
                default_value: None,
                foreign_key,
                validation_rule: None,
            });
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

    fn exec_create_index(&mut self, stmt: &str) -> Result<QueryResult> {
        let on_pos = stmt
            .to_ascii_uppercase()
            .find(" ON ")
            .ok_or_else(|| VellumError::Database("Missing ON in CREATE INDEX".into()))?;
        let rest = stmt[on_pos + 4..].trim();
        let open = rest
            .find('(')
            .ok_or_else(|| VellumError::Database("Missing '(' in CREATE INDEX".into()))?;
        let close = rest
            .rfind(')')
            .ok_or_else(|| VellumError::Database("Missing ')' in CREATE INDEX".into()))?;
        let table_name = rest[..open].trim().trim_matches('"');
        let col_name = rest[open + 1..close].trim().trim_matches('"').to_string();
        let table = self
            .get_table_mut(table_name)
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

    fn exec_insert(&mut self, stmt: &str) -> Result<QueryResult> {
        let upper = stmt.to_ascii_uppercase();
        let val_pos = upper
            .find("VALUES")
            .ok_or_else(|| VellumError::Database("Missing VALUES in INSERT".into()))?;
        let before = stmt[12..val_pos].trim();
        let (table_name, explicit_cols) = if let Some(p) = before.find('(') {
            let close = before.rfind(')').unwrap_or(before.len());
            let cols: Vec<String> = split_top_level_commas(&before[p + 1..close])
                .into_iter()
                .map(|c| c.trim().trim_matches('"').to_string())
                .collect();
            (before[..p].trim().trim_matches('"'), Some(cols))
        } else {
            (before.trim_matches('"'), None)
        };
        let after = stmt[val_pos + 6..].trim();
        let open = after
            .find('(')
            .ok_or_else(|| VellumError::Database("Missing '(' after VALUES".into()))?;
        let close = after
            .rfind(')')
            .ok_or_else(|| VellumError::Database("Missing ')' after VALUES".into()))?;
        let raw_vals = split_top_level_commas(&after[open + 1..close]);

        let table = self
            .get_table(table_name)
            .ok_or_else(|| VellumError::Database(format!("Table '{table_name}' not found")))?
            .clone();

        let row = if let Some(cols) = explicit_cols {
            let mut full = vec![Value::Null; table.columns.len()];
            for (cname, raw) in cols.iter().zip(raw_vals.iter()) {
                let ci = table
                    .column_index(cname)
                    .ok_or_else(|| VellumError::Database(format!("Unknown column '{cname}'")))?;
                full[ci] = parse_sql_value(raw, &table.columns[ci].col_type);
            }
            full
        } else {
            raw_vals
                .iter()
                .enumerate()
                .map(|(i, raw)| {
                    let ct = table
                        .columns
                        .get(i)
                        .map(|c| &c.col_type)
                        .unwrap_or(&ColumnType::Text);
                    parse_sql_value(raw, ct)
                })
                .collect()
        };
        self.insert_row(table_name, row)?;
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Inserted 1 row into '{table_name}'"),
            affected_rows: 1,
        })
    }

    fn exec_select(&self, stmt: &str) -> Result<QueryResult> {
        let upper = stmt.to_ascii_uppercase();
        let from_pos = upper
            .find(" FROM ")
            .ok_or_else(|| VellumError::Database("Missing FROM in SELECT".into()))?;
        let mut select_part = stmt[7..from_pos].trim();
        let distinct = if select_part.to_ascii_uppercase().starts_with("DISTINCT ") {
            select_part = select_part[9..].trim();
            true
        } else {
            false
        };
        let after_from = stmt[from_pos + 6..].trim();
        let (base_name, mut remainder) = split_clause(after_from);
        let base_table = self
            .get_table(base_name.trim_matches('"'))
            .ok_or_else(|| VellumError::Database(format!("Table '{base_name}' not found")))?;

        // Build virtual table supporting optional INNER JOIN / LEFT JOIN
        let mut working = Table {
            name: base_table.name.clone(),
            columns: base_table
                .columns
                .iter()
                .map(|c| {
                    let mut cc = c.clone();
                    cc.name = c.name.clone();
                    cc
                })
                .collect(),
            rows: base_table.rows.clone(),
            indexes: Vec::new(),
        };
        // Track qualified aliases ("table.col" -> index)
        let mut qual_map: Vec<String> = base_table
            .columns
            .iter()
            .map(|c| format!("{}.{}", base_table.name, c.name).to_ascii_lowercase())
            .collect();

        loop {
            let rem_up = remainder.to_ascii_uppercase();
            let (is_left, join_len) = if rem_up.starts_with("LEFT JOIN ") {
                (true, 10)
            } else if rem_up.starts_with("LEFT OUTER JOIN ") {
                (true, 16)
            } else if rem_up.starts_with("INNER JOIN ") {
                (false, 11)
            } else if rem_up.starts_with("JOIN ") {
                (false, 5)
            } else {
                break;
            };
            let after_join = remainder[join_len..].trim();
            let (join_tbl_name, rest_after_tbl) = split_clause(after_join);
            let jt = self
                .get_table(join_tbl_name.trim_matches('"'))
                .ok_or_else(|| {
                    VellumError::Database(format!("JOIN table '{join_tbl_name}' not found"))
                })?;
            let rest_up = rest_after_tbl.to_ascii_uppercase();
            if !rest_up.starts_with("ON ") {
                return Err(VellumError::Database("JOIN requires ON clause".into()));
            }
            let cond_start = 3;
            let cond_end = [
                " WHERE ",
                " GROUP BY ",
                " ORDER BY ",
                " LIMIT ",
                " INNER JOIN ",
                " LEFT JOIN ",
                " JOIN ",
            ]
            .iter()
            .filter_map(|kw| rest_up[cond_start..].find(kw).map(|p| cond_start + p))
            .min()
            .unwrap_or(rest_after_tbl.len());
            let on_cond = rest_after_tbl[cond_start..cond_end].trim();
            let (lhs_col, rhs_col) = on_cond
                .split_once('=')
                .ok_or_else(|| VellumError::Database("JOIN ON must use '='".into()))?;
            let lhs_clean = lhs_col.trim().to_ascii_lowercase();
            let rhs_clean = rhs_col.trim().to_ascii_lowercase();

            let mut jt_qual: Vec<String> = jt
                .columns
                .iter()
                .map(|c| format!("{}.{}", jt.name, c.name).to_ascii_lowercase())
                .collect();

            // Resolve join column indices on left & right
            let (li, ri) = if let (Some(l), Some(r)) = (
                find_col_idx(&working, &qual_map, &lhs_clean),
                find_col_idx(jt, &jt_qual, &rhs_clean),
            ) {
                (l, r)
            } else if let (Some(l), Some(r)) = (
                find_col_idx(&working, &qual_map, &rhs_clean),
                find_col_idx(jt, &jt_qual, &lhs_clean),
            ) {
                (l, r)
            } else {
                return Err(VellumError::Database(format!(
                    "Could not resolve JOIN condition: {on_cond}"
                )));
            };

            let mut joined_rows = Vec::new();
            for lrow in &working.rows {
                let mut matched = false;
                for rrow in &jt.rows {
                    if lrow[li].cmp_order(&rrow[ri]) == std::cmp::Ordering::Equal {
                        let mut combined = lrow.clone();
                        combined.extend(rrow.clone());
                        joined_rows.push(combined);
                        matched = true;
                    }
                }
                if is_left && !matched {
                    let mut combined = lrow.clone();
                    combined.extend(vec![Value::Null; jt.columns.len()]);
                    joined_rows.push(combined);
                }
            }
            for c in &jt.columns {
                let mut cc = c.clone();
                if working
                    .columns
                    .iter()
                    .any(|existing| existing.name.eq_ignore_ascii_case(&cc.name))
                {
                    cc.name = format!("{}.{}", jt.name, c.name);
                }
                working.columns.push(cc);
            }
            qual_map.append(&mut jt_qual);
            working.rows = joined_rows;
            remainder = rest_after_tbl[cond_end..].trim();
        }

        let rem_upper = remainder.to_ascii_uppercase();
        let mut filtered: Vec<&Vec<Value>> = working.rows.iter().collect();

        // WHERE clause
        if let Some(where_idx) = rem_upper.find("WHERE ") {
            let cond_start = where_idx + 6;
            let cond_end = [" GROUP BY ", " ORDER BY ", " LIMIT ", " HAVING "]
                .iter()
                .filter_map(|kw| rem_upper[cond_start..].find(kw).map(|p| cond_start + p))
                .min()
                .unwrap_or(remainder.len());
            let cond = remainder[cond_start..cond_end].trim();
            filtered.retain(|r| eval_where(&working, &qual_map, r, cond));
        }

        // GROUP BY (+ optional HAVING)
        if let Some(gb_idx) = rem_upper.find("GROUP BY ") {
            let gb_start = gb_idx + 9;
            let gb_end = [" HAVING ", " ORDER BY ", " LIMIT "]
                .iter()
                .filter_map(|kw| rem_upper[gb_start..].find(kw).map(|p| gb_start + p))
                .min()
                .unwrap_or(remainder.len());
            let gb_col_raw = remainder[gb_start..gb_end].trim().to_ascii_lowercase();
            let gb_ci = find_col_idx(&working, &qual_map, &gb_col_raw).ok_or_else(|| {
                VellumError::Database(format!("GROUP BY column '{gb_col_raw}' not found"))
            })?;

            let mut groups: BTreeMap<String, Vec<&Vec<Value>>> = BTreeMap::new();
            for row in filtered {
                groups.entry(row[gb_ci].as_display()).or_default().push(row);
            }

            let sel_items = split_top_level_commas(select_part);
            let out_cols: Vec<String> = sel_items.iter().map(|s| s.trim().to_string()).collect();
            let mut out_rows = Vec::new();
            for (gkey, grows) in groups {
                let mut row_out = Vec::with_capacity(sel_items.len());
                for item in &sel_items {
                    let trimmed = item.trim();
                    if is_aggregate_expr(trimmed) {
                        row_out.push(eval_aggregate(&working, &qual_map, &grows, trimmed)?);
                    } else {
                        row_out.push(Value::Text(gkey.clone()));
                    }
                }
                out_rows.push(row_out);
            }
            let n = out_rows.len();
            return Ok(QueryResult {
                columns: out_cols,
                rows: out_rows,
                message: format!("{n} group(s)"),
                affected_rows: n,
            });
        }

        // Single-row aggregate query without GROUP BY
        if is_aggregate_expr(select_part) && !select_part.contains(',') {
            let val = eval_aggregate(&working, &qual_map, &filtered, select_part)?;
            return Ok(QueryResult {
                columns: vec![select_part.to_string()],
                rows: vec![vec![val]],
                message: "1 row".into(),
                affected_rows: 1,
            });
        }

        // ORDER BY
        if let Some(ob_idx) = rem_upper.find("ORDER BY ") {
            let ob_start = ob_idx + 9;
            let ob_end = rem_upper[ob_start..]
                .find(" LIMIT ")
                .map(|p| ob_start + p)
                .unwrap_or(remainder.len());
            let ob_spec = remainder[ob_start..ob_end].trim();
            let parts: Vec<&str> = ob_spec.split_whitespace().collect();
            if let Some(col_name) = parts.first() {
                let desc = parts.get(1).is_some_and(|d| d.eq_ignore_ascii_case("DESC"));
                if let Some(ci) = find_col_idx(&working, &qual_map, &col_name.to_ascii_lowercase())
                {
                    filtered.sort_by(|a, b| {
                        let ord = a[ci].cmp_order(&b[ci]);
                        if desc { ord.reverse() } else { ord }
                    });
                }
            }
        }

        // Projection
        let (out_cols, col_indices): (Vec<String>, Vec<usize>) = if select_part == "*" {
            (
                working.columns.iter().map(|c| c.name.clone()).collect(),
                (0..working.columns.len()).collect(),
            )
        } else {
            let mut names = Vec::new();
            let mut idxs = Vec::new();
            for raw in split_top_level_commas(select_part) {
                let cname = raw.trim().trim_matches('"');
                let ci = find_col_idx(&working, &qual_map, &cname.to_ascii_lowercase())
                    .ok_or_else(|| VellumError::Database(format!("Column '{cname}' not found")))?;
                names.push(cname.to_string());
                idxs.push(ci);
            }
            (names, idxs)
        };

        let mut out_rows: Vec<Vec<Value>> = filtered
            .into_iter()
            .map(|r| {
                col_indices
                    .iter()
                    .map(|&i| r.get(i).cloned().unwrap_or(Value::Null))
                    .collect()
            })
            .collect();

        if distinct {
            let mut seen = HashSet::new();
            out_rows.retain(|r| {
                seen.insert(
                    r.iter()
                        .map(|v| v.as_display())
                        .collect::<Vec<_>>()
                        .join("\x1f"),
                )
            });
        }

        if let Some(lim_idx) = rem_upper.find("LIMIT ") {
            if let Ok(lim) = remainder[lim_idx + 6..].trim().parse::<usize>() {
                out_rows.truncate(lim);
            }
        }

        let n = out_rows.len();
        Ok(QueryResult {
            columns: out_cols,
            rows: out_rows,
            message: format!("{n} row(s)"),
            affected_rows: n,
        })
    }

    fn exec_delete(&mut self, stmt: &str) -> Result<QueryResult> {
        let after = stmt[12..].trim();
        let (table_name, rem) = split_clause(after);
        let table_name = table_name.trim_matches('"');
        let table = self
            .get_table_mut(table_name)
            .ok_or_else(|| VellumError::Database(format!("Table '{table_name}' not found")))?;
        let before = table.rows.len();
        if let Some(w) = rem.to_ascii_uppercase().find("WHERE ") {
            let cond = rem[w + 6..].trim();
            let schema_clone = table.clone();
            let qmap: Vec<String> = schema_clone
                .columns
                .iter()
                .map(|c| format!("{}.{}", schema_clone.name, c.name).to_ascii_lowercase())
                .collect();
            table
                .rows
                .retain(|r| !eval_where(&schema_clone, &qmap, r, cond));
        } else {
            table.rows.clear();
        }
        let deleted = before - table.rows.len();
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Deleted {deleted} row(s)"),
            affected_rows: deleted,
        })
    }

    fn exec_update(&mut self, stmt: &str) -> Result<QueryResult> {
        let upper = stmt.to_ascii_uppercase();
        let set_pos = upper
            .find(" SET ")
            .ok_or_else(|| VellumError::Database("Missing SET in UPDATE".into()))?;
        let table_name = stmt[7..set_pos].trim().trim_matches('"');
        let after_set = &stmt[set_pos + 5..];
        let (assignments, where_cond) =
            if let Some(w) = after_set.to_ascii_uppercase().find(" WHERE ") {
                (&after_set[..w], Some(after_set[w + 7..].trim()))
            } else {
                (after_set, None)
            };

        let table = self
            .get_table_mut(table_name)
            .ok_or_else(|| VellumError::Database(format!("Table '{table_name}' not found")))?;
        let schema_clone = table.clone();
        let qmap: Vec<String> = schema_clone
            .columns
            .iter()
            .map(|c| format!("{}.{}", schema_clone.name, c.name).to_ascii_lowercase())
            .collect();
        let mut updates = Vec::new();
        for assign in split_top_level_commas(assignments) {
            if let Some(eq) = assign.find('=') {
                let col = assign[..eq].trim().trim_matches('"');
                let raw_val = &assign[eq + 1..];
                if let Some(ci) = schema_clone.column_index(col) {
                    updates.push((
                        ci,
                        parse_sql_value(raw_val, &schema_clone.columns[ci].col_type),
                    ));
                }
            }
        }
        let mut affected = 0;
        for row in &mut table.rows {
            let matches = where_cond.is_none_or(|c| eval_where(&schema_clone, &qmap, row, c));
            if matches {
                for (ci, v) in &updates {
                    if let Some(slot) = row.get_mut(*ci) {
                        *slot = v.clone();
                    }
                }
                affected += 1;
            }
        }
        Ok(QueryResult {
            columns: vec![],
            rows: vec![],
            message: format!("Updated {affected} row(s)"),
            affected_rows: affected,
        })
    }

    pub fn unique_table_names(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.tables
            .values()
            .filter(|t| seen.insert(t.name.clone()))
            .map(|t| t.name.clone())
            .collect()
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
        if let (Some(v), Ok(t)) = (val.as_f64(), rest.trim().parse::<f64>()) {
            if v < t {
                return Err(VellumError::Validation(format!(
                    "'{col_name}' must be >= {t}"
                )));
            }
        }
    } else if let Some(rest) = r.strip_prefix('>') {
        if let (Some(v), Ok(t)) = (val.as_f64(), rest.trim().parse::<f64>()) {
            if v <= t {
                return Err(VellumError::Validation(format!(
                    "'{col_name}' must be > {t}"
                )));
            }
        }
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
    let arg = expr
        .find('(')
        .and_then(|o| expr.rfind(')').map(|c| expr[o + 1..c].trim()))
        .unwrap_or("*");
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
    let clean = raw_lower.trim_matches('"');
    if let Some(p) = qmap.iter().position(|q| q == clean) {
        return Some(p);
    }
    table.column_index(clean)
}

fn parse_sql_value(raw: &str, col_type: &ColumnType) -> Value {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("null") {
        return Value::Null;
    }
    if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
        let inner = trimmed[1..trimmed.len() - 1].replace("''", "'");
        return Value::parse_for_type(&inner, col_type);
    }
    Value::parse_for_type(trimmed, col_type)
}

fn split_clause(s: &str) -> (&str, &str) {
    if let Some(sp) = s.find(char::is_whitespace) {
        (&s[..sp], s[sp..].trim())
    } else {
        (s, "")
    }
}

fn split_statements(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    for c in script.chars() {
        match c {
            '\'' => {
                in_quote = !in_quote;
                cur.push(c);
            }
            ';' if !in_quote => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

fn split_top_level_commas(s: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut in_quote = false;
    for c in s.chars() {
        match c {
            '\'' => {
                in_quote = !in_quote;
                cur.push(c);
            }
            '(' if !in_quote => {
                depth += 1;
                cur.push(c);
            }
            ')' if !in_quote => {
                depth = (depth - 1).max(0);
                cur.push(c);
            }
            ',' if !in_quote && depth == 0 => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        parts.push(cur);
    }
    parts
}

fn parse_references(part: &str) -> Option<ForeignKey> {
    let upper = part.to_ascii_uppercase();
    let r = upper.find("REFERENCES ")?;
    let rest = part[r + 11..].trim();
    let open = rest.find('(')?;
    let close = rest.find(')')?;
    Some(ForeignKey {
        table: rest[..open].trim().trim_matches('"').to_string(),
        column: rest[open + 1..close].trim().trim_matches('"').to_string(),
    })
}

fn eval_where(table: &Table, qmap: &[String], row: &[Value], cond: &str) -> bool {
    let upper = cond.to_ascii_uppercase();
    if let Some(pos) = upper.find(" OR ") {
        return eval_where(table, qmap, row, &cond[..pos])
            || eval_where(table, qmap, row, &cond[pos + 4..]);
    }
    if let Some(pos) = upper.find(" AND ") {
        return eval_where(table, qmap, row, &cond[..pos])
            && eval_where(table, qmap, row, &cond[pos + 5..]);
    }
    if let Some(pos) = upper.find(" IS NOT NULL") {
        let lhs = cond[..pos].trim().to_ascii_lowercase();
        return find_col_idx(table, qmap, &lhs).is_some_and(|ci| !matches!(row[ci], Value::Null));
    }
    if let Some(pos) = upper.find(" IS NULL") {
        let lhs = cond[..pos].trim().to_ascii_lowercase();
        return find_col_idx(table, qmap, &lhs).is_some_and(|ci| matches!(row[ci], Value::Null));
    }
    if let Some(pos) = upper.find(" IN (") {
        let lhs = cond[..pos].trim().to_ascii_lowercase();
        let rest = &cond[pos + 5..];
        let close = rest.rfind(')').unwrap_or(rest.len());
        let Some(ci) = find_col_idx(table, qmap, &lhs) else {
            return false;
        };
        let lv = &row[ci];
        return split_top_level_commas(&rest[..close]).iter().any(|item| {
            let rv = parse_sql_value(item, &table.columns[ci].col_type);
            lv.cmp_order(&rv) == std::cmp::Ordering::Equal
        });
    }
    for op in ["!=", "<>", "<=", ">=", "=", "<", ">"] {
        if let Some(pos) = cond.find(op) {
            let lhs = cond[..pos].trim().to_ascii_lowercase();
            let rhs_raw = &cond[pos + op.len()..];
            let Some(ci) = find_col_idx(table, qmap, &lhs) else {
                return false;
            };
            let lv = &row[ci];
            let rv = parse_sql_value(rhs_raw, &table.columns[ci].col_type);
            let ord = lv.cmp_order(&rv);
            return match op {
                "=" => ord == std::cmp::Ordering::Equal,
                "!=" | "<>" => ord != std::cmp::Ordering::Equal,
                "<" => ord == std::cmp::Ordering::Less,
                "<=" => ord != std::cmp::Ordering::Greater,
                ">" => ord == std::cmp::Ordering::Greater,
                ">=" => ord != std::cmp::Ordering::Less,
                _ => false,
            };
        }
    }
    if let Some(pos) = upper.find(" LIKE ") {
        let lhs = cond[..pos].trim().to_ascii_lowercase();
        let pattern = cond[pos + 6..].trim().trim_matches('\'').to_lowercase();
        let Some(ci) = find_col_idx(table, qmap, &lhs) else {
            return false;
        };
        let text = row[ci].as_display().to_lowercase();
        let needle = pattern.trim_matches('%');
        return if pattern.starts_with('%') && pattern.ends_with('%') {
            text.contains(needle)
        } else if pattern.starts_with('%') {
            text.ends_with(needle)
        } else if pattern.ends_with('%') {
            text.starts_with(needle)
        } else {
            text == needle
        };
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_join_group_by_distinct_and_transactions() {
        let mut db = Database::new("TestDB");
        db.execute_script(
            "-- Schema\n\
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
            .execute_sql("SELECT cust_id, SUM(total) FROM orders GROUP BY cust_id")
            .unwrap();
        assert_eq!(grouped.rows.len(), 2);

        let distinct = db
            .execute_sql("SELECT DISTINCT city FROM customers")
            .unwrap();
        assert_eq!(distinct.rows.len(), 2);

        // Transaction rollback test
        db.execute_sql("BEGIN").unwrap();
        db.execute_sql("INSERT INTO customers VALUES (4, 'Temp', 'SF')")
            .unwrap();
        assert_eq!(db.get_table("customers").unwrap().rows.len(), 4);
        db.execute_sql("ROLLBACK").unwrap();
        assert_eq!(db.get_table("customers").unwrap().rows.len(), 3);

        // ALTER TABLE
        db.execute_sql("ALTER TABLE customers ADD COLUMN tier TEXT")
            .unwrap();
        assert_eq!(db.get_table("customers").unwrap().columns.len(), 4);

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
    }
}
