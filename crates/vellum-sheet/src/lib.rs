//! Vellum Grid spreadsheet engine: sparse cell storage, true incremental
//! dependency-graph recalculation (only recomputing affected downstream cells),
//! cycle detection (`#CIRC!`), 50+ Excel-compatible functions (math, stats,
//! lookup, logical, financial, text, date), data validation, conditional
//! formatting, pivot aggregation, and XLSX/ODS/CSV/PDF export.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use vellum_core::{ChartKind, ChartSpec, ColorRgba, Result};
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
                if n.fract() == 0.0 && n.abs() < 1e14 {
                    format!("{}", *n as i64)
                } else {
                    format!("{n:.4}")
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_string()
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CellFormat {
    pub bold: bool,
    pub italic: bool,
    pub number_format: NumberFormat,
    pub bg_color: Option<ColorRgba>,
    pub fg_color: Option<ColorRgba>,
}

impl Default for CellFormat {
    fn default() -> Self {
        Self {
            bold: false,
            italic: false,
            number_format: NumberFormat::General,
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
            let va = a
                .get(col)
                .and_then(|x| x.as_ref())
                .map(|x| x.formatted())
                .unwrap_or_default();
            let vb = b
                .get(col)
                .and_then(|x| x.as_ref())
                .map(|x| x.formatted())
                .unwrap_or_default();
            let ord = match (va.parse::<f64>(), vb.parse::<f64>()) {
                (Ok(na), Ok(nb)) => na.partial_cmp(&nb).unwrap_or(std::cmp::Ordering::Equal),
                _ => va.to_lowercase().cmp(&vb.to_lowercase()),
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
            let refs = self.extract_formula_refs(coord.0, formula);
            for target in &refs {
                self.rev_deps.entry(*target).or_default().push(coord);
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

    fn extract_formula_refs(&self, si: usize, formula: &str) -> Vec<CellCoord> {
        let mut refs = Vec::new();
        let mut tok = String::new();
        let mut in_str = false;
        let flush = |t: &str, out: &mut Vec<CellCoord>| {
            if t.is_empty() {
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
                flush(&tok, &mut refs);
                tok.clear();
            }
        }
        flush(&tok, &mut refs);
        refs
    }

    fn eval_cell_cached(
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
                    self.eval_expr(si, formula.trim(), cache, visiting)
                } else {
                    cell.value.clone()
                }
            }
        };
        visiting.remove(&key);
        cache.insert(key, val.clone());
        val
    }

    fn eval_expr(
        &self,
        si: usize,
        expr: &str,
        cache: &mut HashMap<CellCoord, CellValue>,
        visiting: &mut HashSet<CellCoord>,
    ) -> CellValue {
        let e = expr.trim();
        if e.is_empty() {
            return CellValue::Empty;
        }
        if let Some(mapped) = self.named_ranges.get(e) {
            return self.eval_expr(si, mapped, cache, visiting);
        }
        if let Ok(n) = e.parse::<f64>() {
            return CellValue::Number(n);
        }
        if e.eq_ignore_ascii_case("TRUE") {
            return CellValue::Bool(true);
        }
        if e.eq_ignore_ascii_case("FALSE") {
            return CellValue::Bool(false);
        }
        if e.starts_with('"') && e.ends_with('"') && e.len() >= 2 {
            return CellValue::Text(e[1..e.len() - 1].to_string());
        }
        if let Some(open) = e.find('(') {
            if e.ends_with(')')
                && matching_outer_parens(&e[open..])
                && e[..open]
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            {
                let fname = e[..open].to_ascii_uppercase();
                let args = split_args(&e[open + 1..e.len() - 1]);
                return self.eval_function(si, &fname, &args, cache, visiting);
            }
        }
        if e.starts_with('(') && e.ends_with(')') && matching_outer_parens(e) {
            return self.eval_expr(si, &e[1..e.len() - 1], cache, visiting);
        }
        for ops in [
            vec!["<=", ">=", "<>", "=", "<", ">"],
            vec!["&"],
            vec!["+", "-"],
            vec!["*", "/"],
            vec!["^"],
        ] {
            if let Some((lhs, op, rhs)) = split_binary_op(e, &ops) {
                let lv = self.eval_expr(si, lhs, cache, visiting);
                let rv = self.eval_expr(si, rhs, cache, visiting);
                if matches!(lv, CellValue::Error(_)) {
                    return lv;
                }
                if matches!(rv, CellValue::Error(_)) {
                    return rv;
                }
                return apply_op(&lv, op, &rv);
            }
        }
        if let Some((target_si, r, c)) = self.resolve_ref(si, e) {
            return self.eval_cell_cached(target_si, r, c, cache, visiting);
        }
        CellValue::Error("#NAME?".into())
    }

    fn eval_function(
        &self,
        si: usize,
        name: &str,
        args: &[String],
        cache: &mut HashMap<CellCoord, CellValue>,
        visiting: &mut HashSet<CellCoord>,
    ) -> CellValue {
        macro_rules! num_arg {
            ($i:expr, $def:expr) => {
                args.get($i)
                    .map(|a| self.eval_expr(si, a, cache, visiting))
                    .and_then(|v| v.as_f64())
                    .unwrap_or($def)
            };
        }
        macro_rules! str_arg {
            ($i:expr) => {
                args.get($i)
                    .map(|a| self.eval_expr(si, a, cache, visiting).display())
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
                if args.len() < 2 {
                    return CellValue::Error("#VALUE!".into());
                }
                let a = self.collect_numbers(si, &args[0..1], cache, visiting);
                let b = self.collect_numbers(si, &args[1..2], cache, visiting);
                CellValue::Number(a.iter().zip(b.iter()).map(|(x, y)| x * y).sum())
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
            "VLOOKUP" => {
                if args.len() < 3 {
                    return CellValue::Error("#VALUE!".into());
                }
                let needle = self.eval_expr(si, &args[0], cache, visiting).display();
                let col_idx = (num_arg!(2, 1.0) as usize).max(1) - 1;
                if let Some((start, end)) = args[1].trim().split_once(':') {
                    if let (Some((s1, r1, c1)), Some((_, r2, _))) =
                        (self.resolve_ref(si, start), self.resolve_ref(si, end))
                    {
                        for r in r1.min(r2)..=r1.max(r2) {
                            let k = self.eval_cell_cached(s1, r, c1, cache, visiting).display();
                            if k.eq_ignore_ascii_case(&needle) {
                                return self.eval_cell_cached(s1, r, c1 + col_idx, cache, visiting);
                            }
                        }
                    }
                }
                CellValue::Error("#N/A".into())
            }
            "INDEX" => {
                if args.len() < 2 {
                    return CellValue::Error("#VALUE!".into());
                }
                let vals = self.collect_values(si, &args[0..1], cache, visiting);
                let idx = (num_arg!(1, 1.0) as usize).saturating_sub(1);
                vals.get(idx)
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
                if rate == 0.0 {
                    CellValue::Number(-pv / nper)
                } else {
                    let f = (1.0 + rate).powf(nper);
                    CellValue::Number(-pv * rate * f / (f - 1.0))
                }
            }
            "FV" => {
                let rate = num_arg!(0, 0.0);
                let nper = num_arg!(1, 0.0);
                let pmt = num_arg!(2, 0.0);
                let pv = num_arg!(3, 0.0);
                if rate == 0.0 {
                    CellValue::Number(-(pv + pmt * nper))
                } else {
                    let f = (1.0 + rate).powf(nper);
                    CellValue::Number(-(pv * f + pmt * (f - 1.0) / rate))
                }
            }
            "PV" => {
                let rate = num_arg!(0, 0.0);
                let nper = num_arg!(1, 0.0);
                let pmt = num_arg!(2, 0.0);
                if rate == 0.0 {
                    CellValue::Number(-pmt * nper)
                } else {
                    CellValue::Number(-pmt * (1.0 - (1.0 + rate).powf(-nper)) / rate)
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
            "SQRT" => unary_num(self, si, args, cache, visiting, f64::sqrt),
            "INT" | "FLOOR" => unary_num(self, si, args, cache, visiting, f64::floor),
            "CEIL" | "CEILING" => unary_num(self, si, args, cache, visiting, f64::ceil),
            "LN" => unary_num(self, si, args, cache, visiting, f64::ln),
            "LOG" | "LOG10" => unary_num(self, si, args, cache, visiting, f64::log10),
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
                CellValue::Number((v * mult).ceil() / mult)
            }
            "ROUNDDOWN" => {
                let v = num_arg!(0, 0.0);
                let mult = 10f64.powi(num_arg!(1, 0.0) as i32);
                CellValue::Number((v * mult).floor() / mult)
            }
            "POWER" => CellValue::Number(num_arg!(0, 0.0).powf(num_arg!(1, 1.0))),
            "MOD" => {
                let b = num_arg!(1, 0.0);
                if b == 0.0 {
                    CellValue::Error("#DIV/0!".into())
                } else {
                    CellValue::Number(num_arg!(0, 0.0) % b)
                }
            }
            // Text
            "LEN" => CellValue::Number(str_arg!(0).chars().count() as f64),
            "UPPER" => CellValue::Text(str_arg!(0).to_uppercase()),
            "LOWER" => CellValue::Text(str_arg!(0).to_lowercase()),
            "TRIM" => CellValue::Text(str_arg!(0).trim().to_string()),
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
            "SUBSTITUTE" => CellValue::Text(str_arg!(0).replace(&str_arg!(1), &str_arg!(2))),
            "FIND" => {
                let needle = str_arg!(0);
                let hay = str_arg!(1);
                hay.find(&needle)
                    .map(|p| CellValue::Number((p + 1) as f64))
                    .unwrap_or_else(|| CellValue::Error("#VALUE!".into()))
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
            // Date helpers (simple ISO YYYY-MM-DD)
            "YEAR" => parse_iso_date(&str_arg!(0))
                .map(|(y, _, _)| CellValue::Number(y as f64))
                .unwrap_or_else(|| CellValue::Error("#VALUE!".into())),
            "MONTH" => parse_iso_date(&str_arg!(0))
                .map(|(_, m, _)| CellValue::Number(m as f64))
                .unwrap_or_else(|| CellValue::Error("#VALUE!".into())),
            "DAY" => parse_iso_date(&str_arg!(0))
                .map(|(_, _, d)| CellValue::Number(d as f64))
                .unwrap_or_else(|| CellValue::Error("#VALUE!".into())),
            _ => CellValue::Error(format!("#NAME? ({name})")),
        }
    }

    fn collect_values(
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

    fn collect_numbers(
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

    fn resolve_ref(&self, current_si: usize, raw: &str) -> Option<CellCoord> {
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
        for sheet in &self.sheets {
            let (rows, cols) = sheet.max_bounds();
            let show_cols = cols.clamp(1, 10);
            let headers: Vec<String> = (0..show_cols)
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
                    (0..show_cols)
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
            doc.add_paginated_table(
                &format!("{} — {}", self.title, sheet.name),
                &vec![cw; show_cols],
                &headers,
                &data_rows,
                792.0,
                612.0,
                8.5,
            );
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

fn matches_criteria(val: &CellValue, crit: &str) -> bool {
    let c = crit.trim();
    for op in [">=", "<=", "<>", ">", "<", "="] {
        if let Some(rest) = c.strip_prefix(op) {
            if let (Some(a), Ok(b)) = (val.as_f64(), rest.trim().parse::<f64>()) {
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
        }
    }
    val.display().eq_ignore_ascii_case(c)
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

fn split_args(s: &str) -> Vec<String> {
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
    for (i, c) in s.char_indices() {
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

fn split_binary_op<'a>(
    expr: &'a str,
    ops: &[&'static str],
) -> Option<(&'a str, &'static str, &'a str)> {
    let mut depth = 0i32;
    let mut in_str = false;
    let bytes = expr.as_bytes();
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        let b = bytes[i];
        if b == b'"' {
            in_str = !in_str;
            continue;
        }
        if in_str {
            continue;
        }
        if b == b')' {
            depth += 1;
            continue;
        }
        if b == b'(' {
            depth -= 1;
            continue;
        }
        if depth != 0 {
            continue;
        }
        for &op in ops {
            let olen = op.len();
            if i + 1 >= olen && &expr[i + 1 - olen..i + 1] == op {
                let lhs = expr[..i + 1 - olen].trim();
                let rhs = expr[i + 1..].trim();
                if !lhs.is_empty() && !rhs.is_empty() {
                    return Some((lhs, op, rhs));
                }
            }
        }
    }
    None
}

fn apply_op(lv: &CellValue, op: &str, rv: &CellValue) -> CellValue {
    match op {
        "&" => CellValue::Text(format!("{}{}", lv.display(), rv.display())),
        "=" => CellValue::Bool(lv.display() == rv.display()),
        "<>" => CellValue::Bool(lv.display() != rv.display()),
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
}
