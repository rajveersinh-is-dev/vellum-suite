//! Vellum Grid spreadsheet engine: sparse cell storage, true incremental
//! dependency-graph recalculation (only recomputing affected downstream cells),
//! cycle detection (`#CIRC!`), 150+ Excel-compatible functions (math, trig, stats,
//! lookup, dynamic arrays, logical, info, financial, text, date/time), row/col
//! insert/delete with formula reference shifting, data validation, conditional
//! formatting, pivot aggregation, and XLSX/ODS/CSV/PDF export.

mod functions;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use vellum_core::{ChartKind, ChartSpec, ColorRgba, Result, VellumError, now_iso};
use vellum_formats::{
    SheetData, export_csv, export_ods, export_xlsx, import_csv, import_ods, import_xlsx,
};
use vellum_pdf::{PdfDocument, PdfFont, PdfPage};

pub type CellCoord = (usize, usize, usize); // (sheet_idx, row, col)

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CellValue {
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
    Error(String),
}

impl CellValue {
    pub fn display(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Number(n) => {
                if n.is_nan() {
                    "#NUM!".to_string()
                } else if n.is_infinite() {
                    n.to_string()
                } else if *n == 0.0 {
                    "0".to_string()
                } else if n.fract() == 0.0 && n.abs() < 1e15 {
                    format!("{}", *n as i64)
                } else {
                    let s = format!("{n:.10}");
                    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
                    if trimmed == "-0" || trimmed.is_empty() {
                        "0".to_string()
                    } else {
                        trimmed.to_string()
                    }
                }
            }
            Self::Text(s) => s.clone(),
            Self::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            Self::Error(e) => e.clone(),
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Self::Text(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NumberFormat {
    General,
    Currency,
    Percent,
    Integer,
    TwoDecimals,
    Date,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CellAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CellFormat {
    pub bold: bool,
    pub italic: bool,
    pub number_format: NumberFormat,
    #[serde(default)]
    pub align: CellAlign,
    pub bg_color: Option<ColorRgba>,
    pub fg_color: Option<ColorRgba>,
}

impl Default for CellFormat {
    fn default() -> Self {
        Self {
            bold: false,
            italic: false,
            number_format: NumberFormat::General,
            align: CellAlign::Left,
            bg_color: None,
            fg_color: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cell {
    pub raw: String,
    pub value: CellValue,
    pub format: CellFormat,
}

impl Cell {
    pub fn new(raw: impl Into<String>) -> Self {
        let raw = raw.into();
        let value = if raw.trim().is_empty() || raw.starts_with('=') {
            CellValue::Empty
        } else if let Ok(n) = raw.trim().parse::<f64>() {
            CellValue::Number(n)
        } else if raw.eq_ignore_ascii_case("true") {
            CellValue::Bool(true)
        } else if raw.eq_ignore_ascii_case("false") {
            CellValue::Bool(false)
        } else {
            CellValue::Text(raw.clone())
        };
        Self {
            raw,
            value,
            format: CellFormat::default(),
        }
    }

    pub fn formatted(&self) -> String {
        match (&self.value, self.format.number_format) {
            (CellValue::Number(n), NumberFormat::Currency) => format!("${n:.2}"),
            (CellValue::Number(n), NumberFormat::Percent) => format!("{:.1}%", n * 100.0),
            (CellValue::Number(n), NumberFormat::Integer) => format!("{}", n.round() as i64),
            (CellValue::Number(n), NumberFormat::TwoDecimals) => format!("{n:.2}"),
            _ => self.value.display(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ValidationKind {
    NumberRange { min: f64, max: f64 },
    List(Vec<String>),
    NonEmpty,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationRule {
    pub col: usize,
    pub kind: ValidationKind,
}

impl ValidationRule {
    pub fn check(&self, raw: &str) -> std::result::Result<(), String> {
        match &self.kind {
            ValidationKind::NonEmpty => {
                if raw.trim().is_empty() {
                    Err("Value cannot be empty".into())
                } else {
                    Ok(())
                }
            }
            ValidationKind::NumberRange { min, max } => {
                let n = raw
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| "Must be a number".to_string())?;
                if n < *min || n > *max {
                    Err(format!("Must be between {min} and {max}"))
                } else {
                    Ok(())
                }
            }
            ValidationKind::List(allowed) => {
                if allowed.iter().any(|a| a.eq_ignore_ascii_case(raw.trim())) {
                    Ok(())
                } else {
                    Err(format!("Must be one of: {}", allowed.join(", ")))
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConditionalRule {
    pub col: usize,
    pub op: String,
    pub threshold: String,
    pub bg_color: ColorRgba,
}

impl ConditionalRule {
    pub fn matches(&self, val: &CellValue) -> bool {
        let disp = val.display();
        match self.op.as_str() {
            "contains" => disp.to_lowercase().contains(&self.threshold.to_lowercase()),
            "=" => disp.eq_ignore_ascii_case(&self.threshold),
            op => {
                let (Some(a), Ok(b)) = (val.as_f64(), self.threshold.parse::<f64>()) else {
                    return false;
                };
                match op {
                    ">" => a > b,
                    ">=" => a >= b,
                    "<" => a < b,
                    "<=" => a <= b,
                    _ => false,
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Worksheet {
    pub name: String,
    pub cells: BTreeMap<(usize, usize), Cell>,
    pub freeze_rows: usize,
    pub freeze_cols: usize,
    pub col_widths: BTreeMap<usize, f32>,
    pub conditional_rules: Vec<ConditionalRule>,
    #[serde(default)]
    pub validation_rules: Vec<ValidationRule>,
    #[serde(default)]
    pub merged_ranges: Vec<(usize, usize, usize, usize)>,
    pub filter_text: String,
    #[serde(default)]
    pub protected: bool,
}

impl Worksheet {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            cells: BTreeMap::new(),
            freeze_rows: 1,
            freeze_cols: 0,
            col_widths: BTreeMap::new(),
            conditional_rules: Vec::new(),
            validation_rules: Vec::new(),
            merged_ranges: Vec::new(),
            filter_text: String::new(),
            protected: false,
        }
    }

    pub fn max_bounds(&self) -> (usize, usize) {
        let mut r = 0;
        let mut c = 0;
        for &(rr, cc) in self.cells.keys() {
            r = r.max(rr + 1);
            c = c.max(cc + 1);
        }
        (r, c)
    }

    pub fn get_effective_row_col_bounds(&self) -> (usize, usize) {
        let (mut r, mut c) = self.max_bounds();
        for &(r1, c1, r2, c2) in &self.merged_ranges {
            r = r.max(r1.max(r2) + 1);
            c = c.max(c1.max(c2) + 1);
        }
        (r, c)
    }

    pub fn merged_range_at(&self, r: usize, c: usize) -> Option<(usize, usize, usize, usize)> {
        self.merged_ranges
            .iter()
            .copied()
            .find(|&(r1, c1, r2, c2)| {
                let (rmin, rmax) = (r1.min(r2), r1.max(r2));
                let (cmin, cmax) = (c1.min(c2), c1.max(c2));
                r >= rmin && r <= rmax && c >= cmin && c <= cmax
            })
    }

    pub fn sort_by_column(&mut self, col: usize, ascending: bool, skip_header: bool) {
        let (rows, cols) = self.max_bounds();
        let start = if skip_header { 1 } else { 0 };
        if rows <= start {
            return;
        }
        let mut row_data: Vec<Vec<Option<Cell>>> = Vec::new();
        for r in start..rows {
            let mut row = Vec::with_capacity(cols);
            for c in 0..cols {
                row.push(self.cells.remove(&(r, c)));
            }
            row_data.push(row);
        }
        row_data.sort_by(|a, b| {
            let ca = a.get(col).and_then(|x| x.as_ref());
            let cb = b.get(col).and_then(|x| x.as_ref());
            let ord = match (ca.map(|x| &x.value), cb.map(|x| &x.value)) {
                (None | Some(CellValue::Empty), None | Some(CellValue::Empty)) => {
                    std::cmp::Ordering::Equal
                }
                (None | Some(CellValue::Empty), _) => return std::cmp::Ordering::Greater,
                (_, None | Some(CellValue::Empty)) => return std::cmp::Ordering::Less,
                (Some(va), Some(vb)) => match (va.as_f64(), vb.as_f64()) {
                    (Some(na), Some(nb)) => {
                        na.partial_cmp(&nb).unwrap_or(std::cmp::Ordering::Equal)
                    }
                    _ => va
                        .display()
                        .to_lowercase()
                        .cmp(&vb.display().to_lowercase()),
                },
            };
            if ascending { ord } else { ord.reverse() }
        });
        for (idx, row) in row_data.into_iter().enumerate() {
            for (c, cell_opt) in row.into_iter().enumerate() {
                if let Some(cell) = cell_opt {
                    self.cells.insert((start + idx, c), cell);
                }
            }
        }
    }

    pub fn to_rows(&self, min_rows: usize, min_cols: usize) -> Vec<Vec<String>> {
        let (mr, mc) = self.max_bounds();
        let rows = mr.max(min_rows);
        let cols = mc.max(min_cols);
        let mut out = vec![vec![String::new(); cols]; rows];
        for (&(r, c), cell) in &self.cells {
            if r < rows && c < cols {
                out[r][c] = if cell.raw.starts_with('=') {
                    cell.raw.clone()
                } else {
                    cell.value.display()
                };
            }
        }
        out
    }

    pub fn to_values_rows(&self, min_rows: usize, min_cols: usize) -> Vec<Vec<String>> {
        let (mr, mc) = self.get_effective_row_col_bounds();
        let rows = mr.max(min_rows);
        let cols = mc.max(min_cols);
        let mut out = vec![vec![String::new(); cols]; rows];
        for (&(r, c), cell) in &self.cells {
            if r < rows && c < cols {
                out[r][c] = cell.value.display();
            }
        }
        out
    }

    pub fn pivot_sum(
        &self,
        group_col: usize,
        value_col: usize,
        skip_header: bool,
    ) -> Vec<(String, f64)> {
        let (rows, _) = self.max_bounds();
        let start = if skip_header { 1 } else { 0 };
        let mut map: BTreeMap<String, f64> = BTreeMap::new();
        for r in start..rows {
            let key = self
                .cells
                .get(&(r, group_col))
                .map(|c| c.value.display())
                .unwrap_or_default();
            if key.is_empty() {
                continue;
            }
            let val = self
                .cells
                .get(&(r, value_col))
                .and_then(|c| c.value.as_f64())
                .unwrap_or(0.0);
            *map.entry(key).or_insert(0.0) += val;
        }
        map.into_iter().collect()
    }

    pub fn build_chart_spec(
        &self,
        label_col: usize,
        val_col: usize,
        kind: ChartKind,
        accent: ColorRgba,
    ) -> ChartSpec {
        let (rows, _) = self.max_bounds();
        let mut series = Vec::new();
        for r in 1..rows.min(24) {
            let lbl = self
                .cells
                .get(&(r, label_col))
                .map(|c| c.value.display())
                .unwrap_or_default();
            let v = self
                .cells
                .get(&(r, val_col))
                .and_then(|c| c.value.as_f64())
                .unwrap_or(0.0);
            if !lbl.is_empty() && !lbl.eq_ignore_ascii_case("total") {
                series.push((lbl, v));
            }
        }
        ChartSpec {
            title: format!("{} ({})", self.name, col_to_a1(val_col)),
            kind,
            series,
            accent,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workbook {
    pub title: String,
    pub sheets: Vec<Worksheet>,
    pub active_sheet: usize,
    pub named_ranges: BTreeMap<String, String>,
    /// Forward dependencies: formula cell -> cells it references.
    #[serde(skip)]
    deps: HashMap<CellCoord, Vec<CellCoord>>,
    /// Reverse dependencies: referenced cell -> formula cells that depend on it.
    #[serde(skip)]
    rev_deps: HashMap<CellCoord, Vec<CellCoord>>,
    #[serde(skip)]
    pub last_recalc_count: usize,
}

impl Default for Workbook {
    fn default() -> Self {
        Self::new("Untitled Workbook")
    }
}

impl Workbook {
    pub fn new(title: &str) -> Self {
        Self {
            title: title.to_string(),
            sheets: vec![Worksheet::new("Sheet1")],
            active_sheet: 0,
            named_ranges: BTreeMap::new(),
            deps: HashMap::new(),
            rev_deps: HashMap::new(),
            last_recalc_count: 0,
        }
    }

    pub fn add_sheet(&mut self, name: &str) -> usize {
        self.sheets.push(Worksheet::new(name));
        self.sheets.len() - 1
    }

    /// Sets a cell value/formula and performs **incremental recalculation**
    /// of only the edited cell and its transitive downstream dependents.
    pub fn set_cell(&mut self, sheet_idx: usize, row: usize, col: usize, raw: impl Into<String>) {
        let coord = (sheet_idx, row, col);
        let raw_str = raw.into();
        let was_formula = self
            .sheets
            .get(sheet_idx)
            .and_then(|s| s.cells.get(&(row, col)))
            .is_some_and(|c| c.raw.starts_with('='));

        if let Some(sheet) = self.sheets.get_mut(sheet_idx) {
            if raw_str.is_empty() {
                sheet.cells.remove(&(row, col));
            } else {
                sheet.cells.insert((row, col), Cell::new(raw_str.clone()));
            }
        }

        // Update dependency edges for this cell
        if was_formula || raw_str.starts_with('=') {
            self.update_cell_deps(coord, &raw_str);
        }

        // Rebuild graph if loaded from JSON without cached edges
        if self.deps.is_empty()
            && self
                .sheets
                .iter()
                .any(|s| s.cells.values().any(|c| c.raw.starts_with('=')))
        {
            self.rebuild_dependency_graph();
        }

        self.recalculate_dependents_of(coord);
    }

    /// Validates `input` against active sheet `validation_rules` for column `c`
    /// before mutating cell `(r, c)` and triggering incremental recalculation.
    pub fn set_cell_validated(&mut self, r: usize, c: usize, input: &str) -> Result<()> {
        if let Some(sheet) = self.sheets.get(self.active_sheet) {
            for rule in sheet.validation_rules.iter().filter(|rule| rule.col == c) {
                if let Err(msg) = rule.check(input) {
                    return Err(VellumError::Validation(msg));
                }
            }
        }
        self.set_cell(self.active_sheet, r, c, input);
        Ok(())
    }

    /// Sorts the active sheet by `col`, then rebuilds the dependency graph and
    /// recalculates all formulas.
    pub fn sort_active_by_column(&mut self, col: usize, ascending: bool, skip_header: bool) {
        if let Some(sheet) = self.sheets.get_mut(self.active_sheet) {
            sheet.sort_by_column(col, ascending, skip_header);
        }
        self.recalculate_all();
    }

    /// Inserts a blank row at `at_row` (0-based) on `sheet_idx`, shifting existing
    /// cells at `row >= at_row` down by 1 and rewriting formula references across
    /// all sheets (respecting `$` absolute row anchors).
    pub fn insert_row(&mut self, sheet_idx: usize, at_row: usize) {
        if sheet_idx >= self.sheets.len() {
            return;
        }
        let ws = &mut self.sheets[sheet_idx];
        let old_cells = std::mem::take(&mut ws.cells);
        for ((r, c), cell) in old_cells {
            let nr = if r >= at_row { r + 1 } else { r };
            ws.cells.insert((nr, c), cell);
        }
        for (r1, _c1, r2, _c2) in &mut ws.merged_ranges {
            if *r1 >= at_row {
                *r1 += 1;
            }
            if *r2 >= at_row {
                *r2 += 1;
            }
        }
        self.shift_all_formulas(sheet_idx, ShiftOp::InsertRow(at_row));
        self.recalculate_all();
    }

    /// Deletes row `at_row` (0-based) on `sheet_idx`, shifting cells at
    /// `row > at_row` up by 1 and rewriting formula references across all sheets
    /// (turning deleted relative references into `#REF!`).
    pub fn delete_row(&mut self, sheet_idx: usize, at_row: usize) {
        if sheet_idx >= self.sheets.len() {
            return;
        }
        let ws = &mut self.sheets[sheet_idx];
        let old_cells = std::mem::take(&mut ws.cells);
        for ((r, c), cell) in old_cells {
            if r == at_row {
                continue;
            }
            let nr = if r > at_row { r - 1 } else { r };
            ws.cells.insert((nr, c), cell);
        }
        ws.merged_ranges.retain_mut(|(r1, _c1, r2, _c2)| {
            if *r1 == at_row && *r2 == at_row {
                return false;
            }
            if *r1 > at_row {
                *r1 -= 1;
            }
            if *r2 > at_row {
                *r2 -= 1;
            }
            true
        });
        self.shift_all_formulas(sheet_idx, ShiftOp::DeleteRow(at_row));
        self.recalculate_all();
    }

    /// Inserts a blank column at `at_col` (0-based) on `sheet_idx`, shifting
    /// existing cells at `col >= at_col` right by 1 and rewriting formula
    /// references across all sheets (respecting `$` absolute column anchors).
    pub fn insert_col(&mut self, sheet_idx: usize, at_col: usize) {
        if sheet_idx >= self.sheets.len() {
            return;
        }
        let ws = &mut self.sheets[sheet_idx];
        let old_cells = std::mem::take(&mut ws.cells);
        for ((r, c), cell) in old_cells {
            let nc = if c >= at_col { c + 1 } else { c };
            ws.cells.insert((r, nc), cell);
        }
        let old_widths = std::mem::take(&mut ws.col_widths);
        for (c, w) in old_widths {
            let nc = if c >= at_col { c + 1 } else { c };
            ws.col_widths.insert(nc, w);
        }
        for (_r1, c1, _r2, c2) in &mut ws.merged_ranges {
            if *c1 >= at_col {
                *c1 += 1;
            }
            if *c2 >= at_col {
                *c2 += 1;
            }
        }
        for rule in &mut ws.validation_rules {
            if rule.col >= at_col {
                rule.col += 1;
            }
        }
        for rule in &mut ws.conditional_rules {
            if rule.col >= at_col {
                rule.col += 1;
            }
        }
        self.shift_all_formulas(sheet_idx, ShiftOp::InsertCol(at_col));
        self.recalculate_all();
    }

    /// Deletes column `at_col` (0-based) on `sheet_idx`, shifting cells at
    /// `col > at_col` left by 1 and rewriting formula references across all
    /// sheets (turning deleted relative references into `#REF!`).
    pub fn delete_col(&mut self, sheet_idx: usize, at_col: usize) {
        if sheet_idx >= self.sheets.len() {
            return;
        }
        let ws = &mut self.sheets[sheet_idx];
        let old_cells = std::mem::take(&mut ws.cells);
        for ((r, c), cell) in old_cells {
            if c == at_col {
                continue;
            }
            let nc = if c > at_col { c - 1 } else { c };
            ws.cells.insert((r, nc), cell);
        }
        let old_widths = std::mem::take(&mut ws.col_widths);
        for (c, w) in old_widths {
            if c == at_col {
                continue;
            }
            let nc = if c > at_col { c - 1 } else { c };
            ws.col_widths.insert(nc, w);
        }
        ws.merged_ranges.retain_mut(|(_r1, c1, _r2, c2)| {
            if *c1 == at_col && *c2 == at_col {
                return false;
            }
            if *c1 > at_col {
                *c1 -= 1;
            }
            if *c2 > at_col {
                *c2 -= 1;
            }
            true
        });
        ws.validation_rules.retain_mut(|rule| {
            if rule.col == at_col {
                return false;
            }
            if rule.col > at_col {
                rule.col -= 1;
            }
            true
        });
        ws.conditional_rules.retain_mut(|rule| {
            if rule.col == at_col {
                return false;
            }
            if rule.col > at_col {
                rule.col -= 1;
            }
            true
        });
        self.shift_all_formulas(sheet_idx, ShiftOp::DeleteCol(at_col));
        self.recalculate_all();
    }

    fn shift_all_formulas(&mut self, target_si: usize, op: ShiftOp) {
        let sheet_names: Vec<String> = self.sheets.iter().map(|s| s.name.clone()).collect();
        for (si, ws) in self.sheets.iter_mut().enumerate() {
            for cell in ws.cells.values_mut() {
                if let Some(formula) = cell.raw.strip_prefix('=') {
                    let shifted = shift_formula_refs(formula, &sheet_names, si, target_si, op);
                    cell.raw = format!("={shifted}");
                }
            }
        }
        let named_keys: Vec<String> = self.named_ranges.keys().cloned().collect();
        for key in named_keys {
            if let Some(expr) = self.named_ranges.get_mut(&key) {
                *expr = shift_formula_refs(expr, &sheet_names, target_si, target_si, op);
            }
        }
    }

    /// Evaluates a dynamic-array formula (`UNIQUE`, `SORT`, `FILTER`) and returns
    /// its full 2D spill grid.
    pub fn eval_formula_array(
        &self,
        sheet_idx: usize,
        formula: &str,
    ) -> std::result::Result<Vec<Vec<CellValue>>, CellValue> {
        let e = formula.trim().strip_prefix('=').unwrap_or(formula).trim();
        let Some(open) = e.find('(') else {
            return Err(CellValue::Error("#VALUE!".into()));
        };
        if open == 0 || !e.ends_with(')') || !matching_outer_parens(&e[open..]) {
            return Err(CellValue::Error("#VALUE!".into()));
        }
        let fname = e[..open].to_ascii_uppercase();
        let args = split_args(&e[open + 1..e.len() - 1]);
        let mut cache = HashMap::new();
        let mut visiting = HashSet::new();
        functions::eval_dynamic_array(
            self,
            sheet_idx,
            None,
            &fname,
            &args,
            &mut cache,
            &mut visiting,
        )
    }

    pub fn get_display(&self, sheet_idx: usize, row: usize, col: usize) -> String {
        self.sheets
            .get(sheet_idx)
            .and_then(|s| s.cells.get(&(row, col)))
            .map(|c| c.formatted())
            .unwrap_or_default()
    }

    fn update_cell_deps(&mut self, coord: CellCoord, raw: &str) {
        if let Some(old_deps) = self.deps.remove(&coord) {
            for target in old_deps {
                if let Some(list) = self.rev_deps.get_mut(&target) {
                    list.retain(|x| *x != coord);
                }
            }
        }
        if let Some(formula) = raw.strip_prefix('=') {
            let mut visited_names = HashSet::new();
            let raw_refs = self.extract_formula_refs(coord.0, formula, &mut visited_names);
            let mut seen = HashSet::with_capacity(raw_refs.len());
            let mut refs = Vec::with_capacity(raw_refs.len());
            for target in raw_refs {
                if seen.insert(target) {
                    refs.push(target);
                    let list = self.rev_deps.entry(target).or_default();
                    if !list.contains(&coord) {
                        list.push(coord);
                    }
                }
            }
            self.deps.insert(coord, refs);
        }
    }

    pub fn rebuild_dependency_graph(&mut self) {
        self.deps.clear();
        self.rev_deps.clear();
        let formulas: Vec<(CellCoord, String)> = self
            .sheets
            .iter()
            .enumerate()
            .flat_map(|(si, s)| {
                s.cells.iter().filter_map(move |(&(r, c), cell)| {
                    cell.raw
                        .starts_with('=')
                        .then(|| ((si, r, c), cell.raw.clone()))
                })
            })
            .collect();
        for (coord, raw) in formulas {
            self.update_cell_deps(coord, &raw);
        }
    }

    fn recalculate_dependents_of(&mut self, root: CellCoord) {
        let mut queue = VecDeque::new();
        let mut dirty: Vec<CellCoord> = Vec::new();
        let mut seen = HashSet::new();
        queue.push_back(root);
        seen.insert(root);

        while let Some(cur) = queue.pop_front() {
            if let Some(cell) = self
                .sheets
                .get(cur.0)
                .and_then(|s| s.cells.get(&(cur.1, cur.2)))
            {
                if cell.raw.starts_with('=') {
                    dirty.push(cur);
                }
            }
            if let Some(dependents) = self.rev_deps.get(&cur) {
                for &d in dependents {
                    if seen.insert(d) {
                        queue.push_back(d);
                    }
                }
            }
        }

        let mut cache = HashMap::new();
        let mut visiting = HashSet::new();
        for coord in &dirty {
            let val = self.eval_cell_cached(coord.0, coord.1, coord.2, &mut cache, &mut visiting);
            if let Some(cell) = self.sheets[coord.0].cells.get_mut(&(coord.1, coord.2)) {
                cell.value = val;
            }
        }
        self.last_recalc_count = dirty.len();
    }

    pub fn recalculate_all(&mut self) {
        self.rebuild_dependency_graph();
        let mut cache: HashMap<CellCoord, CellValue> = HashMap::new();
        let mut visiting: HashSet<CellCoord> = HashSet::new();
        let coords: Vec<CellCoord> = self.deps.keys().copied().collect();
        for (si, r, c) in &coords {
            let val = self.eval_cell_cached(*si, *r, *c, &mut cache, &mut visiting);
            if let Some(cell) = self.sheets[*si].cells.get_mut(&(*r, *c)) {
                cell.value = val;
            }
        }
        self.last_recalc_count = coords.len();
    }

    fn extract_formula_refs(
        &self,
        si: usize,
        formula: &str,
        visited_names: &mut HashSet<String>,
    ) -> Vec<CellCoord> {
        let mut refs = Vec::new();
        let mut tok = String::new();
        let mut in_str = false;
        let flush = |t: &str, out: &mut Vec<CellCoord>, vnames: &mut HashSet<String>| {
            if t.is_empty() {
                return;
            }
            if let Some(mapped) = self.named_ranges.get(t) {
                if vnames.insert(t.to_string()) {
                    let expanded = self.extract_formula_refs(si, mapped, vnames);
                    out.extend(expanded);
                    vnames.remove(t);
                }
                return;
            }
            if let Some((a, b)) = t.split_once(':') {
                if let (Some((s1, r1, c1)), Some((_, r2, c2))) =
                    (self.resolve_ref(si, a), self.resolve_ref(si, b))
                {
                    let total = (r1.abs_diff(r2) + 1) * (c1.abs_diff(c2) + 1);
                    if total <= 4096 {
                        for r in r1.min(r2)..=r1.max(r2) {
                            for c in c1.min(c2)..=c1.max(c2) {
                                out.push((s1, r, c));
                            }
                        }
                    }
                }
            } else if let Some(coord) = self.resolve_ref(si, t) {
                out.push(coord);
            }
        };
        for ch in formula.chars() {
            if ch == '"' {
                in_str = !in_str;
                continue;
            }
            if in_str {
                continue;
            }
            if ch.is_ascii_alphanumeric() || matches!(ch, '!' | ':' | '$' | '_' | '\'') {
                tok.push(ch);
            } else {
                flush(&tok, &mut refs, visited_names);
                tok.clear();
            }
        }
        flush(&tok, &mut refs, visited_names);
        refs
    }

    pub(crate) fn eval_cell_cached(
        &self,
        si: usize,
        r: usize,
        c: usize,
        cache: &mut HashMap<CellCoord, CellValue>,
        visiting: &mut HashSet<CellCoord>,
    ) -> CellValue {
        let key = (si, r, c);
        if let Some(v) = cache.get(&key) {
            return v.clone();
        }
        if !visiting.insert(key) {
            return CellValue::Error("#CIRC!".into());
        }
        let val = match self.sheets.get(si).and_then(|s| s.cells.get(&(r, c))) {
            None => CellValue::Empty,
            Some(cell) => {
                if let Some(formula) = cell.raw.strip_prefix('=') {
                    self.eval_expr_at(si, Some((r, c)), formula.trim(), cache, visiting)
                } else {
                    cell.value.clone()
                }
            }
        };
        visiting.remove(&key);
        cache.insert(key, val.clone());
        val
    }

    #[allow(dead_code)]
    fn eval_expr(
        &self,
        si: usize,
        expr: &str,
        cache: &mut HashMap<CellCoord, CellValue>,
        visiting: &mut HashSet<CellCoord>,
    ) -> CellValue {
        self.eval_expr_at(si, None, expr, cache, visiting)
    }

    pub(crate) fn eval_expr_at(
        &self,
        si: usize,
        cur_pos: Option<(usize, usize)>,
        expr: &str,
        cache: &mut HashMap<CellCoord, CellValue>,
        visiting: &mut HashSet<CellCoord>,
    ) -> CellValue {
        let e = expr.trim();
        if e.is_empty() {
            return CellValue::Empty;
        }
        if let Some(mapped) = self.named_ranges.get(e)
            && mapped.trim() != e
        {
            return self.eval_expr_at(si, cur_pos, mapped, cache, visiting);
        }
        if let Ok(n) = e.parse::<f64>()
            && n.is_finite()
        {
            return CellValue::Number(n);
        }
        if e.eq_ignore_ascii_case("TRUE") {
            return CellValue::Bool(true);
        }
        if e.eq_ignore_ascii_case("FALSE") {
            return CellValue::Bool(false);
        }
        if e.starts_with('#')
            && matches!(
                e,
                "#REF!" | "#DIV/0!" | "#VALUE!" | "#NAME?" | "#N/A" | "#NUM!" | "#CIRC!" | "#CALC!"
            )
        {
            return CellValue::Error(e.to_string());
        }
        if let Some(lit) = parse_string_literal(e) {
            return CellValue::Text(lit);
        }
        if let Some(open) = e.find('(')
            && open > 0
            && e.ends_with(')')
            && matching_outer_parens(&e[open..])
            && e[..open]
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
        {
            let fname = e[..open].to_ascii_uppercase();
            let args = split_args(&e[open + 1..e.len() - 1]);
            return self.eval_function(si, cur_pos, &fname, &args, cache, visiting);
        }
        if e.starts_with('(') && e.ends_with(')') && matching_outer_parens(e) {
            return self.eval_expr_at(si, cur_pos, &e[1..e.len() - 1], cache, visiting);
        }
        for (ops, right_assoc) in [
            (&["<=", ">=", "<>", "=", "<", ">"][..], false),
            (&["&"][..], false),
            (&["+", "-"][..], false),
            (&["*", "/"][..], false),
            (&["^"][..], true),
        ] {
            if let Some((lhs, op, rhs)) = split_binary_op(e, ops, right_assoc) {
                let lv = self.eval_expr_at(si, cur_pos, lhs, cache, visiting);
                if matches!(lv, CellValue::Error(_)) {
                    return lv;
                }
                let rv = self.eval_expr_at(si, cur_pos, rhs, cache, visiting);
                if matches!(rv, CellValue::Error(_)) {
                    return rv;
                }
                return apply_op(&lv, op, &rv);
            }
        }
        // Unary prefix + / - binds tighter than ^ (Excel convention: =-3^2 == 9).
        if let Some(rest) = e.strip_prefix('-') {
            let v = self.eval_expr_at(si, cur_pos, rest, cache, visiting);
            if matches!(v, CellValue::Error(_)) {
                return v;
            }
            return v
                .as_f64()
                .map(|n| CellValue::Number(if n == 0.0 { 0.0 } else { -n }))
                .unwrap_or_else(|| CellValue::Error("#VALUE!".into()));
        }
        if let Some(rest) = e.strip_prefix('+') {
            let v = self.eval_expr_at(si, cur_pos, rest, cache, visiting);
            if matches!(v, CellValue::Error(_)) {
                return v;
            }
            return v
                .as_f64()
                .map(CellValue::Number)
                .unwrap_or_else(|| CellValue::Error("#VALUE!".into()));
        }
        if let Some((target_si, r, c)) = self.resolve_ref(si, e) {
            return self.eval_cell_cached(target_si, r, c, cache, visiting);
        }
        CellValue::Error("#NAME?".into())
    }

    fn eval_function(
        &self,
        si: usize,
        cur_pos: Option<(usize, usize)>,
        name: &str,
        args: &[String],
        cache: &mut HashMap<CellCoord, CellValue>,
        visiting: &mut HashSet<CellCoord>,
    ) -> CellValue {
        macro_rules! num_arg {
            ($i:expr, $def:expr) => {
                args.get($i)
                    .map(|a| self.eval_expr_at(si, cur_pos, a, cache, visiting))
                    .and_then(|v| v.as_f64())
                    .unwrap_or($def)
            };
        }
        macro_rules! str_arg {
            ($i:expr) => {
                args.get($i)
                    .map(|a| self.eval_expr_at(si, cur_pos, a, cache, visiting).display())
                    .unwrap_or_default()
            };
        }

        match name {
            "SUM" | "AVERAGE" | "AVG" | "MIN" | "MAX" | "MEDIAN" | "STDEV" | "VAR" | "PRODUCT" => {
                let nums = self.collect_numbers(si, args, cache, visiting);
                if nums.is_empty() {
                    return CellValue::Number(0.0);
                }
                match name {
                    "SUM" => CellValue::Number(nums.iter().sum()),
                    "PRODUCT" => CellValue::Number(nums.iter().product()),
                    "AVERAGE" | "AVG" => {
                        CellValue::Number(nums.iter().sum::<f64>() / nums.len() as f64)
                    }
                    "MIN" => CellValue::Number(nums.into_iter().fold(f64::INFINITY, f64::min)),
                    "MAX" => CellValue::Number(nums.into_iter().fold(f64::NEG_INFINITY, f64::max)),
                    "MEDIAN" => {
                        let mut s = nums;
                        s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                        let m = s.len() / 2;
                        if s.len() % 2 == 1 {
                            CellValue::Number(s[m])
                        } else {
                            CellValue::Number((s[m - 1] + s[m]) / 2.0)
                        }
                    }
                    "VAR" => {
                        if nums.len() < 2 {
                            return CellValue::Number(0.0);
                        }
                        let mean = nums.iter().sum::<f64>() / nums.len() as f64;
                        CellValue::Number(
                            nums.iter().map(|x| (x - mean).powi(2)).sum::<f64>()
                                / (nums.len() as f64 - 1.0),
                        )
                    }
                    "STDEV" => {
                        if nums.len() < 2 {
                            return CellValue::Number(0.0);
                        }
                        let mean = nums.iter().sum::<f64>() / nums.len() as f64;
                        let var = nums.iter().map(|x| (x - mean).powi(2)).sum::<f64>()
                            / (nums.len() as f64 - 1.0);
                        CellValue::Number(var.sqrt())
                    }
                    _ => unreachable!(),
                }
            }
            "SUMPRODUCT" => {
                if args.is_empty() {
                    return CellValue::Error("#VALUE!".into());
                }
                let arrays: Vec<Vec<f64>> = args
                    .iter()
                    .map(|a| self.collect_numbers(si, std::slice::from_ref(a), cache, visiting))
                    .collect();
                let len = arrays[0].len();
                if arrays.iter().any(|a| a.len() != len) {
                    return CellValue::Error("#VALUE!".into());
                }
                let mut total = 0.0;
                for i in 0..len {
                    let mut prod = 1.0;
                    for a in &arrays {
                        prod *= a[i];
                    }
                    total += prod;
                }
                CellValue::Number(total)
            }
            "COUNT" => {
                CellValue::Number(self.collect_numbers(si, args, cache, visiting).len() as f64)
            }
            "COUNTA" => CellValue::Number(
                self.collect_values(si, args, cache, visiting)
                    .iter()
                    .filter(|v| !matches!(v, CellValue::Empty))
                    .count() as f64,
            ),
            "COUNTBLANK" => CellValue::Number(
                self.collect_values(si, args, cache, visiting)
                    .iter()
                    .filter(|v| matches!(v, CellValue::Empty))
                    .count() as f64,
            ),
            "COUNTIF" => {
                if args.len() < 2 {
                    return CellValue::Error("#VALUE!".into());
                }
                let vals = self.collect_values(si, &args[0..1], cache, visiting);
                let crit = str_arg!(1);
                let n = vals.iter().filter(|v| matches_criteria(v, &crit)).count();
                CellValue::Number(n as f64)
            }
            "SUMIF" => {
                if args.len() < 2 {
                    return CellValue::Error("#VALUE!".into());
                }
                let cond_vals = self.collect_values(si, &args[0..1], cache, visiting);
                let crit = str_arg!(1);
                let sum_vals = if args.len() >= 3 {
                    self.collect_values(si, &args[2..3], cache, visiting)
                } else {
                    cond_vals.clone()
                };
                let sum: f64 = cond_vals
                    .iter()
                    .zip(sum_vals.iter())
                    .filter(|(cv, _)| matches_criteria(cv, &crit))
                    .filter_map(|(_, sv)| sv.as_f64())
                    .sum();
                CellValue::Number(sum)
            }
            "AVERAGEIF" => {
                if args.len() < 2 {
                    return CellValue::Error("#VALUE!".into());
                }
                let cond_vals = self.collect_values(si, &args[0..1], cache, visiting);
                let crit = str_arg!(1);
                let avg_vals = if args.len() >= 3 {
                    self.collect_values(si, &args[2..3], cache, visiting)
                } else {
                    cond_vals.clone()
                };
                let matching: Vec<f64> = cond_vals
                    .iter()
                    .zip(avg_vals.iter())
                    .filter(|(cv, _)| matches_criteria(cv, &crit))
                    .filter_map(|(_, av)| av.as_f64())
                    .collect();
                if matching.is_empty() {
                    CellValue::Error("#DIV/0!".into())
                } else {
                    CellValue::Number(matching.iter().sum::<f64>() / matching.len() as f64)
                }
            }
            "SUMIFS" => {
                if args.len() < 3 || (args.len() - 1) % 2 != 0 {
                    return CellValue::Error("#VALUE!".into());
                }
                let sum_vals = self.collect_values(si, &args[0..1], cache, visiting);
                let mut pairs = Vec::new();
                for chunk in args[1..].chunks_exact(2) {
                    let cvals = self.collect_values(si, &chunk[0..1], cache, visiting);
                    if cvals.len() != sum_vals.len() {
                        return CellValue::Error("#VALUE!".into());
                    }
                    let crit = self.eval_expr(si, &chunk[1], cache, visiting).display();
                    pairs.push((cvals, crit));
                }
                let mut sum = 0.0;
                for (i, sv) in sum_vals.iter().enumerate() {
                    if pairs
                        .iter()
                        .all(|(cvals, crit)| matches_criteria(&cvals[i], crit))
                        && let Some(n) = sv.as_f64()
                    {
                        sum += n;
                    }
                }
                CellValue::Number(sum)
            }
            "COUNTIFS" => {
                if args.len() < 2 || args.len() % 2 != 0 {
                    return CellValue::Error("#VALUE!".into());
                }
                let mut pairs = Vec::new();
                let mut expected_len = None;
                for chunk in args.chunks_exact(2) {
                    let cvals = self.collect_values(si, &chunk[0..1], cache, visiting);
                    match expected_len {
                        None => expected_len = Some(cvals.len()),
                        Some(len) if cvals.len() != len => {
                            return CellValue::Error("#VALUE!".into());
                        }
                        _ => {}
                    }
                    let crit = self.eval_expr(si, &chunk[1], cache, visiting).display();
                    pairs.push((cvals, crit));
                }
                let len = expected_len.unwrap_or(0);
                let count = (0..len)
                    .filter(|&i| {
                        pairs
                            .iter()
                            .all(|(cvals, crit)| matches_criteria(&cvals[i], crit))
                    })
                    .count();
                CellValue::Number(count as f64)
            }
            "VLOOKUP" => {
                if args.len() < 3 {
                    return CellValue::Error("#VALUE!".into());
                }
                let needle_val = self.eval_expr(si, &args[0], cache, visiting);
                let needle = needle_val.display();
                let col_idx_raw = num_arg!(2, 0.0);
                if col_idx_raw < 1.0 {
                    return CellValue::Error("#VALUE!".into());
                }
                let col_offset = col_idx_raw as usize - 1;
                let approx = args
                    .get(3)
                    .map(|a| {
                        let v = self.eval_expr(si, a, cache, visiting);
                        match v {
                            CellValue::Bool(b) => b,
                            CellValue::Number(n) => n != 0.0,
                            _ => true,
                        }
                    })
                    .unwrap_or(true);
                if let Some((start, end)) = args[1].trim().split_once(':')
                    && let (Some((s1, r1, c1)), Some((_, r2, c2))) =
                        (self.resolve_ref(si, start), self.resolve_ref(si, end))
                {
                    let (rmin, rmax) = (r1.min(r2), r1.max(r2));
                    let (cmin, cmax) = (c1.min(c2), c1.max(c2));
                    if cmin + col_offset > cmax {
                        return CellValue::Error("#REF!".into());
                    }
                    if !approx {
                        for r in rmin..=rmax {
                            let kv = self.eval_cell_cached(s1, r, cmin, cache, visiting);
                            let matched = match (kv.as_f64(), needle_val.as_f64()) {
                                (Some(a), Some(b)) => (a - b).abs() < 1e-12,
                                _ => wildcard_match_ci(&kv.display(), &needle),
                            };
                            if matched {
                                return self.eval_cell_cached(
                                    s1,
                                    r,
                                    cmin + col_offset,
                                    cache,
                                    visiting,
                                );
                            }
                        }
                    } else {
                        let mut best_row: Option<usize> = None;
                        for r in rmin..=rmax {
                            let kv = self.eval_cell_cached(s1, r, cmin, cache, visiting);
                            let le = match (kv.as_f64(), needle_val.as_f64()) {
                                (Some(a), Some(b)) => a <= b,
                                _ => kv.display().to_lowercase() <= needle.to_lowercase(),
                            };
                            if le {
                                best_row = Some(r);
                            } else {
                                break;
                            }
                        }
                        if let Some(br) = best_row {
                            return self.eval_cell_cached(
                                s1,
                                br,
                                cmin + col_offset,
                                cache,
                                visiting,
                            );
                        }
                    }
                }
                CellValue::Error("#N/A".into())
            }
            "XLOOKUP" => {
                if args.len() < 3 {
                    return CellValue::Error("#VALUE!".into());
                }
                let needle_val = self.eval_expr(si, &args[0], cache, visiting);
                let needle = needle_val.display();
                let lookup_vals = self.collect_values(si, &args[1..2], cache, visiting);
                let return_vals = self.collect_values(si, &args[2..3], cache, visiting);
                if let Some(pos) =
                    lookup_vals
                        .iter()
                        .position(|kv| match (kv.as_f64(), needle_val.as_f64()) {
                            (Some(a), Some(b)) => (a - b).abs() < 1e-12,
                            _ => wildcard_match_ci(&kv.display(), &needle),
                        })
                {
                    return return_vals
                        .get(pos)
                        .cloned()
                        .unwrap_or_else(|| CellValue::Error("#REF!".into()));
                }
                if let Some(not_found) = args.get(3) {
                    self.eval_expr(si, not_found, cache, visiting)
                } else {
                    CellValue::Error("#N/A".into())
                }
            }
            "INDEX" => {
                if args.len() < 2 {
                    return CellValue::Error("#VALUE!".into());
                }
                let row_raw = num_arg!(1, 0.0);
                if row_raw < 1.0 {
                    return CellValue::Error("#REF!".into());
                }
                let row_idx = row_raw as usize - 1;
                if let Some((start, end)) = args[0].trim().split_once(':')
                    && let (Some((s1, r1, c1)), Some((_, r2, c2))) =
                        (self.resolve_ref(si, start), self.resolve_ref(si, end))
                {
                    let (rmin, rmax) = (r1.min(r2), r1.max(r2));
                    let (cmin, cmax) = (c1.min(c2), c1.max(c2));
                    let height = rmax - rmin + 1;
                    let width = cmax - cmin + 1;
                    if args.len() >= 3 {
                        let col_raw = num_arg!(2, 0.0);
                        if col_raw < 1.0 {
                            return CellValue::Error("#REF!".into());
                        }
                        let col_idx = col_raw as usize - 1;
                        if row_idx >= height || col_idx >= width {
                            return CellValue::Error("#REF!".into());
                        }
                        return self.eval_cell_cached(
                            s1,
                            rmin + row_idx,
                            cmin + col_idx,
                            cache,
                            visiting,
                        );
                    }
                }
                let vals = self.collect_values(si, &args[0..1], cache, visiting);
                vals.get(row_idx)
                    .cloned()
                    .unwrap_or_else(|| CellValue::Error("#REF!".into()))
            }
            "MATCH" => {
                if args.len() < 2 {
                    return CellValue::Error("#VALUE!".into());
                }
                let needle = str_arg!(0);
                let vals = self.collect_values(si, &args[1..2], cache, visiting);
                vals.iter()
                    .position(|v| v.display().eq_ignore_ascii_case(&needle))
                    .map(|i| CellValue::Number((i + 1) as f64))
                    .unwrap_or_else(|| CellValue::Error("#N/A".into()))
            }
            // Logical
            "IF" => {
                if args.len() < 2 {
                    return CellValue::Error("#VALUE!".into());
                }
                let cond = self.eval_expr(si, &args[0], cache, visiting);
                let is_true = matches!(cond, CellValue::Bool(true))
                    || matches!(cond, CellValue::Number(n) if n != 0.0);
                if is_true {
                    self.eval_expr(si, &args[1], cache, visiting)
                } else if let Some(fb) = args.get(2) {
                    self.eval_expr(si, fb, cache, visiting)
                } else {
                    CellValue::Bool(false)
                }
            }
            "IFERROR" => {
                if args.len() < 2 {
                    return CellValue::Error("#VALUE!".into());
                }
                let v = self.eval_expr(si, &args[0], cache, visiting);
                if matches!(v, CellValue::Error(_)) {
                    self.eval_expr(si, &args[1], cache, visiting)
                } else {
                    v
                }
            }
            "AND" => CellValue::Bool(args.iter().all(|a| {
                matches!(
                    self.eval_expr(si, a, cache, visiting),
                    CellValue::Bool(true)
                )
            })),
            "OR" => CellValue::Bool(args.iter().any(|a| {
                matches!(
                    self.eval_expr(si, a, cache, visiting),
                    CellValue::Bool(true)
                )
            })),
            "XOR" => {
                let c = args
                    .iter()
                    .filter(|a| {
                        matches!(
                            self.eval_expr(si, a, cache, visiting),
                            CellValue::Bool(true)
                        )
                    })
                    .count();
                CellValue::Bool(c % 2 == 1)
            }
            "NOT" => CellValue::Bool(!matches!(
                args.first().map(|a| self.eval_expr(si, a, cache, visiting)),
                Some(CellValue::Bool(true))
            )),
            "ISBLANK" => CellValue::Bool(matches!(
                args.first().map(|a| self.eval_expr(si, a, cache, visiting)),
                Some(CellValue::Empty) | None
            )),
            "ISNUMBER" => CellValue::Bool(matches!(
                args.first().map(|a| self.eval_expr(si, a, cache, visiting)),
                Some(CellValue::Number(_))
            )),
            "ISTEXT" => CellValue::Bool(matches!(
                args.first().map(|a| self.eval_expr(si, a, cache, visiting)),
                Some(CellValue::Text(_))
            )),
            // Financial
            "PMT" => {
                let rate = num_arg!(0, 0.0);
                let nper = num_arg!(1, 1.0);
                let pv = num_arg!(2, 0.0);
                let fv = num_arg!(3, 0.0);
                let pmt_type = if num_arg!(4, 0.0) != 0.0 { 1.0 } else { 0.0 };
                if nper == 0.0 {
                    CellValue::Error("#NUM!".into())
                } else if rate == 0.0 {
                    CellValue::Number(-(pv + fv) / nper)
                } else {
                    let f = (1.0 + rate).powf(nper);
                    CellValue::Number(-rate * (pv * f + fv) / ((1.0 + rate * pmt_type) * (f - 1.0)))
                }
            }
            "FV" => {
                let rate = num_arg!(0, 0.0);
                let nper = num_arg!(1, 0.0);
                let pmt = num_arg!(2, 0.0);
                let pv = num_arg!(3, 0.0);
                let pmt_type = if num_arg!(4, 0.0) != 0.0 { 1.0 } else { 0.0 };
                if rate == 0.0 {
                    CellValue::Number(-(pv + pmt * nper))
                } else {
                    let f = (1.0 + rate).powf(nper);
                    CellValue::Number(-(pv * f + pmt * (1.0 + rate * pmt_type) * (f - 1.0) / rate))
                }
            }
            "PV" => {
                let rate = num_arg!(0, 0.0);
                let nper = num_arg!(1, 0.0);
                let pmt = num_arg!(2, 0.0);
                let fv = num_arg!(3, 0.0);
                let pmt_type = if num_arg!(4, 0.0) != 0.0 { 1.0 } else { 0.0 };
                if rate == 0.0 {
                    CellValue::Number(-(fv + pmt * nper))
                } else {
                    let f = (1.0 + rate).powf(nper);
                    CellValue::Number(-(fv + pmt * (1.0 + rate * pmt_type) * (f - 1.0) / rate) / f)
                }
            }
            "NPV" => {
                let rate = num_arg!(0, 0.0);
                let flows = self.collect_numbers(si, &args[1..], cache, visiting);
                let npv: f64 = flows
                    .iter()
                    .enumerate()
                    .map(|(i, cf)| cf / (1.0 + rate).powi((i + 1) as i32))
                    .sum();
                CellValue::Number(npv)
            }
            // Math
            "ABS" => unary_num(self, si, args, cache, visiting, f64::abs),
            "SQRT" => {
                let v = num_arg!(0, -1.0);
                if v < 0.0 {
                    CellValue::Error("#NUM!".into())
                } else {
                    CellValue::Number(v.sqrt())
                }
            }
            "INT" => unary_num(self, si, args, cache, visiting, f64::floor),
            "FLOOR" => {
                let v = num_arg!(0, 0.0);
                let sig = num_arg!(1, 1.0);
                if sig == 0.0 {
                    CellValue::Error("#DIV/0!".into())
                } else {
                    CellValue::Number((v / sig).floor() * sig)
                }
            }
            "CEIL" | "CEILING" => {
                let v = num_arg!(0, 0.0);
                let sig = num_arg!(1, 1.0);
                if sig == 0.0 {
                    CellValue::Number(0.0)
                } else {
                    CellValue::Number((v / sig).ceil() * sig)
                }
            }
            "LN" => {
                let v = num_arg!(0, 0.0);
                if v <= 0.0 {
                    CellValue::Error("#NUM!".into())
                } else {
                    CellValue::Number(v.ln())
                }
            }
            "LOG" => {
                let v = num_arg!(0, 0.0);
                let base = num_arg!(1, 10.0);
                if v <= 0.0 || base <= 0.0 || base == 1.0 {
                    CellValue::Error("#NUM!".into())
                } else {
                    CellValue::Number(v.log(base))
                }
            }
            "LOG10" => {
                let v = num_arg!(0, 0.0);
                if v <= 0.0 {
                    CellValue::Error("#NUM!".into())
                } else {
                    CellValue::Number(v.log10())
                }
            }
            "EXP" => unary_num(self, si, args, cache, visiting, f64::exp),
            "PI" => CellValue::Number(std::f64::consts::PI),
            "SIGN" => unary_num(self, si, args, cache, visiting, |x| {
                if x > 0.0 {
                    1.0
                } else if x < 0.0 {
                    -1.0
                } else {
                    0.0
                }
            }),
            "ROUND" => {
                let v = num_arg!(0, 0.0);
                let mult = 10f64.powi(num_arg!(1, 0.0) as i32);
                CellValue::Number((v * mult).round() / mult)
            }
            "ROUNDUP" => {
                let v = num_arg!(0, 0.0);
                let mult = 10f64.powi(num_arg!(1, 0.0) as i32);
                let res = if v >= 0.0 {
                    (v * mult).ceil() / mult
                } else {
                    (v * mult).floor() / mult
                };
                CellValue::Number(res)
            }
            "ROUNDDOWN" => {
                let v = num_arg!(0, 0.0);
                let mult = 10f64.powi(num_arg!(1, 0.0) as i32);
                CellValue::Number((v * mult).trunc() / mult)
            }
            "POWER" => CellValue::Number(num_arg!(0, 0.0).powf(num_arg!(1, 1.0))),
            "MOD" => {
                let a = num_arg!(0, 0.0);
                let b = num_arg!(1, 0.0);
                if b == 0.0 {
                    CellValue::Error("#DIV/0!".into())
                } else {
                    CellValue::Number(a - b * (a / b).floor())
                }
            }
            // Text
            "LEN" => CellValue::Number(str_arg!(0).chars().count() as f64),
            "LENB" => CellValue::Number(str_arg!(0).len() as f64),
            "UPPER" => CellValue::Text(str_arg!(0).to_uppercase()),
            "LOWER" => CellValue::Text(str_arg!(0).to_lowercase()),
            "TRIM" => CellValue::Text(str_arg!(0).split_whitespace().collect::<Vec<_>>().join(" ")),
            "PROPER" => CellValue::Text(to_proper_case(&str_arg!(0))),
            "LEFT" => {
                let s = str_arg!(0);
                let n = num_arg!(1, 1.0).max(0.0) as usize;
                CellValue::Text(s.chars().take(n).collect())
            }
            "RIGHT" => {
                let s: Vec<char> = str_arg!(0).chars().collect();
                let n = num_arg!(1, 1.0).max(0.0) as usize;
                let start = s.len().saturating_sub(n);
                CellValue::Text(s[start..].iter().collect())
            }
            "MID" => {
                let s: Vec<char> = str_arg!(0).chars().collect();
                let start = (num_arg!(1, 1.0).max(1.0) as usize) - 1;
                let len = num_arg!(2, 0.0).max(0.0) as usize;
                CellValue::Text(s.iter().skip(start).take(len).collect())
            }
            "SUBSTITUTE" => {
                let text = str_arg!(0);
                let old = str_arg!(1);
                let new = str_arg!(2);
                if old.is_empty() {
                    return CellValue::Text(text);
                }
                if let Some(inst_arg) = args.get(3) {
                    let inst_raw = self
                        .eval_expr(si, inst_arg, cache, visiting)
                        .as_f64()
                        .unwrap_or(0.0);
                    if inst_raw < 1.0 {
                        return CellValue::Error("#VALUE!".into());
                    }
                    CellValue::Text(replace_nth(&text, &old, &new, inst_raw as usize))
                } else {
                    CellValue::Text(text.replace(&old, &new))
                }
            }
            "FIND" => {
                let needle = str_arg!(0);
                let hay = str_arg!(1);
                let start_raw = num_arg!(2, 1.0);
                if start_raw < 1.0 {
                    return CellValue::Error("#VALUE!".into());
                }
                let start_char = start_raw as usize - 1;
                let start_byte = if start_char == 0 {
                    Some(0)
                } else {
                    hay.char_indices()
                        .nth(start_char)
                        .map(|(b, _)| b)
                        .or_else(|| (start_char == hay.chars().count()).then_some(hay.len()))
                };
                match start_byte.and_then(|sb| {
                    hay[sb..]
                        .find(&needle)
                        .map(|rel| hay[sb..sb + rel].chars().count() + start_char + 1)
                }) {
                    Some(pos) => CellValue::Number(pos as f64),
                    None => CellValue::Error("#VALUE!".into()),
                }
            }
            "CONCAT" | "CONCATENATE" => CellValue::Text(
                self.collect_values(si, args, cache, visiting)
                    .into_iter()
                    .map(|v| v.display())
                    .collect(),
            ),
            "VALUE" => str_arg!(0)
                .trim()
                .parse::<f64>()
                .map(CellValue::Number)
                .unwrap_or_else(|_| CellValue::Error("#VALUE!".into())),
            // Date helpers (ISO YYYY-MM-DD)
            "TODAY" => {
                let iso = now_iso();
                let date_part = iso.get(..10).unwrap_or(&iso);
                CellValue::Text(date_part.to_string())
            }
            "DATE" => {
                if args.len() < 3 {
                    return CellValue::Error("#VALUE!".into());
                }
                let y = num_arg!(0, 1970.0) as i64;
                let m = num_arg!(1, 1.0) as i64;
                let d = num_arg!(2, 1.0) as i64;
                let days = days_from_ymd(y, m, d);
                let (ny, nm, nd) = ymd_from_days(days);
                CellValue::Text(format!("{ny:04}-{nm:02}-{nd:02}"))
            }
            "YEAR" => parse_iso_date(&str_arg!(0))
                .map(|(y, _, _)| CellValue::Number(y as f64))
                .unwrap_or_else(|| CellValue::Error("#VALUE!".into())),
            "MONTH" => parse_iso_date(&str_arg!(0))
                .map(|(_, m, _)| CellValue::Number(m as f64))
                .unwrap_or_else(|| CellValue::Error("#VALUE!".into())),
            "DAY" => parse_iso_date(&str_arg!(0))
                .map(|(_, _, d)| CellValue::Number(d as f64))
                .unwrap_or_else(|| CellValue::Error("#VALUE!".into())),
            _ => functions::eval_extended_function(self, si, cur_pos, name, args, cache, visiting)
                .unwrap_or_else(|| CellValue::Error(format!("#NAME? ({name})"))),
        }
    }

    pub(crate) fn collect_values(
        &self,
        si: usize,
        args: &[String],
        cache: &mut HashMap<CellCoord, CellValue>,
        visiting: &mut HashSet<CellCoord>,
    ) -> Vec<CellValue> {
        let mut out = Vec::new();
        for a in args {
            let trimmed = a.trim();
            if let Some((start, end)) = trimmed.split_once(':') {
                if let (Some((s1, r1, c1)), Some((_, r2, c2))) =
                    (self.resolve_ref(si, start), self.resolve_ref(si, end))
                {
                    for r in r1.min(r2)..=r1.max(r2) {
                        for c in c1.min(c2)..=c1.max(c2) {
                            out.push(self.eval_cell_cached(s1, r, c, cache, visiting));
                        }
                    }
                    continue;
                }
            }
            out.push(self.eval_expr(si, trimmed, cache, visiting));
        }
        out
    }

    pub(crate) fn collect_numbers(
        &self,
        si: usize,
        args: &[String],
        cache: &mut HashMap<CellCoord, CellValue>,
        visiting: &mut HashSet<CellCoord>,
    ) -> Vec<f64> {
        self.collect_values(si, args, cache, visiting)
            .into_iter()
            .filter_map(|v| v.as_f64())
            .collect()
    }

    pub(crate) fn resolve_ref(&self, current_si: usize, raw: &str) -> Option<CellCoord> {
        let r = raw.trim().replace('$', "");
        if let Some((sheet_part, cell_part)) = r.split_once('!') {
            let sheet_name = sheet_part.trim_matches('\'');
            let target_si = self
                .sheets
                .iter()
                .position(|s| s.name.eq_ignore_ascii_case(sheet_name))?;
            let (row, col) = parse_a1(cell_part)?;
            Some((target_si, row, col))
        } else {
            let (row, col) = parse_a1(&r)?;
            Some((current_si, row, col))
        }
    }

    pub fn export_xlsx_bytes(&self) -> Result<Vec<u8>> {
        let data: Vec<SheetData> = self
            .sheets
            .iter()
            .map(|s| SheetData {
                name: s.name.clone(),
                rows: s.to_rows(0, 0),
            })
            .collect();
        export_xlsx(&data)
    }

    pub fn import_xlsx_bytes(title: &str, bytes: &[u8]) -> Result<Self> {
        Self::from_sheet_data(title, import_xlsx(bytes)?)
    }

    pub fn export_ods_bytes(&self) -> Result<Vec<u8>> {
        let data: Vec<SheetData> = self
            .sheets
            .iter()
            .map(|s| SheetData {
                name: s.name.clone(),
                rows: s.to_rows(0, 0),
            })
            .collect();
        export_ods(&data)
    }

    pub fn import_ods_bytes(title: &str, bytes: &[u8]) -> Result<Self> {
        Self::from_sheet_data(title, import_ods(bytes)?)
    }

    fn from_sheet_data(title: &str, imported: Vec<SheetData>) -> Result<Self> {
        let mut wb = Self::new(title);
        wb.sheets.clear();
        for s in imported {
            let mut ws = Worksheet::new(&s.name);
            for (r, row) in s.rows.into_iter().enumerate() {
                for (c, val) in row.into_iter().enumerate() {
                    if !val.is_empty() {
                        ws.cells.insert((r, c), Cell::new(val));
                    }
                }
            }
            wb.sheets.push(ws);
        }
        if wb.sheets.is_empty() {
            wb.sheets.push(Worksheet::new("Sheet1"));
        }
        wb.recalculate_all();
        Ok(wb)
    }

    pub fn export_active_csv(&self) -> String {
        export_csv(&self.sheets[self.active_sheet].to_rows(0, 0))
    }

    pub fn export_active_values_csv(&self) -> String {
        export_csv(&self.sheets[self.active_sheet].to_values_rows(0, 0))
    }

    pub fn import_csv_into_active(&mut self, csv: &str) {
        let rows = import_csv(csv);
        let ws = &mut self.sheets[self.active_sheet];
        ws.cells.clear();
        for (r, row) in rows.into_iter().enumerate() {
            for (c, v) in row.into_iter().enumerate() {
                if !v.is_empty() {
                    ws.cells.insert((r, c), Cell::new(v));
                }
            }
        }
        self.recalculate_all();
    }

    pub fn to_pdf(&self) -> PdfDocument {
        let mut doc = PdfDocument::new(&self.title);
        doc.set_creator("Vellum Grid");
        for sheet in &self.sheets {
            let (rows, cols) = sheet.get_effective_row_col_bounds();
            let total_cols = cols.max(1);
            let band_size = if total_cols <= 16 { total_cols } else { 12 };
            let mut col_start = 0usize;
            while col_start < total_cols {
                let col_end = (col_start + band_size).min(total_cols);
                let show_cols = col_end - col_start;
                let font_size = if show_cols <= 10 {
                    8.5
                } else if show_cols <= 13 {
                    7.0
                } else {
                    6.0
                };
                let headers: Vec<String> = (col_start..col_end)
                    .map(|c| {
                        sheet
                            .cells
                            .get(&(0, c))
                            .map(|cell| cell.formatted())
                            .unwrap_or_else(|| col_to_a1(c))
                    })
                    .collect();
                let data_rows: Vec<Vec<String>> = (1..rows.max(1))
                    .map(|r| {
                        (col_start..col_end)
                            .map(|c| {
                                sheet
                                    .cells
                                    .get(&(r, c))
                                    .map(|cell| cell.formatted())
                                    .unwrap_or_default()
                            })
                            .collect()
                    })
                    .collect();
                let cw = 696.0 / show_cols as f32;
                let heading = if total_cols > band_size {
                    format!(
                        "{} — {} ({}–{})",
                        self.title,
                        sheet.name,
                        col_to_a1(col_start),
                        col_to_a1(col_end - 1)
                    )
                } else {
                    format!("{} — {}", self.title, sheet.name)
                };
                doc.add_paginated_table(
                    &heading,
                    &vec![cw; show_cols],
                    &headers,
                    &data_rows,
                    792.0,
                    612.0,
                    font_size,
                );
                col_start = col_end;
            }
        }
        if doc.pages.is_empty() {
            let mut p = PdfPage::new(792.0, 612.0);
            p.draw_text(
                "Empty Workbook",
                48.0,
                48.0,
                PdfFont::Helvetica,
                12.0,
                ColorRgba::BLACK,
            );
            doc.add_page(p);
        }
        doc
    }
}

pub fn col_to_a1(col: usize) -> String {
    let mut n = col + 1;
    let mut s = String::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        s.insert(0, (b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    s
}

pub fn parse_a1(addr: &str) -> Option<(usize, usize)> {
    let mut col = 0usize;
    let mut row_s = String::new();
    let mut saw_col = false;
    for ch in addr.chars() {
        if ch.is_ascii_alphabetic() {
            if !row_s.is_empty() {
                return None;
            }
            saw_col = true;
            col = col * 26 + (ch.to_ascii_uppercase() as usize - b'A' as usize + 1);
        } else if ch.is_ascii_digit() {
            row_s.push(ch);
        } else {
            return None;
        }
    }
    if !saw_col || row_s.is_empty() {
        return None;
    }
    Some((
        row_s.parse::<usize>().ok()?.checked_sub(1)?,
        col.checked_sub(1)?,
    ))
}

fn parse_iso_date(s: &str) -> Option<(i32, u32, u32)> {
    let parts: Vec<&str> = s.trim().split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    Some((
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    ))
}

#[derive(Debug, Clone, Copy)]
enum ShiftOp {
    InsertRow(usize),
    DeleteRow(usize),
    InsertCol(usize),
    DeleteCol(usize),
}

fn parse_a1_with_abs(addr: &str) -> Option<(bool, usize, bool, usize)> {
    let bytes = addr.as_bytes();
    let mut i = 0usize;
    let abs_col = if bytes.get(i) == Some(&b'$') {
        i += 1;
        true
    } else {
        false
    };
    let col_start = i;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        i += 1;
    }
    if i == col_start {
        return None;
    }
    let mut col = 0usize;
    for &b in &bytes[col_start..i] {
        col = col * 26 + ((b.to_ascii_uppercase() - b'A') as usize + 1);
    }
    let abs_row = if bytes.get(i) == Some(&b'$') {
        i += 1;
        true
    } else {
        false
    };
    let row_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == row_start || i != bytes.len() {
        return None;
    }
    let row_str = std::str::from_utf8(&bytes[row_start..i]).ok()?;
    let row = row_str.parse::<usize>().ok()?.checked_sub(1)?;
    Some((abs_col, col.checked_sub(1)?, abs_row, row))
}

fn format_shifted_ref(abs_col: bool, col: usize, abs_row: bool, row: usize) -> String {
    let mut out = String::new();
    if abs_col {
        out.push('$');
    }
    out.push_str(&col_to_a1(col));
    if abs_row {
        out.push('$');
    }
    out.push_str(&(row + 1).to_string());
    out
}

fn shift_single_ref(
    token: &str,
    sheet_names: &[String],
    current_si: usize,
    target_si: usize,
    op: ShiftOp,
) -> Option<String> {
    let (prefix, ref_si, cell_part) = if let Some((sp, cp)) = token.split_once('!') {
        let cleaned = sp.trim_matches('\'');
        let idx = sheet_names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(cleaned))?;
        (format!("{sp}!"), idx, cp)
    } else {
        (String::new(), current_si, token)
    };
    if ref_si != target_si {
        return None;
    }
    let (abs_col, mut col, abs_row, mut row) = parse_a1_with_abs(cell_part)?;
    match op {
        ShiftOp::InsertRow(at) => {
            if !abs_row && row >= at {
                row += 1;
            }
        }
        ShiftOp::DeleteRow(at) => {
            if !abs_row {
                if row == at {
                    return Some("#REF!".to_string());
                }
                if row > at {
                    row -= 1;
                }
            }
        }
        ShiftOp::InsertCol(at) => {
            if !abs_col && col >= at {
                col += 1;
            }
        }
        ShiftOp::DeleteCol(at) => {
            if !abs_col {
                if col == at {
                    return Some("#REF!".to_string());
                }
                if col > at {
                    col -= 1;
                }
            }
        }
    }
    Some(format!(
        "{prefix}{}",
        format_shifted_ref(abs_col, col, abs_row, row)
    ))
}

fn shift_formula_refs(
    formula: &str,
    sheet_names: &[String],
    current_si: usize,
    target_si: usize,
    op: ShiftOp,
) -> String {
    let mut out = String::with_capacity(formula.len() + 8);
    let chars: Vec<(usize, char)> = formula.char_indices().collect();
    let mut idx = 0usize;
    let mut in_str = false;

    while idx < chars.len() {
        let (byte_pos, ch) = chars[idx];
        if in_str {
            out.push(ch);
            if ch == '"' {
                if idx + 1 < chars.len() && chars[idx + 1].1 == '"' {
                    out.push('"');
                    idx += 2;
                    continue;
                }
                in_str = false;
            }
            idx += 1;
            continue;
        }
        if ch == '"' {
            in_str = true;
            out.push(ch);
            idx += 1;
            continue;
        }
        let is_tok_char = ch.is_ascii_alphanumeric() || matches!(ch, '$' | '!' | '_' | '\'');
        if !is_tok_char {
            out.push(ch);
            idx += 1;
            continue;
        }
        let start_byte = byte_pos;
        let mut end_idx = idx;
        while end_idx < chars.len() {
            let c = chars[end_idx].1;
            if c.is_ascii_alphanumeric() || matches!(c, '$' | '!' | '_' | '\'') {
                end_idx += 1;
            } else {
                break;
            }
        }
        let end_byte = if end_idx < chars.len() {
            chars[end_idx].0
        } else {
            formula.len()
        };
        let token = &formula[start_byte..end_byte];
        let followed_by_paren = end_idx < chars.len() && chars[end_idx].1 == '(';
        let prev_is_dot = idx > 0 && chars[idx - 1].1 == '.';

        if !followed_by_paren && !prev_is_dot {
            if let Some(shifted) = shift_single_ref(token, sheet_names, current_si, target_si, op) {
                out.push_str(&shifted);
                idx = end_idx;
                continue;
            }
        }
        out.push_str(token);
        idx = end_idx;
    }
    out
}

pub(crate) fn days_from_ymd(year: i64, month: i64, day: i64) -> i64 {
    // Normalize month (1-based) overflow/underflow into year adjustment.
    let zero_month = month - 1;
    let y = year + zero_month.div_euclid(12);
    let m = zero_month.rem_euclid(12) + 1;
    // Howard Hinnant's civil-to-days algorithm.
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj - era * 400; // [0, 399]
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5; // [0, 306]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + (day - 1)
}

pub(crate) fn ymd_from_days(z: i64) -> (i64, u32, u32) {
    // Howard Hinnant's days-to-civil algorithm.
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn to_proper_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start_of_word = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if start_of_word {
                out.extend(ch.to_uppercase());
            } else {
                out.extend(ch.to_lowercase());
            }
            start_of_word = false;
        } else {
            out.push(ch);
            start_of_word = true;
        }
    }
    out
}

fn replace_nth(text: &str, old: &str, new: &str, instance_num: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut count = 0usize;
    while let Some(pos) = rest.find(old) {
        count += 1;
        out.push_str(&rest[..pos]);
        if count == instance_num {
            out.push_str(new);
            out.push_str(&rest[pos + old.len()..]);
            return out;
        }
        out.push_str(old);
        rest = &rest[pos + old.len()..];
    }
    out.push_str(rest);
    out
}

fn parse_string_literal(s: &str) -> Option<String> {
    let inner = s.strip_prefix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '"' {
            if let Some((_, '"')) = chars.peek().copied() {
                chars.next();
                out.push('"');
            } else if idx + ch.len_utf8() == inner.len() {
                return Some(out);
            } else {
                return None;
            }
        } else {
            out.push(ch);
        }
    }
    None
}

pub(crate) fn wildcard_match_ci(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn matches_criteria(val: &CellValue, crit: &str) -> bool {
    let c = crit.trim();
    for op in [">=", "<=", "<>", ">", "<", "="] {
        if let Some(rest) = c.strip_prefix(op) {
            let r = rest.trim();
            if let (Some(a), Ok(b)) = (val.as_f64(), r.parse::<f64>()) {
                return match op {
                    ">" => a > b,
                    ">=" => a >= b,
                    "<" => a < b,
                    "<=" => a <= b,
                    "=" => (a - b).abs() < 1e-12,
                    "<>" => (a - b).abs() >= 1e-12,
                    _ => false,
                };
            }
            if op == "<>" {
                return !wildcard_match_ci(&val.display(), r);
            }
            if op == "=" {
                return wildcard_match_ci(&val.display(), r);
            }
            return false;
        }
    }
    wildcard_match_ci(&val.display(), c)
}

fn unary_num(
    wb: &Workbook,
    si: usize,
    args: &[String],
    cache: &mut HashMap<CellCoord, CellValue>,
    visiting: &mut HashSet<CellCoord>,
    f: fn(f64) -> f64,
) -> CellValue {
    match args
        .first()
        .map(|a| wb.eval_expr(si, a, cache, visiting))
        .and_then(|v| v.as_f64())
    {
        Some(n) => CellValue::Number(f(n)),
        None => CellValue::Error("#VALUE!".into()),
    }
}

pub(crate) fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut in_str = false;
    for c in s.chars() {
        match c {
            '"' => {
                in_str = !in_str;
                cur.push(c);
            }
            '(' if !in_str => {
                depth += 1;
                cur.push(c);
            }
            ')' if !in_str => {
                depth = (depth - 1).max(0);
                cur.push(c);
            }
            ',' if !in_str && depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

fn matching_outer_parens(s: &str) -> bool {
    let mut depth = 0i32;
    let mut in_str = false;
    for (i, c) in s.char_indices() {
        if c == '"' {
            in_str = !in_str;
            continue;
        }
        if in_str {
            continue;
        }
        if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth -= 1;
        }
        if depth == 0 && i + c.len_utf8() < s.len() {
            return false;
        }
    }
    depth == 0
}

fn is_unary_or_exponent_sign(expr: &str, idx: usize) -> bool {
    let before = expr[..idx].trim_end();
    let Some(prev) = before.chars().next_back() else {
        return true;
    };
    if matches!(
        prev,
        '+' | '-' | '*' | '/' | '^' | '&' | '=' | '<' | '>' | '(' | ',' | ';'
    ) {
        return true;
    }
    if (prev == 'e' || prev == 'E') && before.len() == idx {
        let before_e = &before[..before.len() - prev.len_utf8()];
        if let Some(d) = before_e.chars().next_back()
            && (d.is_ascii_digit() || d == '.')
        {
            return true;
        }
    }
    false
}

pub(crate) fn split_binary_op<'a>(
    expr: &'a str,
    ops: &[&'static str],
    right_assoc: bool,
) -> Option<(&'a str, &'static str, &'a str)> {
    let mut depth = 0i32;
    let mut in_str = false;
    let mut skip_until = 0usize;
    let mut last_match: Option<(&'a str, &'static str, &'a str)> = None;

    for (idx, ch) in expr.char_indices() {
        if idx < skip_until {
            continue;
        }
        if ch == '"' {
            in_str = !in_str;
            continue;
        }
        if in_str {
            continue;
        }
        if ch == '(' {
            depth += 1;
            continue;
        }
        if ch == ')' {
            depth -= 1;
            continue;
        }
        if depth != 0 {
            continue;
        }
        let rest = &expr[idx..];
        for &op in ops {
            if rest.starts_with(op) {
                if (op == "+" || op == "-") && is_unary_or_exponent_sign(expr, idx) {
                    continue;
                }
                let lhs = expr[..idx].trim();
                let rhs = expr[idx + op.len()..].trim();
                if !lhs.is_empty() && !rhs.is_empty() {
                    if right_assoc {
                        return Some((lhs, op, rhs));
                    }
                    last_match = Some((lhs, op, rhs));
                    skip_until = idx + op.len();
                    break;
                }
            }
        }
    }
    last_match
}

pub(crate) fn apply_op(lv: &CellValue, op: &str, rv: &CellValue) -> CellValue {
    match op {
        "&" => CellValue::Text(format!("{}{}", lv.display(), rv.display())),
        "=" | "<>" => {
            let eq = match (lv, rv) {
                (CellValue::Number(a), CellValue::Number(b)) => (a - b).abs() < 1e-12,
                (CellValue::Bool(a), CellValue::Bool(b)) => a == b,
                _ => lv.display() == rv.display(),
            };
            CellValue::Bool(if op == "=" { eq } else { !eq })
        }
        _ => {
            let (Some(a), Some(b)) = (lv.as_f64(), rv.as_f64()) else {
                return CellValue::Error("#VALUE!".into());
            };
            match op {
                "+" => CellValue::Number(a + b),
                "-" => CellValue::Number(a - b),
                "*" => CellValue::Number(a * b),
                "/" => {
                    if b == 0.0 {
                        CellValue::Error("#DIV/0!".into())
                    } else {
                        CellValue::Number(a / b)
                    }
                }
                "^" => CellValue::Number(a.powf(b)),
                "<" => CellValue::Bool(a < b),
                "<=" => CellValue::Bool(a <= b),
                ">" => CellValue::Bool(a > b),
                ">=" => CellValue::Bool(a >= b),
                _ => CellValue::Error("#VALUE!".into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_recalc_only_updates_dependents() {
        let mut wb = Workbook::new("Perf");
        // 500 independent formula rows
        for r in 0..500 {
            wb.set_cell(0, r, 0, format!("{r}"));
            wb.set_cell(0, r, 1, format!("=A{}*2", r + 1));
        }
        // Editing A1 must recalculate only B1 (1 formula), not all 500!
        wb.set_cell(0, 0, 0, "100");
        assert_eq!(wb.get_display(0, 0, 1), "200");
        assert_eq!(wb.last_recalc_count, 1);
    }

    #[test]
    fn advanced_excel_functions() {
        let mut wb = Workbook::new("Funcs");
        wb.set_cell(0, 0, 0, "Apples");
        wb.set_cell(0, 0, 1, "10");
        wb.set_cell(0, 1, 0, "Oranges");
        wb.set_cell(0, 1, 1, "25");
        wb.set_cell(0, 2, 0, "Apples");
        wb.set_cell(0, 2, 1, "15");
        wb.set_cell(0, 3, 0, "=SUMIF(A1:A3,\"Apples\",B1:B3)");
        wb.set_cell(0, 3, 1, "=COUNTIF(B1:B3,\">12\")");
        wb.set_cell(0, 4, 0, "=VLOOKUP(\"Oranges\",A1:B3,2,FALSE)");
        wb.set_cell(0, 4, 1, "=ROUND(PMT(0.05/12,12,-1200),2)");
        wb.set_cell(0, 5, 0, "=YEAR(\"2026-12-30\")");
        wb.set_cell(0, 5, 1, "=LEFT(\"Vellum\",3)&RIGHT(\"Grid\",2)");
        assert_eq!(wb.get_display(0, 3, 0), "25");
        assert_eq!(wb.get_display(0, 3, 1), "2");
        assert_eq!(wb.get_display(0, 4, 0), "25");
        assert_eq!(wb.get_display(0, 4, 1), "102.73");
        assert_eq!(wb.get_display(0, 5, 0), "2026");
        assert_eq!(wb.get_display(0, 5, 1), "Velid");
    }

    #[test]
    fn ods_and_xlsx_roundtrips() {
        let mut wb = Workbook::new("Multi");
        wb.set_cell(0, 0, 0, "K");
        wb.set_cell(0, 0, 1, "V");
        wb.set_cell(0, 1, 0, "A");
        wb.set_cell(0, 1, 1, "42");
        let ods = wb.export_ods_bytes().unwrap();
        let ods_back = Workbook::import_ods_bytes("Multi", &ods).unwrap();
        assert_eq!(ods_back.get_display(0, 1, 1), "42");
        let xlsx = wb.export_xlsx_bytes().unwrap();
        let xback = Workbook::import_xlsx_bytes("Multi", &xlsx).unwrap();
        assert_eq!(xback.get_display(0, 1, 1), "42");
    }

    #[test]
    fn utf8_formulas_and_find_char_index() {
        let mut wb = Workbook::new("UTF8");
        wb.set_cell(0, 0, 0, "=\"café\"&\"!\"");
        wb.set_cell(0, 0, 1, "=\"€\"&10");
        wb.set_cell(0, 0, 2, "=FIND(\"é\",\"café\")");
        wb.set_cell(0, 0, 3, "=FIND(\"é\",\"café résumé\",6)");
        wb.set_cell(0, 0, 4, "=LEN(\"café\")");
        wb.set_cell(0, 0, 5, "=LENB(\"café\")");
        assert_eq!(wb.get_display(0, 0, 0), "café!");
        assert_eq!(wb.get_display(0, 0, 1), "€10");
        assert_eq!(wb.get_display(0, 0, 2), "4");
        assert_eq!(wb.get_display(0, 0, 3), "7");
        assert_eq!(wb.get_display(0, 0, 4), "4");
        assert_eq!(wb.get_display(0, 0, 5), "5");
    }

    #[test]
    fn string_concat_escaped_quotes_unary_and_power_assoc() {
        let mut wb = Workbook::new("Expr");
        wb.set_cell(0, 0, 0, "=\"a\" & \"b\"");
        wb.set_cell(0, 0, 1, "=\"say \"\"hi\"\"\"");
        wb.set_cell(0, 0, 2, "=-5");
        wb.set_cell(0, 0, 3, "=-(1+2)");
        wb.set_cell(0, 0, 4, "=5*-2");
        wb.set_cell(0, 0, 5, "=2^3^2");
        wb.set_cell(0, 1, 0, "=-3^2");
        wb.set_cell(0, 1, 1, "=10+A1"); // non-numeric -> error, test clean unary below
        wb.set_cell(0, 1, 2, "7");
        wb.set_cell(0, 1, 3, "=-C2");
        wb.set_cell(0, 1, 4, "=1e-2+1");
        wb.set_cell(0, 1, 5, "=1--2");
        assert_eq!(wb.get_display(0, 0, 0), "ab");
        assert_eq!(wb.get_display(0, 0, 1), "say \"hi\"");
        assert_eq!(wb.get_display(0, 0, 2), "-5");
        assert_eq!(wb.get_display(0, 0, 3), "-3");
        assert_eq!(wb.get_display(0, 0, 4), "-10");
        assert_eq!(wb.get_display(0, 0, 5), "512");
        assert_eq!(wb.get_display(0, 1, 0), "9");
        assert_eq!(wb.get_display(0, 1, 1), "#VALUE!");
        assert_eq!(wb.get_display(0, 1, 3), "-7");
        assert_eq!(wb.get_display(0, 1, 4), "1.01");
        assert_eq!(wb.get_display(0, 1, 5), "3");
    }

    #[test]
    fn dag_cycles_dedup_named_ranges_cross_sheet_and_precision() {
        let mut wb = Workbook::new("DAG");
        wb.set_cell(0, 0, 0, "10");
        wb.set_cell(0, 0, 1, "=A1+A1");
        assert_eq!(wb.rev_deps.get(&(0, 0, 0)).map(Vec::len), Some(1));
        assert_eq!(wb.get_display(0, 0, 1), "20");

        // Circular reference detection
        wb.set_cell(0, 1, 0, "=B2");
        wb.set_cell(0, 1, 1, "=A2");
        assert_eq!(wb.get_display(0, 1, 0), "#CIRC!");
        assert_eq!(wb.get_display(0, 1, 1), "#CIRC!");

        // Named range dependency tracking
        wb.named_ranges.insert("BaseRate".into(), "A1".into());
        wb.set_cell(0, 2, 0, "=BaseRate*3");
        assert_eq!(wb.get_display(0, 2, 0), "30");
        wb.set_cell(0, 0, 0, "15");
        assert_eq!(wb.get_display(0, 2, 0), "45");

        // Cross-sheet reference
        let s2 = wb.add_sheet("Summary");
        wb.set_cell(s2, 0, 0, "=Sheet1!A1+5");
        assert_eq!(wb.get_display(s2, 0, 0), "20");

        // Float display precision
        assert_eq!(CellValue::Number(0.123456).display(), "0.123456");
        assert_eq!(CellValue::Number(0.1 + 0.2).display(), "0.3");
        assert_eq!(CellValue::Number(-0.0).display(), "0");
    }

    #[test]
    fn lookup_substitute_pmt_and_wildcards() {
        let mut wb = Workbook::new("Lookups");
        wb.set_cell(0, 0, 0, "0");
        wb.set_cell(0, 0, 1, "Low");
        wb.set_cell(0, 1, 0, "50");
        wb.set_cell(0, 1, 1, "Mid");
        wb.set_cell(0, 2, 0, "100");
        wb.set_cell(0, 2, 1, "High");

        wb.set_cell(0, 3, 0, "=INDEX(A1:B3,2,2)");
        wb.set_cell(0, 3, 1, "=VLOOKUP(75,A1:B3,2,TRUE)");
        wb.set_cell(0, 3, 2, "=VLOOKUP(50,A1:B3,3,FALSE)");
        wb.set_cell(0, 3, 3, "=SUBSTITUTE(\"a-b-c-d\",\"-\",\"/\",2)");
        wb.set_cell(0, 4, 0, "=ROUND(PMT(0.05/12,12,-1200,0,1),2)");
        wb.set_cell(0, 4, 1, "=ROUND(PMT(0.05/12,12,-1200,200,0),2)");
        wb.set_cell(0, 4, 2, "=COUNTIF(B1:B3,\"M*\")");
        wb.set_cell(0, 4, 3, "=COUNTIF(B1:B3,\"<>Mid\")");
        assert_eq!(wb.get_display(0, 3, 0), "Mid");
        assert_eq!(wb.get_display(0, 3, 1), "Mid");
        assert_eq!(wb.get_display(0, 3, 2), "#REF!");
        assert_eq!(wb.get_display(0, 3, 3), "a-b/c-d");
        assert_eq!(wb.get_display(0, 4, 0), "102.3");
        assert_eq!(wb.get_display(0, 4, 1), "86.44");
        assert_eq!(wb.get_display(0, 4, 2), "1");
        assert_eq!(wb.get_display(0, 4, 3), "2");
    }

    #[test]
    fn extended_functions_suite() {
        let mut wb = Workbook::new("Ext");
        let rows = [
            ("North", "Alpha", "10"),
            ("North", "Beta", "20"),
            ("South", "Alpha", "30"),
            ("North", "Alpha", "40"),
        ];
        for (r, (reg, prod, amt)) in rows.iter().enumerate() {
            wb.set_cell(0, r, 0, *reg);
            wb.set_cell(0, r, 1, *prod);
            wb.set_cell(0, r, 2, *amt);
        }
        wb.set_cell(0, 4, 0, "=SUMIFS(C1:C4,A1:A4,\"North\",B1:B4,\"Alpha\")");
        wb.set_cell(0, 4, 1, "=COUNTIFS(A1:A4,\"North\",C1:C4,\">=20\")");
        wb.set_cell(0, 4, 2, "=XLOOKUP(\"Beta\",B1:B4,C1:C4,\"missing\")");
        wb.set_cell(0, 4, 3, "=XLOOKUP(\"Nope\",B1:B4,C1:C4,\"missing\")");
        wb.set_cell(0, 5, 0, "=IFERROR(1/0,\"ok\")");
        wb.set_cell(0, 5, 1, "=ISBLANK(Z99)");
        wb.set_cell(0, 5, 2, "=DATE(2026,13,5)");
        wb.set_cell(0, 5, 3, "=ROUND(STDEV(C1:C4),4)");
        wb.set_cell(0, 6, 0, "=TRIM(\"  hi   there  \")");
        wb.set_cell(0, 6, 1, "=PROPER(\"hello WORLD_test\")");
        wb.set_cell(0, 6, 2, "=MOD(-3,2)");
        wb.set_cell(0, 6, 3, "=POWER(2,5)");

        assert_eq!(wb.get_display(0, 4, 0), "50");
        assert_eq!(wb.get_display(0, 4, 1), "2");
        assert_eq!(wb.get_display(0, 4, 2), "20");
        assert_eq!(wb.get_display(0, 4, 3), "missing");
        assert_eq!(wb.get_display(0, 5, 0), "ok");
        assert_eq!(wb.get_display(0, 5, 1), "TRUE");
        assert_eq!(wb.get_display(0, 5, 2), "2027-01-05");
        assert_eq!(wb.get_display(0, 5, 3), "12.9099");
        assert_eq!(wb.get_display(0, 6, 0), "hi there");
        assert_eq!(wb.get_display(0, 6, 1), "Hello World_Test");
        assert_eq!(wb.get_display(0, 6, 2), "1");
        assert_eq!(wb.get_display(0, 6, 3), "32");
    }

    #[test]
    fn validation_numeric_sort_values_csv_and_pdf() {
        let mut wb = Workbook::new("ValSort");
        wb.sheets[0].validation_rules.push(ValidationRule {
            col: 1,
            kind: ValidationKind::NumberRange {
                min: 0.0,
                max: 500.0,
            },
        });
        assert!(wb.set_cell_validated(0, 1, "999").is_err());
        assert!(wb.set_cell_validated(0, 1, "250").is_ok());

        // Numeric sort even with Currency format
        wb.set_cell(0, 0, 0, "Item");
        wb.set_cell(0, 0, 1, "Price");
        wb.set_cell(0, 1, 0, "Expensive");
        wb.set_cell(0, 1, 1, "100");
        wb.set_cell(0, 2, 0, "Cheap");
        wb.set_cell(0, 2, 1, "9");
        wb.set_cell(0, 3, 0, "Sum");
        wb.set_cell(0, 3, 1, "=B2+B3");
        for r in [1usize, 2] {
            if let Some(c) = wb.sheets[0].cells.get_mut(&(r, 1)) {
                c.format.number_format = NumberFormat::Currency;
            }
        }
        wb.sort_active_by_column(1, true, true);
        assert_eq!(wb.get_display(0, 1, 0), "Cheap");
        assert_eq!(wb.get_display(0, 2, 0), "Expensive");
        assert_eq!(wb.get_display(0, 3, 0), "Sum");
        assert_eq!(wb.get_display(0, 3, 1), "109");

        let values_csv = wb.export_active_values_csv();
        assert!(values_csv.contains("109"));
        assert!(!values_csv.contains("=B2+B3"));

        // Wide sheet PDF generation with creator metadata
        wb.sheets[0].merged_ranges.push((0, 0, 0, 1));
        assert_eq!(wb.sheets[0].get_effective_row_col_bounds(), (4, 2));
        for c in 0..18 {
            wb.set_cell(0, 0, c, format!("H{}", c + 1));
        }
        let pdf = wb.to_pdf();
        assert_eq!(pdf.creator, "Vellum Grid");
        assert!(pdf.pages.len() >= 2);
    }

    #[test]
    fn math_trig_and_statistical_parity() {
        let mut wb = Workbook::new("MathStats");
        // Math & Trig
        wb.set_cell(0, 0, 0, "=ROUND(SIN(RADIANS(30)),6)");
        wb.set_cell(0, 0, 1, "=ROUND(COS(RADIANS(60)),6)");
        wb.set_cell(0, 0, 2, "=ROUND(TAN(RADIANS(45)),6)");
        wb.set_cell(0, 0, 3, "=ROUND(DEGREES(ASIN(0.5)),4)");
        wb.set_cell(0, 0, 4, "=ROUND(DEGREES(ACOS(0.5)),4)");
        wb.set_cell(0, 0, 5, "=ROUND(DEGREES(ATAN(1)),4)");
        wb.set_cell(0, 0, 6, "=ROUND(DEGREES(ATAN2(1,1)),4)");
        wb.set_cell(0, 0, 7, "=SINH(0)+COSH(0)+TANH(0)");
        wb.set_cell(0, 1, 0, "=QUOTIENT(10,3)");
        wb.set_cell(0, 1, 1, "=QUOTIENT(10,0)");
        wb.set_cell(0, 1, 2, "=TRUNC(-3.789,1)");
        wb.set_cell(0, 1, 3, "=EVEN(3)");
        wb.set_cell(0, 1, 4, "=ODD(2)");
        wb.set_cell(0, 1, 5, "=FACT(5)");
        wb.set_cell(0, 1, 6, "=COMBIN(10,3)");
        wb.set_cell(0, 1, 7, "=PERMUT(5,2)");
        wb.set_cell(0, 2, 0, "=GCD(24,36)");
        wb.set_cell(0, 2, 1, "=LCM(4,6)");
        wb.set_cell(0, 2, 2, "=MROUND(10,3)");
        wb.set_cell(0, 2, 3, "=SUMSQ(3,4)");
        wb.set_cell(0, 2, 4, "=CEILING(2.3,0.5)");
        wb.set_cell(0, 2, 5, "=FLOOR(2.7,0.5)");
        wb.set_cell(0, 2, 6, "=LOG(8,2)");
        wb.set_cell(0, 2, 7, "=ROUNDDOWN(-3.149,2)");
        wb.set_cell(0, 3, 0, "=ROUNDUP(3.141,2)");
        wb.set_cell(0, 3, 1, "=RAND()");
        wb.set_cell(0, 3, 2, "=RANDBETWEEN(5,10)");

        assert_eq!(wb.get_display(0, 0, 0), "0.5");
        assert_eq!(wb.get_display(0, 0, 1), "0.5");
        assert_eq!(wb.get_display(0, 0, 2), "1");
        assert_eq!(wb.get_display(0, 0, 3), "30");
        assert_eq!(wb.get_display(0, 0, 4), "60");
        assert_eq!(wb.get_display(0, 0, 5), "45");
        assert_eq!(wb.get_display(0, 0, 6), "45");
        assert_eq!(wb.get_display(0, 0, 7), "1");
        assert_eq!(wb.get_display(0, 1, 0), "3");
        assert_eq!(wb.get_display(0, 1, 1), "#DIV/0!");
        assert_eq!(wb.get_display(0, 1, 2), "-3.7");
        assert_eq!(wb.get_display(0, 1, 3), "4");
        assert_eq!(wb.get_display(0, 1, 4), "3");
        assert_eq!(wb.get_display(0, 1, 5), "120");
        assert_eq!(wb.get_display(0, 1, 6), "120");
        assert_eq!(wb.get_display(0, 1, 7), "20");
        assert_eq!(wb.get_display(0, 2, 0), "12");
        assert_eq!(wb.get_display(0, 2, 1), "12");
        assert_eq!(wb.get_display(0, 2, 2), "9");
        assert_eq!(wb.get_display(0, 2, 3), "25");
        assert_eq!(wb.get_display(0, 2, 4), "2.5");
        assert_eq!(wb.get_display(0, 2, 5), "2.5");
        assert_eq!(wb.get_display(0, 2, 6), "3");
        assert_eq!(wb.get_display(0, 2, 7), "-3.14");
        assert_eq!(wb.get_display(0, 3, 0), "3.15");
        let r = wb.sheets[0].cells[&(3, 1)].value.as_f64().unwrap();
        assert!((0.0..1.0).contains(&r));
        let rb = wb.sheets[0].cells[&(3, 2)].value.as_f64().unwrap();
        assert!((5.0..=10.0).contains(&rb));

        // Statistical
        for (i, v) in [10, 20, 20, 30, 50].iter().enumerate() {
            wb.set_cell(0, 5 + i, 0, v.to_string());
        }
        wb.set_cell(0, 10, 0, "=MEDIAN(A6:A10)");
        wb.set_cell(0, 10, 1, "=MODE(A6:A10)");
        wb.set_cell(0, 10, 2, "=VAR.P(A6:A10)");
        wb.set_cell(0, 10, 3, "=VAR.S(A6:A10)");
        wb.set_cell(0, 10, 4, "=ROUND(STDEV.P(A6:A10),4)");
        wb.set_cell(0, 10, 5, "=ROUND(STDEV.S(A6:A10),4)");
        wb.set_cell(0, 11, 0, "=PERCENTILE.INC(A6:A10,0.75)");
        wb.set_cell(0, 11, 1, "=QUARTILE.INC(A6:A10,1)");
        wb.set_cell(0, 11, 2, "=RANK(30,A6:A10)");
        wb.set_cell(0, 11, 3, "=LARGE(A6:A10,2)");
        wb.set_cell(0, 11, 4, "=SMALL(A6:A10,2)");
        wb.set_cell(0, 11, 5, "=AVEDEV(A6:A10)");
        wb.set_cell(0, 11, 6, "=ROUND(GEOMEAN(4,9),6)");
        wb.set_cell(0, 11, 7, "=ROUND(HARMEAN(4,12),6)");
        assert_eq!(wb.get_display(0, 10, 0), "20");
        assert_eq!(wb.get_display(0, 10, 1), "20");
        assert_eq!(wb.get_display(0, 10, 2), "184");
        assert_eq!(wb.get_display(0, 10, 3), "230");
        assert_eq!(wb.get_display(0, 10, 4), "13.5647");
        assert_eq!(wb.get_display(0, 10, 5), "15.1658");
        assert_eq!(wb.get_display(0, 11, 0), "30");
        assert_eq!(wb.get_display(0, 11, 1), "20");
        assert_eq!(wb.get_display(0, 11, 2), "2");
        assert_eq!(wb.get_display(0, 11, 3), "30");
        assert_eq!(wb.get_display(0, 11, 4), "20");
        assert_eq!(wb.get_display(0, 11, 5), "11.2");
        assert_eq!(wb.get_display(0, 11, 6), "6");
        assert_eq!(wb.get_display(0, 11, 7), "6");

        // Regression
        for (i, (x, y)) in [(1, 3), (2, 5), (3, 7), (4, 9)].iter().enumerate() {
            wb.set_cell(0, 12 + i, 0, x.to_string());
            wb.set_cell(0, 12 + i, 1, y.to_string());
        }
        wb.set_cell(0, 16, 0, "=SLOPE(B13:B16,A13:A16)");
        wb.set_cell(0, 16, 1, "=INTERCEPT(B13:B16,A13:A16)");
        wb.set_cell(0, 16, 2, "=CORREL(A13:A16,B13:B16)");
        wb.set_cell(0, 16, 3, "=RSQ(B13:B16,A13:A16)");
        wb.set_cell(0, 16, 4, "=FORECAST(5,B13:B16,A13:A16)");
        assert_eq!(wb.get_display(0, 16, 0), "2");
        assert_eq!(wb.get_display(0, 16, 1), "1");
        assert_eq!(wb.get_display(0, 16, 2), "1");
        assert_eq!(wb.get_display(0, 16, 3), "1");
        assert_eq!(wb.get_display(0, 16, 4), "11");
    }

    #[test]
    fn financial_logical_text_date_and_dynamic_arrays() {
        let mut wb = Workbook::new("FullSuite");
        // Financial
        wb.set_cell(0, 0, 0, "=ROUND(FV(0.05,10,-100,-1000),2)");
        wb.set_cell(0, 0, 1, "=ROUND(PV(0.05,10,-100),2)");
        wb.set_cell(0, 0, 2, "=ROUND(NPER(0.01,-100,1000),4)");
        wb.set_cell(0, 0, 3, "=ROUND(RATE(12,-88.84878867834167,1000),4)");
        wb.set_cell(0, 0, 4, "=ROUND(IPMT(0.01,1,12,-1000),2)");
        wb.set_cell(0, 0, 5, "=ROUND(PPMT(0.01,1,12,-1000),2)");
        wb.set_cell(0, 1, 0, "-100");
        wb.set_cell(0, 1, 1, "60");
        wb.set_cell(0, 1, 2, "60");
        wb.set_cell(0, 1, 3, "=ROUND(IRR(A2:C2),4)");
        wb.set_cell(0, 1, 4, "=SLN(10000,1000,5)");
        wb.set_cell(0, 1, 5, "=SYD(10000,1000,5,1)");
        wb.set_cell(0, 1, 6, "=DDB(10000,1000,5,1)");
        wb.set_cell(0, 1, 7, "=ROUND(EFFECT(0.12,12),4)");
        assert_eq!(wb.get_display(0, 0, 0), "2886.68");
        assert_eq!(wb.get_display(0, 0, 1), "772.17");
        assert_eq!(wb.get_display(0, 0, 2), "10.5886");
        assert_eq!(wb.get_display(0, 0, 3), "0.01");
        assert_eq!(wb.get_display(0, 0, 4), "10");
        assert_eq!(wb.get_display(0, 0, 5), "78.85");
        assert_eq!(wb.get_display(0, 1, 3), "0.1307");
        assert_eq!(wb.get_display(0, 1, 4), "1800");
        assert_eq!(wb.get_display(0, 1, 5), "3000");
        assert_eq!(wb.get_display(0, 1, 6), "4000");
        assert_eq!(wb.get_display(0, 1, 7), "0.1268");

        // Logical & Info
        wb.set_cell(0, 2, 0, "=IFS(FALSE,1,TRUE,2)");
        wb.set_cell(0, 2, 1, "=SWITCH(2,1,\"one\",2,\"two\",\"other\")");
        wb.set_cell(0, 2, 2, "=IFNA(NA(),\"fb\")");
        wb.set_cell(0, 2, 3, "=ISLOGICAL(TRUE)");
        wb.set_cell(0, 2, 4, "=ISNA(NA())");
        wb.set_cell(0, 2, 5, "=ISERR(NA())");
        wb.set_cell(0, 2, 6, "=ISODD(3)");
        wb.set_cell(0, 2, 7, "=ISEVEN(4)");
        assert_eq!(wb.get_display(0, 2, 0), "2");
        assert_eq!(wb.get_display(0, 2, 1), "two");
        assert_eq!(wb.get_display(0, 2, 2), "fb");
        assert_eq!(wb.get_display(0, 2, 3), "TRUE");
        assert_eq!(wb.get_display(0, 2, 4), "TRUE");
        assert_eq!(wb.get_display(0, 2, 5), "FALSE");
        assert_eq!(wb.get_display(0, 2, 6), "TRUE");
        assert_eq!(wb.get_display(0, 2, 7), "TRUE");

        // Text
        wb.set_cell(0, 3, 0, "=EXACT(\"Abc\",\"abc\")");
        wb.set_cell(0, 3, 1, "=CHAR(65)&CODE(\"A\")");
        wb.set_cell(0, 3, 2, "=UNICHAR(8364)&UNICODE(\"€\")");
        wb.set_cell(0, 3, 3, "=REPT(\"ab\",3)");
        wb.set_cell(0, 3, 4, "=SEARCH(\"world\",\"Hello World\")");
        wb.set_cell(0, 3, 5, "=REPLACE(\"abcdef\",2,3,\"XY\")");
        wb.set_cell(0, 3, 6, "=NUMBERVALUE(\"1.234,56\",\",\",\".\")");
        wb.set_cell(0, 3, 7, "=DOLLAR(1234.567,2)");
        wb.set_cell(0, 4, 0, "=FIXED(1234.567,1)");
        wb.set_cell(0, 4, 1, "=TEXTJOIN(\"-\",TRUE,\"a\",\"\",\"b\",\"c\")");
        wb.set_cell(0, 4, 2, "=TEXT(0.256,\"0.0%\")");
        assert_eq!(wb.get_display(0, 3, 0), "FALSE");
        assert_eq!(wb.get_display(0, 3, 1), "A65");
        assert_eq!(wb.get_display(0, 3, 2), "€8364");
        assert_eq!(wb.get_display(0, 3, 3), "ababab");
        assert_eq!(wb.get_display(0, 3, 4), "7");
        assert_eq!(wb.get_display(0, 3, 5), "aXYef");
        assert_eq!(wb.get_display(0, 3, 6), "1234.56");
        assert_eq!(wb.get_display(0, 3, 7), "$1,234.57");
        assert_eq!(wb.get_display(0, 4, 0), "1,234.6");
        assert_eq!(wb.get_display(0, 4, 1), "a-b-c");
        assert_eq!(wb.get_display(0, 4, 2), "25.6%");

        // Date & Time
        wb.set_cell(0, 5, 0, "=TIME(12,0,0)");
        wb.set_cell(0, 5, 1, "=HOUR(\"14:30:45\")");
        wb.set_cell(0, 5, 2, "=WEEKDAY(\"2024-01-01\",2)");
        wb.set_cell(0, 5, 3, "=ISOWEEKNUM(\"2024-01-01\")");
        wb.set_cell(0, 5, 4, "=EDATE(\"2024-01-31\",1)");
        wb.set_cell(0, 5, 5, "=EOMONTH(\"2024-01-15\",1)");
        wb.set_cell(0, 5, 6, "=DATEDIF(\"2020-01-01\",\"2024-03-15\",\"Y\")");
        wb.set_cell(0, 5, 7, "=DAYS(\"2024-01-10\",\"2024-01-01\")");
        wb.set_cell(0, 6, 0, "=NETWORKDAYS(\"2024-01-01\",\"2024-01-07\")");
        wb.set_cell(0, 6, 1, "=WORKDAY(\"2024-01-05\",1)");
        wb.set_cell(0, 6, 2, "=DATEVALUE(\"2024-01-01\")");
        wb.set_cell(0, 6, 3, "=TIMEVALUE(\"06:00:00\")");
        assert_eq!(wb.get_display(0, 5, 0), "0.5");
        assert_eq!(wb.get_display(0, 5, 1), "14");
        assert_eq!(wb.get_display(0, 5, 2), "1");
        assert_eq!(wb.get_display(0, 5, 3), "1");
        assert_eq!(wb.get_display(0, 5, 4), "2024-02-29");
        assert_eq!(wb.get_display(0, 5, 5), "2024-02-29");
        assert_eq!(wb.get_display(0, 5, 6), "4");
        assert_eq!(wb.get_display(0, 5, 7), "9");
        assert_eq!(wb.get_display(0, 6, 0), "5");
        assert_eq!(wb.get_display(0, 6, 1), "2024-01-08");
        assert_eq!(wb.get_display(0, 6, 2), "45292");
        assert_eq!(wb.get_display(0, 6, 3), "0.25");

        // Lookup & Dynamic Arrays
        wb.set_cell(0, 7, 0, "Q1");
        wb.set_cell(0, 7, 1, "Q2");
        wb.set_cell(0, 7, 2, "Q3");
        wb.set_cell(0, 8, 0, "100");
        wb.set_cell(0, 8, 1, "200");
        wb.set_cell(0, 8, 2, "100");
        wb.set_cell(0, 9, 0, "=CHOOSE(2,\"a\",\"b\",\"c\")");
        wb.set_cell(0, 9, 1, "=HLOOKUP(\"Q2\",A8:C9,2,FALSE)");
        wb.set_cell(0, 9, 2, "=ROWS(A8:C9)");
        wb.set_cell(0, 9, 3, "=COLUMNS(A8:C9)");
        wb.set_cell(0, 9, 4, "=ROW()");
        wb.set_cell(0, 9, 5, "=COLUMN()");
        assert_eq!(wb.get_display(0, 9, 0), "b");
        assert_eq!(wb.get_display(0, 9, 1), "200");
        assert_eq!(wb.get_display(0, 9, 2), "2");
        assert_eq!(wb.get_display(0, 9, 3), "3");
        assert_eq!(wb.get_display(0, 9, 4), "10");
        assert_eq!(wb.get_display(0, 9, 5), "6");

        let uniq = wb.eval_formula_array(0, "=UNIQUE(I9:I9)").unwrap();
        assert_eq!(uniq.len(), 1);
        wb.set_cell(0, 10, 0, "30");
        wb.set_cell(0, 11, 0, "10");
        wb.set_cell(0, 12, 0, "20");
        wb.set_cell(0, 13, 0, "10");
        let u = wb.eval_formula_array(0, "=UNIQUE(A11:A14)").unwrap();
        assert_eq!(u.len(), 3);
        let sorted = wb.eval_formula_array(0, "=SORT(A11:A13,1,1)").unwrap();
        assert_eq!(sorted[0][0].display(), "10");
        assert_eq!(sorted[2][0].display(), "30");
        let filt = wb
            .eval_formula_array(0, "=FILTER(A11:A14,A11:A14>=20)")
            .unwrap();
        assert_eq!(filt.len(), 2);
        assert_eq!(filt[0][0].display(), "30");
        assert_eq!(filt[1][0].display(), "20");
    }

    #[test]
    fn row_col_insert_delete_shifts_formulas_and_respects_anchors() {
        let mut wb = Workbook::new("Shift");
        wb.set_cell(0, 0, 0, "10"); // A1
        wb.set_cell(0, 1, 0, "20"); // A2
        wb.set_cell(0, 2, 0, "30"); // A3
        wb.set_cell(0, 3, 0, "=A1+A2+A3+$A$1"); // A4 -> 10+20+30+10 = 70
        let s2 = wb.add_sheet("Other");
        wb.set_cell(s2, 0, 0, "=Sheet1!A3*2"); // 60

        // Insert row at index 1 (before row 2 / A2)
        wb.insert_row(0, 1);
        assert_eq!(wb.sheets[0].cells[&(4, 0)].raw, "=A1+A3+A4+$A$1");
        assert_eq!(wb.get_display(0, 4, 0), "70");
        assert_eq!(wb.sheets[s2].cells[&(0, 0)].raw, "=Sheet1!A4*2");
        assert_eq!(wb.get_display(s2, 0, 0), "60");

        // Delete row at index 2 (row 3 / value 20) -> A3 becomes #REF!
        wb.delete_row(0, 2);
        assert_eq!(wb.sheets[0].cells[&(3, 0)].raw, "=A1+#REF!+A3+$A$1");
        assert_eq!(wb.get_display(0, 3, 0), "#REF!");
        assert_eq!(wb.sheets[s2].cells[&(0, 0)].raw, "=Sheet1!A3*2");
        assert_eq!(wb.get_display(s2, 0, 0), "60");

        // Column insert / delete with mixed anchors ($A2)
        wb.set_cell(0, 0, 1, "5"); // B1
        wb.set_cell(0, 0, 2, "=B1+$A1"); // C1
        wb.insert_col(0, 1); // insert before col B
        assert_eq!(wb.sheets[0].cells[&(0, 3)].raw, "=C1+$A1");
        wb.delete_col(0, 2); // delete col C (value 5)
        assert_eq!(wb.sheets[0].cells[&(0, 2)].raw, "=#REF!+$A1");
        assert_eq!(wb.get_display(0, 0, 2), "#REF!");
    }

    #[test]
    fn large_workbook_5000_formulas_incremental_recalc() {
        let mut wb = Workbook::new("Stress5K");
        for r in 0..5_200 {
            wb.set_cell(0, r, 0, (r as f64).to_string());
            wb.set_cell(0, r, 1, format!("=A{}*3+1", r + 1));
        }
        // Editing a single input cell must only recalculate its single dependent formula.
        wb.set_cell(0, 2_500, 0, "100");
        assert_eq!(wb.get_display(0, 2_500, 1), "301");
        assert_eq!(wb.last_recalc_count, 1);
    }
}
