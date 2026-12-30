//! Pure-Rust relational database engine with SQLite-compatible SQL syntax,
//! primary/foreign keys, relationships, indexes, validation rules, forms,
//! reports, CSV/JSON import-export, and SQL script dump.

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
        self.columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(name))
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
        }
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

        // Validate constraints
        for (i, col) in table.columns.iter().enumerate() {
            let val = &values[i];
            if col.not_null && matches!(val, Value::Null) {
                return Err(VellumError::Validation(format!(
                    "Column '{}' cannot be NULL",
                    col.name
                )));
            }
            if (col.primary_key || col.unique) && !matches!(val, Value::Null) {
                let exists = table.rows.iter().any(|r| r.get(i) == Some(val));
                if exists {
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
                    let found = target.rows.iter().any(|r| r.get(target_col) == Some(val));
                    if !found {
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

    /// Executes a practical subset of SQL statements (CREATE TABLE, DROP TABLE,
    /// CREATE INDEX, INSERT INTO, SELECT with WHERE/ORDER BY/LIMIT/aggregates,
    /// UPDATE, DELETE).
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
        if upper.starts_with("SELECT ") {
            self.exec_select(stmt)
        } else if upper.starts_with("CREATE TABLE ") {
            self.exec_create_table(stmt)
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
        let table_name = if let Some(p) = before.find('(') {
            before[..p].trim().trim_matches('"')
        } else {
            before.trim_matches('"')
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

        let mut row = Vec::new();
        for (i, raw) in raw_vals.iter().enumerate() {
            let trimmed = raw.trim().trim_matches('\'').replace("''", "'");
            let col_type = table
                .columns
                .get(i)
                .map(|c| &c.col_type)
                .unwrap_or(&ColumnType::Text);
            if raw.trim().eq_ignore_ascii_case("null") {
                row.push(Value::Null);
            } else {
                row.push(Value::parse_for_type(&trimmed, col_type));
            }
        }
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
        let select_part = stmt[7..from_pos].trim();
        let after_from = stmt[from_pos + 6..].trim();

        let (table_name, remainder) = split_clause(after_from);
        let table_name = table_name.trim_matches('"');
        let table = self
            .get_table(table_name)
            .ok_or_else(|| VellumError::Database(format!("Table '{table_name}' not found")))?;

        let rem_upper = remainder.to_ascii_uppercase();
        let mut filtered: Vec<&Vec<Value>> = table.rows.iter().collect();

        // WHERE clause
        if let Some(where_idx) = rem_upper.find("WHERE ") {
            let cond_start = where_idx + 6;
            let cond_end = [" ORDER BY ", " LIMIT ", " GROUP BY "]
                .iter()
                .filter_map(|kw| rem_upper[cond_start..].find(kw).map(|p| cond_start + p))
                .min()
                .unwrap_or(remainder.len());
            let cond = remainder[cond_start..cond_end].trim();
            filtered.retain(|r| eval_where(table, r, cond));
        }

        // Aggregate shortcuts (COUNT(*), SUM(col), AVG(col), MIN(col), MAX(col))
        if select_part.to_ascii_uppercase().starts_with("COUNT(")
            || select_part.to_ascii_uppercase().starts_with("SUM(")
            || select_part.to_ascii_uppercase().starts_with("AVG(")
            || select_part.to_ascii_uppercase().starts_with("MIN(")
            || select_part.to_ascii_uppercase().starts_with("MAX(")
        {
            let fn_name = select_part
                .split('(')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_uppercase();
            let arg = select_part
                .find('(')
                .and_then(|o| select_part.rfind(')').map(|c| select_part[o + 1..c].trim()))
                .unwrap_or("*");
            let result_val = if fn_name == "COUNT" {
                Value::Integer(filtered.len() as i64)
            } else if let Some(ci) = table.column_index(arg) {
                let nums: Vec<f64> = filtered
                    .iter()
                    .filter_map(|r| r.get(ci).and_then(|v| v.as_f64()))
                    .collect();
                if nums.is_empty() {
                    Value::Null
                } else {
                    match fn_name.as_str() {
                        "SUM" => Value::Real(nums.iter().sum()),
                        "AVG" => Value::Real(nums.iter().sum::<f64>() / nums.len() as f64),
                        "MIN" => Value::Real(nums.into_iter().fold(f64::INFINITY, f64::min)),
                        "MAX" => Value::Real(nums.into_iter().fold(f64::NEG_INFINITY, f64::max)),
                        _ => Value::Null,
                    }
                }
            } else {
                return Err(VellumError::Database(format!("Column '{arg}' not found")));
            };
            return Ok(QueryResult {
                columns: vec![select_part.to_string()],
                rows: vec![vec![result_val]],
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
                if let Some(ci) = table.column_index(col_name.trim_matches('"')) {
                    filtered.sort_by(|a, b| {
                        let ord = a[ci].cmp_order(&b[ci]);
                        if desc { ord.reverse() } else { ord }
                    });
                }
            }
        }

        // LIMIT
        if let Some(lim_idx) = rem_upper.find("LIMIT ") {
            if let Ok(lim) = remainder[lim_idx + 6..].trim().parse::<usize>() {
                filtered.truncate(lim);
            }
        }

        // Projection
        let (out_cols, col_indices): (Vec<String>, Vec<usize>) = if select_part == "*" {
            (
                table.columns.iter().map(|c| c.name.clone()).collect(),
                (0..table.columns.len()).collect(),
            )
        } else {
            let mut names = Vec::new();
            let mut idxs = Vec::new();
            for raw in split_top_level_commas(select_part) {
                let cname = raw.trim().trim_matches('"');
                let ci = table
                    .column_index(cname)
                    .ok_or_else(|| VellumError::Database(format!("Column '{cname}' not found")))?;
                names.push(table.columns[ci].name.clone());
                idxs.push(ci);
            }
            (names, idxs)
        };

        let out_rows: Vec<Vec<Value>> = filtered
            .into_iter()
            .map(|r| {
                col_indices
                    .iter()
                    .map(|&i| r.get(i).cloned().unwrap_or(Value::Null))
                    .collect()
            })
            .collect();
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
            table.rows.retain(|r| !eval_where(&schema_clone, r, cond));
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
        let mut updates = Vec::new();
        for assign in split_top_level_commas(assignments) {
            if let Some(eq) = assign.find('=') {
                let col = assign[..eq].trim().trim_matches('"');
                let raw_val = assign[eq + 1..].trim().trim_matches('\'');
                if let Some(ci) = schema_clone.column_index(col) {
                    let v = Value::parse_for_type(raw_val, &schema_clone.columns[ci].col_type);
                    updates.push((ci, v));
                }
            }
        }
        let mut affected = 0;
        for row in &mut table.rows {
            let matches = where_cond.is_none_or(|c| eval_where(&schema_clone, row, c));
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

fn split_clause(s: &str) -> (&str, &str) {
    if let Some(sp) = s.find(char::is_whitespace) {
        (&s[..sp], s[sp..].trim())
    } else {
        (s, "")
    }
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
            ',' if !in_quote && depth == 0 => {
                parts.push(std::mem::take(&mut cur));
            }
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

fn eval_where(table: &Table, row: &[Value], cond: &str) -> bool {
    let upper = cond.to_ascii_uppercase();
    if let Some(pos) = upper.find(" AND ") {
        return eval_where(table, row, &cond[..pos]) && eval_where(table, row, &cond[pos + 5..]);
    }
    if let Some(pos) = upper.find(" OR ") {
        return eval_where(table, row, &cond[..pos]) || eval_where(table, row, &cond[pos + 4..]);
    }
    for op in ["!=", "<>", "<=", ">=", "=", "<", ">"] {
        if let Some(pos) = cond.find(op) {
            let lhs = cond[..pos].trim().trim_matches('"');
            let rhs_raw = cond[pos + op.len()..].trim().trim_matches('\'');
            let Some(ci) = table.column_index(lhs) else {
                return false;
            };
            let lv = &row[ci];
            let rv = Value::parse_for_type(rhs_raw, &table.columns[ci].col_type);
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
        let lhs = cond[..pos].trim().trim_matches('"');
        let pattern = cond[pos + 6..].trim().trim_matches('\'').to_lowercase();
        let Some(ci) = table.column_index(lhs) else {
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
    fn sql_crud_and_fk() {
        let mut db = Database::new("TestDB");
        db.execute_sql("CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL)")
            .unwrap();
        db.execute_sql(
            "CREATE TABLE orders (id INTEGER PRIMARY KEY, cust_id INTEGER REFERENCES customers(id), total REAL)",
        )
        .unwrap();
        db.execute_sql("INSERT INTO customers VALUES (1, 'Alice')")
            .unwrap();
        db.execute_sql("INSERT INTO orders VALUES (10, 1, 99.5)")
            .unwrap();
        db.execute_sql("INSERT INTO orders VALUES (11, 1, 50.5)")
            .unwrap();

        // Duplicate PK rejected
        assert!(
            db.execute_sql("INSERT INTO customers VALUES (1, 'Bob')")
                .is_err()
        );
        // Invalid FK rejected
        assert!(
            db.execute_sql("INSERT INTO orders VALUES (12, 999, 10.0)")
                .is_err()
        );

        let res = db
            .execute_sql("SELECT SUM(total) FROM orders WHERE cust_id = 1")
            .unwrap();
        assert_eq!(res.rows[0][0], Value::Real(150.0));

        let dump = db.export_sqlite_sql();
        assert!(dump.contains("CREATE TABLE \"customers\""));
        assert!(dump.contains("INSERT INTO \"orders\" VALUES (10, 1, 99.5);"));
    }
}
