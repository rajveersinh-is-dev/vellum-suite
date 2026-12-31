//! Spreadsheet interaction domain logic for Vellum Grid:
//! multi-cell range selection, TSV clipboard copy/paste, auto-fill series,
//! merged-cell helpers, auto-filter state, and viewport virtualization bounds.

use std::collections::{BTreeMap, HashSet};
use vellum_sheet::{Workbook, Worksheet, col_to_a1, parse_a1};

const WEEKDAYS_SHORT: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const WEEKDAYS_LONG: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
const MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const MONTHS_LONG: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Normalized inclusive rectangular selection `(r1, c1)..=(r2, c2)`.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionRange {
    pub r1: usize,
    pub c1: usize,
    pub r2: usize,
    pub c2: usize,
}

impl SelectionRange {
    /// Creates a normalized selection range where `r1 <= r2` and `c1 <= c2`.
    pub fn new(r1: usize, c1: usize, r2: usize, c2: usize) -> Self {
        Self {
            r1: r1.min(r2),
            c1: c1.min(c2),
            r2: r1.max(r2),
            c2: c1.max(c2),
        }
    }

    /// Creates a single-cell selection.
    #[allow(dead_code)]
    pub fn single(r: usize, c: usize) -> Self {
        Self::new(r, c, r, c)
    }

    /// Creates a normalized selection from an anchor cell and active cursor cell.
    #[allow(dead_code)]
    pub fn from_anchor_cursor(anchor: (usize, usize), cursor: (usize, usize)) -> Self {
        Self::new(anchor.0, anchor.1, cursor.0, cursor.1)
    }

    pub fn contains(&self, r: usize, c: usize) -> bool {
        r >= self.r1 && r <= self.r2 && c >= self.c1 && c <= self.c2
    }

    #[allow(dead_code)]
    pub fn rows(&self) -> usize {
        self.r2 - self.r1 + 1
    }

    #[allow(dead_code)]
    pub fn cols(&self) -> usize {
        self.c2 - self.c1 + 1
    }

    #[allow(dead_code)]
    pub fn cell_count(&self) -> usize {
        self.rows().saturating_mul(self.cols())
    }

    #[allow(dead_code)]
    pub fn to_a1_range(&self) -> String {
        if self.r1 == self.r2 && self.c1 == self.c2 {
            format!("{}{}", col_to_a1(self.c1), self.r1 + 1)
        } else {
            format!(
                "{}{}:{}{}",
                col_to_a1(self.c1),
                self.r1 + 1,
                col_to_a1(self.c2),
                self.r2 + 1
            )
        }
    }
}

/// Copies a rectangular selection as tab-separated values, preserving raw formulas.
#[allow(dead_code)]
pub fn copy_range_tsv(sheet: &Worksheet, range: SelectionRange) -> String {
    let mut lines = Vec::with_capacity(range.rows());
    for r in range.r1..=range.r2 {
        let mut fields = Vec::with_capacity(range.cols());
        for c in range.c1..=range.c2 {
            let raw = sheet
                .cells
                .get(&(r, c))
                .map(|cell| cell.raw.as_str())
                .unwrap_or("");
            // Preserve raw formulas verbatim; escape embedded tabs/newlines only when needed.
            if raw.contains('\t') || raw.contains('\n') || raw.contains('\r') || raw.contains('"') {
                fields.push(format!("\"{}\"", raw.replace('"', "\"\"")));
            } else {
                fields.push(raw.to_string());
            }
        }
        lines.push(fields.join("\t"));
    }
    lines.join("\n")
}

/// Parses a single TSV line honoring double-quoted fields.
fn parse_tsv_rows(tsv: &str) -> Vec<Vec<String>> {
    if tsv.is_empty() {
        return Vec::new();
    }
    let mut rows = Vec::new();
    let mut current_row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = tsv.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if field.is_empty() => in_quotes = true,
                '\t' => {
                    current_row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    current_row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut current_row));
                }
                '\n' => {
                    current_row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut current_row));
                }
                other => field.push(other),
            }
        }
    }

    if !field.is_empty() || !current_row.is_empty() {
        current_row.push(field);
        rows.push(current_row);
    }
    rows
}

/// Pastes TSV text starting at `(start_row, start_col)`, preserving formulas verbatim,
/// and returns the pasted destination `SelectionRange`.
#[allow(dead_code)]
pub fn paste_range_tsv(
    wb: &mut Workbook,
    sheet_idx: usize,
    start_row: usize,
    start_col: usize,
    tsv: &str,
) -> SelectionRange {
    let parsed = parse_tsv_rows(tsv);
    if parsed.is_empty() {
        return SelectionRange::single(start_row, start_col);
    }
    let mut max_r = start_row;
    let mut max_c = start_col;
    for (dr, row) in parsed.iter().enumerate() {
        let r = start_row + dr;
        max_r = max_r.max(r);
        for (dc, val) in row.iter().enumerate() {
            let c = start_col + dc;
            max_c = max_c.max(c);
            wb.set_cell(sheet_idx, r, c, val.as_str());
        }
    }
    SelectionRange::new(start_row, start_col, max_r, max_c)
}

/// Clears all cell contents inside `range` and triggers formula recalculation.
#[allow(dead_code)]
pub fn clear_range(wb: &mut Workbook, sheet_idx: usize, range: SelectionRange) {
    if let Some(sheet) = wb.sheets.get_mut(sheet_idx) {
        sheet.cells.retain(|&(r, c), _| !range.contains(r, c));
        wb.rebuild_dependency_graph();
        wb.recalculate_all();
    }
}

/// Direction to extend an auto-fill / drag-fill series.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillDirection {
    Down,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextSeriesKind {
    WeekdayShort,
    WeekdayLong,
    MonthShort,
    MonthLong,
}

fn match_cycle(raw: &str, list: &[&str]) -> Option<usize> {
    let trimmed = raw.trim();
    list.iter()
        .position(|item| item.eq_ignore_ascii_case(trimmed))
}

fn detect_text_series(raw: &str) -> Option<(TextSeriesKind, usize)> {
    if let Some(i) = match_cycle(raw, &WEEKDAYS_SHORT) {
        return Some((TextSeriesKind::WeekdayShort, i));
    }
    if let Some(i) = match_cycle(raw, &WEEKDAYS_LONG) {
        return Some((TextSeriesKind::WeekdayLong, i));
    }
    if let Some(i) = match_cycle(raw, &MONTHS_SHORT) {
        return Some((TextSeriesKind::MonthShort, i));
    }
    if let Some(i) = match_cycle(raw, &MONTHS_LONG) {
        return Some((TextSeriesKind::MonthLong, i));
    }
    None
}

fn text_series_value(kind: TextSeriesKind, idx: usize) -> &'static str {
    match kind {
        TextSeriesKind::WeekdayShort => WEEKDAYS_SHORT[idx % WEEKDAYS_SHORT.len()],
        TextSeriesKind::WeekdayLong => WEEKDAYS_LONG[idx % WEEKDAYS_LONG.len()],
        TextSeriesKind::MonthShort => MONTHS_SHORT[idx % MONTHS_SHORT.len()],
        TextSeriesKind::MonthLong => MONTHS_LONG[idx % MONTHS_LONG.len()],
    }
}

fn text_series_len(kind: TextSeriesKind) -> usize {
    match kind {
        TextSeriesKind::WeekdayShort | TextSeriesKind::WeekdayLong => 7,
        TextSeriesKind::MonthShort | TextSeriesKind::MonthLong => 12,
    }
}

fn format_number(n: f64) -> String {
    if (n.fract()).abs() < 1e-10 && n.abs() < 1e15 {
        format!("{}", n.round() as i64)
    } else {
        let s = format!("{n:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Shifts relative A1 cell references in a formula by `(dr, dc)` while preserving
/// absolute references (`$A$1`, `$A1`, `A$1`) and string literals.
pub fn shift_relative_formula(formula: &str, dr: isize, dc: isize) -> String {
    let bytes = formula.as_bytes();
    let mut out = String::with_capacity(formula.len() + 8);
    let mut i = 0;
    let mut in_quotes = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            out.push(b as char);
            if b == b'"' {
                in_quotes = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_quotes = true;
            out.push('"');
            i += 1;
            continue;
        }

        let prev_is_ident = i > 0
            && (bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'.');

        if !prev_is_ident && (b == b'$' || b.is_ascii_alphabetic()) {
            let start = i;
            let mut abs_col = false;
            if bytes[i] == b'$' {
                abs_col = true;
                i += 1;
            }
            let col_start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            let col_end = i;
            let mut abs_row = false;
            if i < bytes.len() && bytes[i] == b'$' {
                abs_row = true;
                i += 1;
            }
            let row_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let row_end = i;

            let next_is_ident = i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'_'
                    || bytes[i] == b'('
                    || bytes[i] == b'!');

            if col_end > col_start && row_end > row_start && !next_is_ident {
                let col_str = &formula[col_start..col_end];
                let row_str = &formula[row_start..row_end];
                let addr = format!("{col_str}{row_str}");
                if let Some((r, c)) = parse_a1(&addr) {
                    let new_r = if abs_row {
                        r
                    } else {
                        (r as isize + dr).max(0) as usize
                    };
                    let new_c = if abs_col {
                        c
                    } else {
                        (c as isize + dc).max(0) as usize
                    };
                    if abs_col {
                        out.push('$');
                    }
                    out.push_str(&col_to_a1(new_c));
                    if abs_row {
                        out.push('$');
                    }
                    out.push_str(&(new_r + 1).to_string());
                    continue;
                }
            }

            // Not a cell reference — emit the slice unchanged.
            out.push_str(&formula[start..i]);
            continue;
        }

        out.push(b as char);
        i += 1;
    }

    out
}

fn generate_series_values(sources: &[String], count: usize, dir: FillDirection) -> Vec<String> {
    if sources.is_empty() || count == 0 {
        return Vec::new();
    }

    // Check if all source cells are numeric.
    let nums: Option<Vec<f64>> = sources
        .iter()
        .map(|s| s.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
        .collect();
    if let Some(vals) = nums {
        if vals.len() == 1 {
            let s = format_number(vals[0]);
            return vec![s; count];
        }
        let step = vals[vals.len() - 1] - vals[vals.len() - 2];
        let mut cur = vals[vals.len() - 1];
        return (0..count)
            .map(|_| {
                cur += step;
                format_number(cur)
            })
            .collect();
    }

    // Check if all source cells match the same weekday/month series.
    let text_matches: Option<Vec<(TextSeriesKind, usize)>> =
        sources.iter().map(|s| detect_text_series(s)).collect();
    if let Some(matches) = text_matches {
        let kind = matches[0].0;
        if matches.iter().all(|(k, _)| *k == kind) {
            let mlen = text_series_len(kind) as isize;
            let step: isize = if matches.len() == 1 {
                1
            } else {
                let last = matches[matches.len() - 1].1 as isize;
                let prev = matches[matches.len() - 2].1 as isize;
                let d = last - prev;
                if d == 0 { 1 } else { d }
            };
            let mut idx = matches[matches.len() - 1].1 as isize;
            return (0..count)
                .map(|_| {
                    idx = (idx + step).rem_euclid(mlen);
                    text_series_value(kind, idx as usize).to_string()
                })
                .collect();
        }
    }

    // Repeat cyclically, shifting relative formula references by distance from source slot.
    let slen = sources.len();
    (0..count)
        .map(|offset| {
            let src_idx = offset % slen;
            let raw = &sources[src_idx];
            if raw.trim_start().starts_with('=') {
                let dist = (slen + offset - src_idx) as isize;
                let (dr, dc) = match dir {
                    FillDirection::Down => (dist, 0),
                    FillDirection::Right => (0, dist),
                };
                shift_relative_formula(raw, dr, dc)
            } else {
                raw.clone()
            }
        })
        .collect()
}

/// Extends `source` by `count` rows (when `FillDirection::Down`) or columns
/// (when `FillDirection::Right`) using arithmetic progressions, weekday/month
/// cycles, constant fill, or relative formula reference shifting.
/// Returns the combined selection covering both source and filled cells.
#[allow(dead_code)]
pub fn auto_fill_series(
    wb: &mut Workbook,
    sheet_idx: usize,
    source: SelectionRange,
    count: usize,
    direction: FillDirection,
) -> SelectionRange {
    if count == 0 || sheet_idx >= wb.sheets.len() {
        return source;
    }

    match direction {
        FillDirection::Down => {
            for c in source.c1..=source.c2 {
                let seeds: Vec<String> = (source.r1..=source.r2)
                    .map(|r| {
                        wb.sheets[sheet_idx]
                            .cells
                            .get(&(r, c))
                            .map(|cell| cell.raw.clone())
                            .unwrap_or_default()
                    })
                    .collect();
                let generated = generate_series_values(&seeds, count, direction);
                for (i, val) in generated.into_iter().enumerate() {
                    wb.set_cell(sheet_idx, source.r2 + 1 + i, c, val);
                }
            }
            SelectionRange::new(source.r1, source.c1, source.r2 + count, source.c2)
        }
        FillDirection::Right => {
            for r in source.r1..=source.r2 {
                let seeds: Vec<String> = (source.c1..=source.c2)
                    .map(|c| {
                        wb.sheets[sheet_idx]
                            .cells
                            .get(&(r, c))
                            .map(|cell| cell.raw.clone())
                            .unwrap_or_default()
                    })
                    .collect();
                let generated = generate_series_values(&seeds, count, direction);
                for (i, val) in generated.into_iter().enumerate() {
                    wb.set_cell(sheet_idx, r, source.c2 + 1 + i, val);
                }
            }
            SelectionRange::new(source.r1, source.c1, source.r2, source.c2 + count)
        }
    }
}

/// Returns the top-left anchor `(r1, c1)` of the merged range containing `(r, c)`, if any.
pub fn merge_anchor(sheet: &Worksheet, r: usize, c: usize) -> Option<(usize, usize)> {
    sheet.merged_range_at(r, c).map(|(r1, c1, _, _)| (r1, c1))
}

/// Returns `true` when `(r, c)` lies inside a merged range and is NOT its top-left anchor.
/// Covered cells should suppress duplicate text rendering.
pub fn is_covered_by_merge(sheet: &Worksheet, r: usize, c: usize) -> bool {
    matches!(merge_anchor(sheet, r, c), Some((ar, ac)) if ar != r || ac != c)
}

/// Predicate applied to a single column by `FilterState`.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterPredicate {
    /// Cell display string must be contained in the allowed set.
    Values(HashSet<String>),
    /// Cell display string must contain the substring (case-insensitive).
    Contains(String),
}

impl FilterPredicate {
    pub fn matches(&self, display: &str) -> bool {
        match self {
            Self::Values(allowed) => allowed.contains(display),
            Self::Contains(needle) => display
                .to_ascii_lowercase()
                .contains(&needle.to_ascii_lowercase()),
        }
    }
}

/// Auto-filter state storing per-column predicates beneath a header row.
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct FilterState {
    pub header_row: usize,
    pub predicates: BTreeMap<usize, FilterPredicate>,
}

#[allow(dead_code)]
impl FilterState {
    pub fn new(header_row: usize) -> Self {
        Self {
            header_row,
            predicates: BTreeMap::new(),
        }
    }

    pub fn set_values_filter(&mut self, col: usize, allowed: impl IntoIterator<Item = String>) {
        self.predicates
            .insert(col, FilterPredicate::Values(allowed.into_iter().collect()));
    }

    pub fn set_contains_filter(&mut self, col: usize, needle: impl Into<String>) {
        let s = needle.into();
        if s.is_empty() {
            self.predicates.remove(&col);
        } else {
            self.predicates.insert(col, FilterPredicate::Contains(s));
        }
    }

    pub fn clear_column(&mut self, col: usize) {
        self.predicates.remove(&col);
    }

    pub fn clear_all(&mut self) {
        self.predicates.clear();
    }

    pub fn is_active(&self) -> bool {
        !self.predicates.is_empty()
    }

    pub fn matches_row(&self, sheet: &Worksheet, row: usize) -> bool {
        for (&col, pred) in &self.predicates {
            let disp = sheet
                .cells
                .get(&(row, col))
                .map(|c| c.formatted())
                .unwrap_or_default();
            if !pred.matches(&disp) {
                return false;
            }
        }
        true
    }

    /// Returns all data row indices in `(header_row + 1)..=max_row` matching all active predicates.
    pub fn matching_rows(&self, sheet: &Worksheet, max_row: usize) -> Vec<usize> {
        if max_row <= self.header_row {
            return Vec::new();
        }
        (self.header_row + 1..=max_row)
            .filter(|&r| self.matches_row(sheet, r))
            .collect()
    }
}

/// Clamped inclusive-exclusive viewport window bounds for virtualized rendering.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewportBounds {
    pub row_start: usize,
    pub row_end: usize,
    pub col_start: usize,
    pub col_end: usize,
}

/// Computes virtualized viewport bounds clamped within `[0, max_row_idx]` and `[0, max_col_idx]`.
#[allow(dead_code)]
pub fn compute_viewport_bounds(
    row_offset: usize,
    col_offset: usize,
    visible_rows: usize,
    visible_cols: usize,
    max_row_idx: usize,
    max_col_idx: usize,
) -> ViewportBounds {
    let max_row_off = max_row_idx.saturating_sub(visible_rows.saturating_sub(1));
    let max_col_off = max_col_idx.saturating_sub(visible_cols.saturating_sub(1));
    let row_start = row_offset.min(max_row_off);
    let col_start = col_offset.min(max_col_off);
    let row_end = (row_start + visible_rows).min(max_row_idx.saturating_add(1));
    let col_end = (col_start + visible_cols).min(max_col_idx.saturating_add(1));
    ViewportBounds {
        row_start,
        row_end,
        col_start,
        col_end,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vellum_sheet::CellValue;

    #[test]
    fn selection_range_normalizes_and_formats_a1() {
        let sel = SelectionRange::new(4, 3, 1, 0);
        assert_eq!((sel.r1, sel.c1, sel.r2, sel.c2), (1, 0, 4, 3));
        assert_eq!(sel.rows(), 4);
        assert_eq!(sel.cols(), 4);
        assert_eq!(sel.cell_count(), 16);
        assert_eq!(sel.to_a1_range(), "A2:D5");
        assert!(sel.contains(2, 1));
        assert!(!sel.contains(0, 0));

        let single = SelectionRange::single(0, 2);
        assert_eq!(single.to_a1_range(), "C1");
        assert_eq!(single.cell_count(), 1);
    }

    #[test]
    fn tsv_copy_paste_round_trip_preserves_formulas() {
        let mut wb = Workbook::new("TSVTest");
        wb.set_cell(0, 0, 0, "10");
        wb.set_cell(0, 0, 1, "20");
        wb.set_cell(0, 1, 0, "=A1+B1");
        wb.set_cell(0, 1, 1, "note\twith\ttab");

        let src = SelectionRange::new(0, 0, 1, 1);
        let tsv = copy_range_tsv(&wb.sheets[0], src);
        let dst = paste_range_tsv(&mut wb, 0, 4, 2, &tsv);

        assert_eq!(dst, SelectionRange::new(4, 2, 5, 3));
        assert_eq!(wb.sheets[0].cells[&(4, 2)].raw, "10");
        assert_eq!(wb.sheets[0].cells[&(4, 3)].raw, "20");
        assert_eq!(wb.sheets[0].cells[&(5, 2)].raw, "=A1+B1");
        assert_eq!(wb.sheets[0].cells[&(5, 3)].raw, "note\twith\ttab");
        assert_eq!(wb.get_display(0, 5, 2), "30");
    }

    #[test]
    fn clear_range_empties_cells_and_recalculates() {
        let mut wb = Workbook::new("ClearTest");
        wb.set_cell(0, 0, 0, "10");
        wb.set_cell(0, 1, 0, "25");
        wb.set_cell(0, 2, 0, "=SUM(A1:A2)");
        assert_eq!(wb.get_display(0, 2, 0), "35");

        clear_range(&mut wb, 0, SelectionRange::single(1, 0));
        assert!(!wb.sheets[0].cells.contains_key(&(1, 0)));
        assert_eq!(wb.get_display(0, 2, 0), "10");
    }

    #[test]
    fn auto_fill_arithmetic_series_down_and_right() {
        let mut wb = Workbook::new("FillNum");
        wb.set_cell(0, 0, 0, "1");
        wb.set_cell(0, 1, 0, "2");
        let combined = auto_fill_series(
            &mut wb,
            0,
            SelectionRange::new(0, 0, 1, 0),
            3,
            FillDirection::Down,
        );
        assert_eq!(combined, SelectionRange::new(0, 0, 4, 0));
        assert_eq!(wb.get_display(0, 2, 0), "3");
        assert_eq!(wb.get_display(0, 3, 0), "4");
        assert_eq!(wb.get_display(0, 4, 0), "5");

        wb.set_cell(0, 0, 2, "10");
        wb.set_cell(0, 0, 3, "25");
        let right = auto_fill_series(
            &mut wb,
            0,
            SelectionRange::new(0, 2, 0, 3),
            2,
            FillDirection::Right,
        );
        assert_eq!(right, SelectionRange::new(0, 2, 0, 5));
        assert_eq!(wb.get_display(0, 0, 4), "40");
        assert_eq!(wb.get_display(0, 0, 5), "55");
    }

    #[test]
    fn auto_fill_single_cell_constant_fill() {
        let mut wb = Workbook::new("FillConst");
        wb.set_cell(0, 0, 0, "42");
        auto_fill_series(
            &mut wb,
            0,
            SelectionRange::single(0, 0),
            3,
            FillDirection::Down,
        );
        for r in 1..=3 {
            assert_eq!(wb.get_display(0, r, 0), "42");
        }
    }

    #[test]
    fn auto_fill_weekday_series() {
        let mut wb = Workbook::new("FillDay");
        wb.set_cell(0, 0, 0, "Fri");
        auto_fill_series(
            &mut wb,
            0,
            SelectionRange::single(0, 0),
            4,
            FillDirection::Down,
        );
        assert_eq!(wb.get_display(0, 1, 0), "Sat");
        assert_eq!(wb.get_display(0, 2, 0), "Sun");
        assert_eq!(wb.get_display(0, 3, 0), "Mon");
        assert_eq!(wb.get_display(0, 4, 0), "Tue");
    }

    #[test]
    fn auto_fill_month_series() {
        let mut wb = Workbook::new("FillMonth");
        wb.set_cell(0, 0, 0, "Nov");
        auto_fill_series(
            &mut wb,
            0,
            SelectionRange::single(0, 0),
            3,
            FillDirection::Right,
        );
        assert_eq!(wb.get_display(0, 0, 1), "Dec");
        assert_eq!(wb.get_display(0, 0, 2), "Jan");
        assert_eq!(wb.get_display(0, 0, 3), "Feb");

        wb.set_cell(0, 2, 0, "January");
        wb.set_cell(0, 3, 0, "March");
        auto_fill_series(
            &mut wb,
            0,
            SelectionRange::new(2, 0, 3, 0),
            2,
            FillDirection::Down,
        );
        assert_eq!(wb.get_display(0, 4, 0), "May");
        assert_eq!(wb.get_display(0, 5, 0), "July");
    }

    #[test]
    fn auto_fill_relative_formula_shifting_preserves_anchors() {
        assert_eq!(
            shift_relative_formula("=A1+$B$1+$C2+D$3", 2, 1),
            "=B3+$B$1+$C4+E$3"
        );
        assert_eq!(shift_relative_formula("=SUM(A1:B2)", 1, 0), "=SUM(A2:B3)");

        let mut wb = Workbook::new("FillFormula");
        wb.set_cell(0, 0, 0, "2");
        wb.set_cell(0, 1, 0, "3");
        wb.set_cell(0, 2, 0, "4");
        wb.set_cell(0, 0, 1, "10");
        wb.set_cell(0, 0, 2, "=A1*$B$1");
        auto_fill_series(
            &mut wb,
            0,
            SelectionRange::single(0, 2),
            2,
            FillDirection::Down,
        );
        assert_eq!(wb.sheets[0].cells[&(1, 2)].raw, "=A2*$B$1");
        assert_eq!(wb.sheets[0].cells[&(2, 2)].raw, "=A3*$B$1");
        assert_eq!(wb.get_display(0, 1, 2), "30");
        assert_eq!(wb.get_display(0, 2, 2), "40");
    }

    #[test]
    fn merged_cell_anchor_and_covered_checks() {
        let mut wb = Workbook::new("MergeTest");
        wb.sheets[0].merged_ranges.push((1, 1, 2, 3));
        let sheet = &wb.sheets[0];

        assert_eq!(merge_anchor(sheet, 1, 1), Some((1, 1)));
        assert!(!is_covered_by_merge(sheet, 1, 1));

        assert_eq!(merge_anchor(sheet, 2, 3), Some((1, 1)));
        assert!(is_covered_by_merge(sheet, 2, 3));
        assert!(is_covered_by_merge(sheet, 1, 2));

        assert_eq!(merge_anchor(sheet, 0, 0), None);
        assert!(!is_covered_by_merge(sheet, 0, 0));
    }

    #[test]
    fn auto_filter_state_matches_values_and_substring() {
        let mut wb = Workbook::new("FilterTest");
        let data = [
            ("City", "Team", "Score"),
            ("Austin", "Alpha", "10"),
            ("Bengaluru", "Beta", "20"),
            ("Austin", "Beta", "30"),
            ("Berlin", "Alpha", "40"),
        ];
        for (r, row) in data.iter().enumerate() {
            wb.set_cell(0, r, 0, row.0);
            wb.set_cell(0, r, 1, row.1);
            wb.set_cell(0, r, 2, row.2);
        }

        let mut filter = FilterState::new(0);
        assert!(!filter.is_active());
        filter.set_values_filter(0, ["Austin".into(), "Berlin".into()]);
        assert!(filter.is_active());
        assert_eq!(filter.matching_rows(&wb.sheets[0], 4), vec![1, 3, 4]);

        filter.set_contains_filter(1, "bet");
        assert_eq!(filter.matching_rows(&wb.sheets[0], 4), vec![3]);

        filter.clear_column(0);
        assert_eq!(filter.matching_rows(&wb.sheets[0], 4), vec![2, 3]);

        filter.clear_all();
        assert!(!filter.is_active());
        assert_eq!(filter.matching_rows(&wb.sheets[0], 4), vec![1, 2, 3, 4]);
    }

    #[test]
    fn row_and_col_insert_delete_shift_formula_refs() {
        let mut wb = Workbook::new("ShiftTest");
        wb.set_cell(0, 0, 0, "10");
        wb.set_cell(0, 1, 0, "20");
        wb.set_cell(0, 2, 0, "=A1+A2");
        assert_eq!(wb.get_display(0, 2, 0), "30");

        wb.insert_row(0, 1);
        assert_eq!(wb.get_display(0, 2, 0), "20");
        assert_eq!(wb.sheets[0].cells[&(3, 0)].raw, "=A1+A3");
        assert_eq!(wb.get_display(0, 3, 0), "30");

        wb.delete_row(0, 1);
        assert_eq!(wb.sheets[0].cells[&(2, 0)].raw, "=A1+A2");
        assert_eq!(wb.get_display(0, 2, 0), "30");

        wb.insert_col(0, 0);
        assert_eq!(wb.sheets[0].cells[&(2, 1)].raw, "=B1+B2");
        assert_eq!(wb.get_display(0, 2, 1), "30");

        wb.delete_col(0, 0);
        assert_eq!(wb.sheets[0].cells[&(2, 0)].raw, "=A1+A2");
        assert_eq!(wb.get_display(0, 2, 0), "30");
    }

    #[test]
    fn dynamic_array_helper_integration_with_vellum_sheet() {
        let mut wb = Workbook::new("DynArr");
        wb.set_cell(0, 0, 0, "Banana");
        wb.set_cell(0, 1, 0, "Apple");
        wb.set_cell(0, 2, 0, "Banana");
        wb.set_cell(0, 3, 0, "Cherry");

        let unique = wb.eval_formula_array(0, "=UNIQUE(A1:A4)").unwrap();
        assert_eq!(unique.len(), 3);
        assert_eq!(unique[0][0], CellValue::Text("Banana".into()));
        assert_eq!(unique[1][0], CellValue::Text("Apple".into()));
        assert_eq!(unique[2][0], CellValue::Text("Cherry".into()));

        let sorted = wb.eval_formula_array(0, "=SORT(UNIQUE(A1:A4))").unwrap();
        assert_eq!(sorted[0][0], CellValue::Text("Apple".into()));
        assert_eq!(sorted[1][0], CellValue::Text("Banana".into()));
        assert_eq!(sorted[2][0], CellValue::Text("Cherry".into()));
    }

    #[test]
    fn large_grid_viewport_bounds_virtualization_100k_rows() {
        let max_row = 99_999;
        let max_col = 701;
        let top = compute_viewport_bounds(0, 0, 32, 12, max_row, max_col);
        assert_eq!((top.row_start, top.row_end), (0, 32));
        assert_eq!((top.col_start, top.col_end), (0, 12));

        let mid = compute_viewport_bounds(50_000, 100, 32, 12, max_row, max_col);
        assert_eq!((mid.row_start, mid.row_end), (50_000, 50_032));
        assert_eq!((mid.col_start, mid.col_end), (100, 112));

        // Overshot offsets clamp neatly to the bottom-right page.
        let end = compute_viewport_bounds(150_000, 999, 32, 12, max_row, max_col);
        assert_eq!((end.row_start, end.row_end), (99_968, 100_000));
        assert_eq!((end.col_start, end.col_end), (690, 702));
    }
}
