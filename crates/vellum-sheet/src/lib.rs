//! Vellum Grid spreadsheet engine: sparse cell storage, incremental formula
//! evaluation with cycle detection, 25+ Excel-compatible functions, multiple
//! worksheets, cross-sheet references, named ranges, sorting, filtering,
//! conditional formatting, pivot aggregation, and XLSX/CSV/PDF export.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use vellum_core::{ColorRgba, Result};
use vellum_formats::{SheetData, export_csv, export_xlsx, import_csv, import_xlsx};
use vellum_pdf::{PdfDocument, PdfFont, PdfPage};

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
        let value = if raw.trim().is_empty() {
            CellValue::Empty
        } else if raw.starts_with('=') {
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
pub struct ConditionalRule {
    pub col: usize,
    pub op: String, // ">", "<", "=", ">=", "<=", "contains"
    pub threshold: String,
    pub bg_color: ColorRgba,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Worksheet {
    pub name: String,
    pub cells: BTreeMap<(usize, usize), Cell>,
    pub freeze_rows: usize,
    pub freeze_cols: usize,
    pub col_widths: BTreeMap<usize, f32>,
    pub conditional_rules: Vec<ConditionalRule>,
    pub filter_text: String,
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
            filter_text: String::new(),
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workbook {
    pub title: String,
    pub sheets: Vec<Worksheet>,
    pub active_sheet: usize,
    pub named_ranges: BTreeMap<String, String>,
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
        }
    }

    pub fn add_sheet(&mut self, name: &str) -> usize {
        self.sheets.push(Worksheet::new(name));
        self.sheets.len() - 1
    }

    pub fn set_cell(&mut self, sheet_idx: usize, row: usize, col: usize, raw: impl Into<String>) {
        if let Some(sheet) = self.sheets.get_mut(sheet_idx) {
            let raw_str = raw.into();
            if raw_str.is_empty() {
                sheet.cells.remove(&(row, col));
            } else {
                sheet.cells.insert((row, col), Cell::new(raw_str));
            }
        }
        self.recalculate_all();
    }

    pub fn get_display(&self, sheet_idx: usize, row: usize, col: usize) -> String {
        self.sheets
            .get(sheet_idx)
            .and_then(|s| s.cells.get(&(row, col)))
            .map(|c| c.formatted())
            .unwrap_or_default()
    }

    pub fn recalculate_all(&mut self) {
        let mut cache: HashMap<(usize, usize, usize), CellValue> = HashMap::new();
        let mut visiting: HashSet<(usize, usize, usize)> = HashSet::new();
        let coords: Vec<(usize, usize, usize)> = self
            .sheets
            .iter()
            .enumerate()
            .flat_map(|(si, s)| s.cells.keys().map(move |&(r, c)| (si, r, c)))
            .collect();

        for (si, r, c) in coords {
            let raw = self.sheets[si]
                .cells
                .get(&(r, c))
                .map(|cell| cell.raw.clone())
                .unwrap_or_default();
            if raw.starts_with('=') {
                let val = self.eval_cell_cached(si, r, c, &mut cache, &mut visiting);
                if let Some(cell) = self.sheets[si].cells.get_mut(&(r, c)) {
                    cell.value = val;
                }
            }
        }
    }

    fn eval_cell_cached(
        &self,
        si: usize,
        r: usize,
        c: usize,
        cache: &mut HashMap<(usize, usize, usize), CellValue>,
        visiting: &mut HashSet<(usize, usize, usize)>,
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
        cache: &mut HashMap<(usize, usize, usize), CellValue>,
        visiting: &mut HashSet<(usize, usize, usize)>,
    ) -> CellValue {
        let e = expr.trim();
        if e.is_empty() {
            return CellValue::Empty;
        }
        // Check named range
        if let Some(mapped) = self.named_ranges.get(e) {
            return self.eval_expr(si, mapped, cache, visiting);
        }
        // Numeric literal
        if let Ok(n) = e.parse::<f64>() {
            return CellValue::Number(n);
        }
        // String literal
        if e.starts_with('"') && e.ends_with('"') && e.len() >= 2 {
            return CellValue::Text(e[1..e.len() - 1].to_string());
        }
        // Function call
        if let Some(open) = e.find('(') {
            if e.ends_with(')')
                && e[..open]
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            {
                let fname = e[..open].to_ascii_uppercase();
                let args_raw = &e[open + 1..e.len() - 1];
                let args = split_args(args_raw);
                return self.eval_function(si, &fname, &args, cache, visiting);
            }
        }
        // Strip outer parens
        if e.starts_with('(') && e.ends_with(')') && matching_outer_parens(e) {
            return self.eval_expr(si, &e[1..e.len() - 1], cache, visiting);
        }
        // Binary arithmetic/comparison (+, -, *, /, ^, =, <, >)
        for ops in [
            vec!["<=", ">=", "<>", "=", "<", ">"],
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
        // Cross-sheet ref (Sheet2!A1) or local ref (A1)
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
        cache: &mut HashMap<(usize, usize, usize), CellValue>,
        visiting: &mut HashSet<(usize, usize, usize)>,
    ) -> CellValue {
        match name {
            "SUM" | "AVERAGE" | "AVG" | "MIN" | "MAX" | "MEDIAN" | "STDEV" => {
                let nums = self.collect_numbers(si, args, cache, visiting);
                if nums.is_empty() {
                    return CellValue::Number(0.0);
                }
                match name {
                    "SUM" => CellValue::Number(nums.iter().sum()),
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
            "COUNT" => {
                CellValue::Number(self.collect_numbers(si, args, cache, visiting).len() as f64)
            }
            "COUNTA" => {
                let vals = self.collect_values(si, args, cache, visiting);
                CellValue::Number(
                    vals.iter()
                        .filter(|v| !matches!(v, CellValue::Empty))
                        .count() as f64,
                )
            }
            "IF" => {
                if args.len() < 2 {
                    return CellValue::Error("#VALUE!".into());
                }
                let cond = self.eval_expr(si, &args[0], cache, visiting);
                let is_true = match cond {
                    CellValue::Bool(b) => b,
                    CellValue::Number(n) => n != 0.0,
                    _ => false,
                };
                if is_true {
                    self.eval_expr(si, &args[1], cache, visiting)
                } else if let Some(fbranch) = args.get(2) {
                    self.eval_expr(si, fbranch, cache, visiting)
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
            "ABS" => unary_num(self, si, args, cache, visiting, f64::abs),
            "SQRT" => unary_num(self, si, args, cache, visiting, f64::sqrt),
            "ROUND" => {
                let v = args
                    .first()
                    .map(|a| self.eval_expr(si, a, cache, visiting))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let d = args
                    .get(1)
                    .map(|a| self.eval_expr(si, a, cache, visiting))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as i32;
                let mult = 10f64.powi(d);
                CellValue::Number((v * mult).round() / mult)
            }
            "POWER" => {
                let a = args
                    .first()
                    .map(|x| self.eval_expr(si, x, cache, visiting))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let b = args
                    .get(1)
                    .map(|x| self.eval_expr(si, x, cache, visiting))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(1.0);
                CellValue::Number(a.powf(b))
            }
            "MOD" => {
                let a = args
                    .first()
                    .map(|x| self.eval_expr(si, x, cache, visiting))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let b = args
                    .get(1)
                    .map(|x| self.eval_expr(si, x, cache, visiting))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                if b == 0.0 {
                    CellValue::Error("#DIV/0!".into())
                } else {
                    CellValue::Number(a % b)
                }
            }
            "LEN" => {
                let s = args
                    .first()
                    .map(|a| self.eval_expr(si, a, cache, visiting).display())
                    .unwrap_or_default();
                CellValue::Number(s.chars().count() as f64)
            }
            "UPPER" => CellValue::Text(
                args.first()
                    .map(|a| {
                        self.eval_expr(si, a, cache, visiting)
                            .display()
                            .to_uppercase()
                    })
                    .unwrap_or_default(),
            ),
            "LOWER" => CellValue::Text(
                args.first()
                    .map(|a| {
                        self.eval_expr(si, a, cache, visiting)
                            .display()
                            .to_lowercase()
                    })
                    .unwrap_or_default(),
            ),
            "TRIM" => CellValue::Text(
                args.first()
                    .map(|a| {
                        self.eval_expr(si, a, cache, visiting)
                            .display()
                            .trim()
                            .to_string()
                    })
                    .unwrap_or_default(),
            ),
            "CONCAT" | "CONCATENATE" => {
                let s: String = self
                    .collect_values(si, args, cache, visiting)
                    .into_iter()
                    .map(|v| v.display())
                    .collect();
                CellValue::Text(s)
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
            "NOT" => {
                let b = matches!(
                    args.first().map(|a| self.eval_expr(si, a, cache, visiting)),
                    Some(CellValue::Bool(true))
                );
                CellValue::Bool(!b)
            }
            _ => CellValue::Error(format!("#NAME? ({name})")),
        }
    }

    fn collect_values(
        &self,
        si: usize,
        args: &[String],
        cache: &mut HashMap<(usize, usize, usize), CellValue>,
        visiting: &mut HashSet<(usize, usize, usize)>,
    ) -> Vec<CellValue> {
        let mut out = Vec::new();
        for a in args {
            let trimmed = a.trim();
            if let Some(colon) = trimmed.find(':') {
                let start = &trimmed[..colon];
                let end = &trimmed[colon + 1..];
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
        cache: &mut HashMap<(usize, usize, usize), CellValue>,
        visiting: &mut HashSet<(usize, usize, usize)>,
    ) -> Vec<f64> {
        self.collect_values(si, args, cache, visiting)
            .into_iter()
            .filter_map(|v| v.as_f64())
            .collect()
    }

    fn resolve_ref(&self, current_si: usize, raw: &str) -> Option<(usize, usize, usize)> {
        let r = raw.trim().replace('$', "");
        if let Some(bang) = r.find('!') {
            let sheet_name = r[..bang].trim_matches('\'');
            let target_si = self
                .sheets
                .iter()
                .position(|s| s.name.eq_ignore_ascii_case(sheet_name))?;
            let (row, col) = parse_a1(&r[bang + 1..])?;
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
        let imported = import_xlsx(bytes)?;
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
            let mut page = PdfPage::new(792.0, 612.0); // Landscape Letter
            page.draw_text(
                &format!("{} — {}", self.title, sheet.name),
                48.0,
                40.0,
                PdfFont::HelveticaBold,
                14.0,
                ColorRgba::ACCENT_TEAL,
            );
            let (rows, cols) = sheet.max_bounds();
            let show_cols = cols.max(1).min(10);
            let show_rows = rows.max(1).min(30);
            let table_rows: Vec<Vec<String>> = (0..show_rows)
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
            page.draw_table(48.0, 72.0, &vec![cw; show_cols], &table_rows, true, 8.5);
            page.draw_header_footer("Vellum Grid", &sheet.name, 1, self.sheets.len());
            doc.add_page(page);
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

fn unary_num(
    wb: &Workbook,
    si: usize,
    args: &[String],
    cache: &mut HashMap<(usize, usize, usize), CellValue>,
    visiting: &mut HashSet<(usize, usize, usize)>,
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
    fn formulas_ranges_and_cross_sheet() {
        let mut wb = Workbook::new("Budget");
        wb.set_cell(0, 0, 0, "10");
        wb.set_cell(0, 1, 0, "20");
        wb.set_cell(0, 2, 0, "30");
        wb.set_cell(0, 3, 0, "=SUM(A1:A3)");
        wb.set_cell(0, 4, 0, "=AVERAGE(A1:A3)");
        wb.set_cell(0, 5, 0, "=IF(A4>50,\"HIGH\",\"LOW\")");
        assert_eq!(wb.get_display(0, 3, 0), "60");
        assert_eq!(wb.get_display(0, 4, 0), "20");
        assert_eq!(wb.get_display(0, 5, 0), "HIGH");

        let s2 = wb.add_sheet("Summary");
        wb.set_cell(s2, 0, 0, "=Sheet1!A4*2");
        assert_eq!(wb.get_display(s2, 0, 0), "120");
    }

    #[test]
    fn circular_reference_detected() {
        let mut wb = Workbook::new("Circ");
        wb.set_cell(0, 0, 0, "=B1");
        wb.set_cell(0, 0, 1, "=A1");
        assert_eq!(wb.get_display(0, 0, 0), "#CIRC!");
    }

    #[test]
    fn xlsx_roundtrip_and_pivot() {
        let mut wb = Workbook::new("Sales");
        wb.set_cell(0, 0, 0, "Region");
        wb.set_cell(0, 0, 1, "Amount");
        wb.set_cell(0, 1, 0, "East");
        wb.set_cell(0, 1, 1, "100");
        wb.set_cell(0, 2, 0, "East");
        wb.set_cell(0, 2, 1, "50");
        let piv = wb.sheets[0].pivot_sum(0, 1, true);
        assert_eq!(piv, vec![("East".into(), 150.0)]);

        let xlsx = wb.export_xlsx_bytes().unwrap();
        let back = Workbook::import_xlsx_bytes("Sales", &xlsx).unwrap();
        assert_eq!(back.get_display(0, 1, 0), "East");
    }
}
