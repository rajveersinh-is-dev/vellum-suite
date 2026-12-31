//! Vellum Grid — Offline Spreadsheet with incremental DAG formula engine,
//! 60+ Excel-compatible functions, inline editing, keyboard navigation,
//! virtualized row/column window, cached Bar/HBar/Line/Pie charts, pivot
//! summary, conditional formatting, validation rules, XLSX/ODS/CSV/PDF export,
//! and cross-app interop publishing.

mod grid_ops;

use eframe::egui;
use std::path::PathBuf;
use vellum_core::{
    ChartKind, ChartSpec, ColorRgba, HistoryStack, SuitePreferences, ThemeMode,
    interchange::{InterchangeEnvelope, TablePayload, VellumPayload},
};
use vellum_sheet::{
    Cell, CellAlign, CellValue, ConditionalRule, NumberFormat, ValidationKind, ValidationRule,
    Workbook, col_to_a1,
};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_chart, draw_command_palette, draw_status_bar,
    pick_open_file, pick_save_file, run_vellum_app, to_egui_color,
};

const VISIBLE_ROWS: usize = 32;
const VISIBLE_COLS: usize = 12;
const MAX_ROW_IDX: usize = 999_999;
const MAX_COL_IDX: usize = 701; // Column ZZ

#[derive(Clone)]
struct CachedCell {
    display: String,
    is_error: bool,
    is_frozen: bool,
    bold: bool,
    italic: bool,
    align: CellAlign,
    bg_color: Option<ColorRgba>,
    merged_label: Option<String>,
}

struct GridApp {
    wb: Workbook,
    history: HistoryStack<Workbook>,
    path: Option<PathBuf>,
    dirty: bool,
    status: String,
    prefs: SuitePreferences,
    sel_row: usize,
    sel_col: usize,
    sel_anchor: (usize, usize),
    row_offset: usize,
    col_offset: usize,
    fill_count: usize,
    show_filter_bar: bool,
    filter_state: grid_ops::FilterState,
    filter_col: usize,
    filter_text: String,
    formula_bar: String,
    editing_cell: Option<(usize, usize)>,
    inline_buf: String,
    focus_inline: bool,
    inline_had_focus: bool,
    clipboard_cell: Option<String>,
    new_sheet_name: String,
    sheet_rename_buf: String,
    export_csv_values: bool,
    show_chart: bool,
    chart_kind: ChartKind,
    chart_label_col: usize,
    chart_val_col: usize,
    show_pivot: bool,
    pivot_group_col: usize,
    pivot_val_col: usize,
    // Quick rule builders
    cond_col: usize,
    cond_op: String,
    cond_threshold: String,
    val_col: usize,
    val_min: f64,
    val_max: f64,
    // Command palette
    palette_open: bool,
    palette_query: String,
    // Performance caches
    cache_version: u64,
    cached_view_key: Option<(usize, usize, usize, u64)>,
    cached_cells: Vec<Vec<CachedCell>>,
    cached_chart_key: Option<(usize, usize, usize, ChartKind, u64)>,
    cached_chart: Option<ChartSpec>,
    cached_pivot_key: Option<(usize, usize, usize, u64)>,
    cached_pivot: Vec<(String, f64)>,
}

impl GridApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        let accent = ColorRgba::rgb(22, 163, 74);
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, accent);

        let mut wb = Workbook::new("Quarterly Budget");
        let sample = [
            ("Category", "Q1", "Q2", "Total"),
            ("Hosting", "0", "0", "=B2+C2"),
            ("Storage", "120", "135", "=B3+C3"),
            ("Design", "450", "300", "=B4+C4"),
            ("Testing", "200", "250", "=B5+C5"),
            ("Total", "=SUM(B2:B5)", "=SUM(C2:C5)", "=SUM(D2:D5)"),
        ];
        for (r, row) in sample.iter().enumerate() {
            wb.set_cell(0, r, 0, row.0);
            wb.set_cell(0, r, 1, row.1);
            wb.set_cell(0, r, 2, row.2);
            wb.set_cell(0, r, 3, row.3);
        }
        let initial_sheet_name = wb.sheets[0].name.clone();
        Self {
            wb,
            history: HistoryStack::new(64),
            path: None,
            dirty: false,
            status: "Ready (offline) — Incremental DAG active".into(),
            prefs,
            sel_row: 5,
            sel_col: 3,
            sel_anchor: (5, 3),
            row_offset: 0,
            col_offset: 0,
            fill_count: 3,
            show_filter_bar: false,
            filter_state: grid_ops::FilterState::new(0),
            filter_col: 0,
            filter_text: String::new(),
            formula_bar: "=SUM(D2:D5)".into(),
            editing_cell: None,
            inline_buf: String::new(),
            focus_inline: false,
            inline_had_focus: false,
            clipboard_cell: None,
            new_sheet_name: String::new(),
            sheet_rename_buf: initial_sheet_name,
            export_csv_values: true,
            show_chart: true,
            chart_kind: ChartKind::Bar,
            chart_label_col: 0,
            chart_val_col: 3,
            show_pivot: false,
            pivot_group_col: 0,
            pivot_val_col: 3,
            cond_col: 3,
            cond_op: ">".into(),
            cond_threshold: "500".into(),
            val_col: 1,
            val_min: 0.0,
            val_max: 100_000.0,
            palette_open: false,
            palette_query: String::new(),
            cache_version: 1,
            cached_view_key: None,
            cached_cells: Vec::new(),
            cached_chart_key: None,
            cached_chart: None,
            cached_pivot_key: None,
            cached_pivot: Vec::new(),
        }
    }

    fn invalidate_cache(&mut self) {
        self.cache_version = self.cache_version.wrapping_add(1);
    }

    fn selection_range(&self) -> grid_ops::SelectionRange {
        grid_ops::SelectionRange::from_anchor_cursor(self.sel_anchor, (self.sel_row, self.sel_col))
    }

    fn copy_selection_tsv(&mut self, ctx: &egui::Context) {
        let range = self.selection_range();
        let tsv = grid_ops::copy_range_tsv(&self.wb.sheets[self.wb.active_sheet], range);
        ctx.copy_text(tsv.clone());
        self.clipboard_cell = Some(tsv);
        self.status = format!(
            "Copied {} ({} cell(s)) as TSV",
            range.to_a1_range(),
            range.cell_count()
        );
    }

    fn paste_selection_tsv(&mut self) {
        let Some(tsv) = self.clipboard_cell.clone() else {
            self.status = "Clipboard is empty — copy a range first".into();
            return;
        };
        let prev = self.wb.clone();
        let dst = grid_ops::paste_range_tsv(
            &mut self.wb,
            self.wb.active_sheet,
            self.sel_row,
            self.sel_col,
            &tsv,
        );
        self.history.push(prev);
        self.sel_anchor = (dst.r1, dst.c1);
        self.sel_row = dst.r2.min(MAX_ROW_IDX);
        self.sel_col = dst.c2.min(MAX_COL_IDX);
        self.dirty = true;
        self.invalidate_cache();
        self.sync_formula_bar();
        self.status = format!(
            "Pasted {} ({} cell(s))",
            dst.to_a1_range(),
            dst.cell_count()
        );
    }

    fn clear_selection(&mut self) {
        let range = self.selection_range();
        let prev = self.wb.clone();
        grid_ops::clear_range(&mut self.wb, self.wb.active_sheet, range);
        self.history.push(prev);
        self.dirty = true;
        self.invalidate_cache();
        self.sync_formula_bar();
        self.status = format!(
            "Cleared {} ({} cell(s))",
            range.to_a1_range(),
            range.cell_count()
        );
    }

    fn auto_fill(&mut self, dir: grid_ops::FillDirection) {
        let count = self.fill_count.max(1);
        let range = self.selection_range();
        let prev = self.wb.clone();
        let combined =
            grid_ops::auto_fill_series(&mut self.wb, self.wb.active_sheet, range, count, dir);
        self.history.push(prev);
        self.sel_anchor = (combined.r1, combined.c1);
        self.sel_row = combined.r2.min(MAX_ROW_IDX);
        self.sel_col = combined.c2.min(MAX_COL_IDX);
        self.ensure_selection_visible();
        self.dirty = true;
        self.invalidate_cache();
        self.sync_formula_bar();
        let dir_label = match dir {
            grid_ops::FillDirection::Down => "down",
            grid_ops::FillDirection::Right => "right",
        };
        self.status = format!(
            "Auto-filled {dir_label} by {count} -> {}",
            combined.to_a1_range()
        );
    }

    fn clamp_state(&mut self) {
        if self.wb.sheets.is_empty() {
            self.wb.add_sheet("Sheet1");
        }
        if self.wb.active_sheet >= self.wb.sheets.len() {
            self.wb.active_sheet = self.wb.sheets.len() - 1;
        }
        self.sel_row = self.sel_row.min(MAX_ROW_IDX);
        self.sel_col = self.sel_col.min(MAX_COL_IDX);
        self.row_offset = self
            .row_offset
            .min(MAX_ROW_IDX.saturating_sub(VISIBLE_ROWS - 1));
        self.col_offset = self
            .col_offset
            .min(MAX_COL_IDX.saturating_sub(VISIBLE_COLS - 1));
    }

    fn sync_sheet_rename_buf(&mut self) {
        self.sheet_rename_buf = self.wb.sheets[self.wb.active_sheet].name.clone();
    }

    fn ensure_selection_visible(&mut self) {
        if self.sel_row < self.row_offset {
            self.row_offset = self.sel_row;
        } else if self.sel_row >= self.row_offset + VISIBLE_ROWS {
            self.row_offset = self.sel_row - VISIBLE_ROWS + 1;
        }
        if self.sel_col < self.col_offset {
            self.col_offset = self.sel_col;
        } else if self.sel_col >= self.col_offset + VISIBLE_COLS {
            self.col_offset = self.sel_col - VISIBLE_COLS + 1;
        }
    }

    fn sync_formula_bar(&mut self) {
        self.clamp_state();
        self.formula_bar = self.wb.sheets[self.wb.active_sheet]
            .cells
            .get(&(self.sel_row, self.sel_col))
            .map(|c| c.raw.clone())
            .unwrap_or_default();
    }

    fn apply_cell_input(&mut self, r: usize, c: usize, input: &str) -> bool {
        let prev = self.wb.clone();
        match self.wb.set_cell_validated(r, c, input) {
            Ok(()) => {
                self.history.push(prev);
                self.dirty = true;
                self.invalidate_cache();
                let val = self.wb.get_display(self.wb.active_sheet, r, c);
                self.status = format!(
                    "{}{} = {val} (recalculated {} formula(s))",
                    col_to_a1(c),
                    r + 1,
                    self.wb.last_recalc_count
                );
                true
            }
            Err(e) => {
                self.status = format!("Validation rejected for {}{}: {e}", col_to_a1(c), r + 1);
                false
            }
        }
    }

    fn commit_formula_bar(&mut self, move_down: bool, move_right: bool) {
        let input = self.formula_bar.clone();
        if self.apply_cell_input(self.sel_row, self.sel_col, &input) {
            if move_down {
                self.sel_row = (self.sel_row + 1).min(MAX_ROW_IDX);
            } else if move_right {
                self.sel_col = (self.sel_col + 1).min(MAX_COL_IDX);
            }
            self.ensure_selection_visible();
            self.sync_formula_bar();
        }
    }

    fn begin_inline_edit(&mut self, r: usize, c: usize) {
        self.sel_row = r;
        self.sel_col = c;
        self.sel_anchor = (r, c);
        self.ensure_selection_visible();
        self.inline_buf = self.wb.sheets[self.wb.active_sheet]
            .cells
            .get(&(r, c))
            .map(|cell| cell.raw.clone())
            .unwrap_or_default();
        self.editing_cell = Some((r, c));
        self.focus_inline = true;
        self.inline_had_focus = false;
    }

    fn commit_inline_edit(&mut self, dr: isize, dc: isize) {
        if let Some((r, c)) = self.editing_cell.take() {
            let input = std::mem::take(&mut self.inline_buf);
            self.focus_inline = false;
            self.inline_had_focus = false;
            if self.apply_cell_input(r, c, &input) {
                self.sel_row = (r as isize + dr).clamp(0, MAX_ROW_IDX as isize) as usize;
                self.sel_col = (c as isize + dc).clamp(0, MAX_COL_IDX as isize) as usize;
                self.ensure_selection_visible();
            }
            self.sync_formula_bar();
        }
    }

    fn cancel_inline_edit(&mut self) {
        self.editing_cell = None;
        self.inline_buf.clear();
        self.focus_inline = false;
        self.inline_had_focus = false;
    }

    fn mutate_selected_format(&mut self, f: impl FnOnce(&mut Cell)) {
        self.history.push(self.wb.clone());
        let si = self.wb.active_sheet;
        let cell = self.wb.sheets[si]
            .cells
            .entry((self.sel_row, self.sel_col))
            .or_insert_with(|| Cell::new(""));
        f(cell);
        self.dirty = true;
        self.invalidate_cache();
        self.sync_formula_bar();
    }

    fn do_undo(&mut self) {
        if let Some(prev) = self.history.undo(self.wb.clone()) {
            self.wb = prev;
            self.editing_cell = None;
            self.clamp_state();
            self.sync_sheet_rename_buf();
            self.invalidate_cache();
            self.sync_formula_bar();
            self.dirty = self.history.is_dirty_since_save();
            self.status = "Undid last action".into();
        }
    }

    fn do_redo(&mut self) {
        if let Some(next) = self.history.redo(self.wb.clone()) {
            self.wb = next;
            self.editing_cell = None;
            self.clamp_state();
            self.sync_sheet_rename_buf();
            self.invalidate_cache();
            self.sync_formula_bar();
            self.dirty = self.history.is_dirty_since_save();
            self.status = "Redid action".into();
        }
    }

    fn new_workbook(&mut self) {
        self.history.push(self.wb.clone());
        self.wb = Workbook::new("Untitled Workbook");
        self.path = None;
        self.dirty = false;
        self.sel_row = 0;
        self.sel_col = 0;
        self.sel_anchor = (0, 0);
        self.row_offset = 0;
        self.col_offset = 0;
        self.editing_cell = None;
        self.filter_state.clear_all();
        self.filter_text.clear();
        self.clamp_state();
        self.sync_sheet_rename_buf();
        self.invalidate_cache();
        self.sync_formula_bar();
        self.status = "Created new workbook".into();
    }

    fn ensure_view_cache(&mut self) {
        let key = (
            self.wb.active_sheet,
            self.row_offset,
            self.col_offset,
            self.cache_version,
        );
        if self.cached_view_key == Some(key) {
            return;
        }
        let vp = grid_ops::compute_viewport_bounds(
            self.row_offset,
            self.col_offset,
            VISIBLE_ROWS,
            VISIBLE_COLS,
            MAX_ROW_IDX,
            MAX_COL_IDX,
        );
        let sheet = &self.wb.sheets[self.wb.active_sheet];
        let mut rows = Vec::with_capacity(vp.row_end.saturating_sub(vp.row_start));
        for r in vp.row_start..vp.row_end {
            let is_frozen = sheet.freeze_rows > 0 && r < sheet.freeze_rows;
            let mut cols = Vec::with_capacity(vp.col_end.saturating_sub(vp.col_start));
            for c in vp.col_start..vp.col_end {
                let cell_opt = sheet.cells.get(&(r, c));
                let (display, is_error, bold, italic, align, mut bg_color) =
                    if grid_ops::is_covered_by_merge(sheet, r, c) {
                        (String::new(), false, false, false, CellAlign::Left, None)
                    } else if let Some(cell) = cell_opt {
                        let err = matches!(cell.value, CellValue::Error(_));
                        let mut bg = cell.format.bg_color;
                        for rule in &sheet.conditional_rules {
                            if rule.col == c && rule.matches(&cell.value) {
                                bg = Some(rule.bg_color);
                            }
                        }
                        (
                            cell.formatted(),
                            err,
                            cell.format.bold,
                            cell.format.italic,
                            cell.format.align,
                            bg,
                        )
                    } else {
                        (String::new(), false, false, false, CellAlign::Left, None)
                    };
                if is_error {
                    bg_color = Some(ColorRgba::rgba(239, 68, 68, 48));
                }
                let merged_label = sheet.merged_range_at(r, c).map(|(r1, c1, r2, c2)| {
                    format!("{}{}:{}{}", col_to_a1(c1), r1 + 1, col_to_a1(c2), r2 + 1)
                });
                cols.push(CachedCell {
                    display,
                    is_error,
                    is_frozen,
                    bold,
                    italic,
                    align,
                    bg_color,
                    merged_label,
                });
            }
            rows.push(cols);
        }
        self.cached_cells = rows;
        self.cached_view_key = Some(key);
    }

    fn ensure_chart_cache(&mut self, accent: ColorRgba) {
        let key = (
            self.wb.active_sheet,
            self.chart_label_col,
            self.chart_val_col,
            self.chart_kind,
            self.cache_version,
        );
        if self.cached_chart_key == Some(key) {
            return;
        }
        let spec = self.wb.sheets[self.wb.active_sheet].build_chart_spec(
            self.chart_label_col,
            self.chart_val_col,
            self.chart_kind,
            accent,
        );
        self.cached_chart = Some(spec);
        self.cached_chart_key = Some(key);
    }

    fn ensure_pivot_cache(&mut self) {
        let key = (
            self.wb.active_sheet,
            self.pivot_group_col,
            self.pivot_val_col,
            self.cache_version,
        );
        if self.cached_pivot_key == Some(key) {
            return;
        }
        self.cached_pivot = self.wb.sheets[self.wb.active_sheet].pivot_sum(
            self.pivot_group_col,
            self.pivot_val_col,
            true,
        );
        self.cached_pivot_key = Some(key);
    }

    fn publish_chart_interop(&mut self) {
        let accent = ColorRgba::rgb(22, 163, 74);
        let spec = self.wb.sheets[self.wb.active_sheet].build_chart_spec(
            self.chart_label_col,
            self.chart_val_col,
            self.chart_kind,
            accent,
        );
        let env = InterchangeEnvelope::new("grid", VellumPayload::Chart(spec));
        self.status = match env.publish_local() {
            Ok(_) => "Copied chart to Vellum shared clipboard (paste in Write/Deck!)".into(),
            Err(e) => format!("Interop error: {e}"),
        };
    }

    fn publish_table_interop(&mut self) {
        let rows = self.wb.sheets[self.wb.active_sheet].to_values_rows(0, 0);
        let (headers, body) = if rows.is_empty() {
            (vec![], vec![])
        } else {
            (rows[0].clone(), rows[1..].to_vec())
        };
        let env = InterchangeEnvelope::new(
            "grid",
            VellumPayload::Table(TablePayload {
                title: self.wb.sheets[self.wb.active_sheet].name.clone(),
                headers,
                rows: body,
            }),
        );
        self.status = match env.publish_local() {
            Ok(_) => "Copied table to Vellum shared clipboard".into(),
            Err(e) => format!("Interop error: {e}"),
        };
    }

    fn save_native(&mut self, save_as: bool) {
        let target = if save_as || self.path.is_none() {
            pick_save_file("Vellum Grid Workbook", &["vgrd", "json"], "workbook.vgrd")
        } else {
            self.path.clone()
        };
        if let Some(p) = target {
            match atomic_write_json(&p, &self.wb, self.prefs.max_backups) {
                Ok(()) => {
                    self.path = Some(p.clone());
                    self.history.mark_saved();
                    self.dirty = false;
                    self.status = format!("Saved {}", p.display());
                }
                Err(e) => self.status = format!("Save failed: {e}"),
            }
        }
    }

    fn open_any(&mut self) {
        if let Some(p) = pick_open_file("Spreadsheets", &["vgrd", "json", "xlsx", "ods", "csv"]) {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Workbook")
                .to_string();
            let is_native = matches!(ext.as_str(), "vgrd" | "json");
            let res = match ext.as_str() {
                "vgrd" | "json" => read_json::<Workbook>(&p),
                "xlsx" => std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Workbook::import_xlsx_bytes(&stem, &b)),
                "ods" => std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Workbook::import_ods_bytes(&stem, &b)),
                "csv" => std::fs::read_to_string(&p)
                    .map(|s| {
                        let mut wb = Workbook::new(&stem);
                        wb.import_csv_into_active(&s);
                        wb
                    })
                    .map_err(Into::into),
                other => {
                    self.status = format!("Unsupported file type: .{other}");
                    return;
                }
            };
            match res {
                Ok(mut wb) => {
                    wb.recalculate_all();
                    self.history.push(self.wb.clone());
                    self.wb = wb;
                    self.wb.active_sheet = 0;
                    self.path = if is_native { Some(p.clone()) } else { None };
                    self.sel_row = 0;
                    self.sel_col = 0;
                    self.sel_anchor = (0, 0);
                    self.row_offset = 0;
                    self.col_offset = 0;
                    self.editing_cell = None;
                    self.filter_state.clear_all();
                    self.filter_text.clear();
                    self.dirty = !is_native;
                    self.history.mark_saved();
                    self.clamp_state();
                    self.sync_sheet_rename_buf();
                    self.invalidate_cache();
                    self.sync_formula_bar();
                    self.status = if is_native {
                        format!("Opened {}", p.display())
                    } else {
                        format!(
                            "Imported {} (warning: .{} import may be lossy for styles/rules; Save as .vgrd to preserve all metadata)",
                            p.display(),
                            ext
                        )
                    };
                }
                Err(e) => self.status = format!("Open failed: {e}"),
            }
        }
    }

    fn export_format(&mut self, ext: &str) {
        let def = format!("{}.{}", self.wb.title.replace(' ', "_"), ext);
        if let Some(p) = pick_save_file(&ext.to_uppercase(), &[ext], &def) {
            let res = match ext {
                "xlsx" => self
                    .wb
                    .export_xlsx_bytes()
                    .and_then(|b| std::fs::write(&p, b).map_err(Into::into)),
                "ods" => self
                    .wb
                    .export_ods_bytes()
                    .and_then(|b| std::fs::write(&p, b).map_err(Into::into)),
                "csv" => {
                    let csv = if self.export_csv_values {
                        self.wb.export_active_values_csv()
                    } else {
                        self.wb.export_active_csv()
                    };
                    std::fs::write(&p, csv).map_err(Into::into)
                }
                "pdf" => self.wb.to_pdf().save(&p),
                other => {
                    self.status = format!("Unsupported export format: {other}");
                    return;
                }
            };
            match res {
                Ok(()) => {
                    let mode_note = if ext == "csv" {
                        if self.export_csv_values {
                            " (evaluated values)"
                        } else {
                            " (raw formulas)"
                        }
                    } else {
                        ""
                    };
                    self.status = format!("Exported {}{mode_note}", p.display());
                }
                Err(e) => self.status = format!("Export failed: {e}"),
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.palette_open {
            return;
        }
        let (save, save_as, open, export_pdf) = ctx.input(|i| {
            let cmd = i.modifiers.command;
            let shift = i.modifiers.shift;
            (
                cmd && !shift && i.key_pressed(egui::Key::S),
                cmd && shift && i.key_pressed(egui::Key::S),
                cmd && !shift && i.key_pressed(egui::Key::O),
                cmd && shift && i.key_pressed(egui::Key::P),
            )
        });
        if save {
            self.save_native(false);
        } else if save_as {
            self.save_native(true);
        } else if open {
            self.open_any();
        } else if export_pdf {
            self.export_format("pdf");
        }

        // Only handle grid navigation & cell shortcuts when no text widget holds focus.
        if ctx.egui_wants_keyboard_input() || self.editing_cell.is_some() {
            return;
        }

        let (
            undo,
            redo,
            copy,
            paste,
            up,
            down,
            left,
            right,
            enter,
            shift_enter,
            tab,
            shift_tab,
            del,
            f2,
        ) = ctx.input(|i| {
            let cmd = i.modifiers.command;
            let shift = i.modifiers.shift;
            (
                cmd && !shift && i.key_pressed(egui::Key::Z),
                (cmd && !shift && i.key_pressed(egui::Key::Y))
                    || (cmd && shift && i.key_pressed(egui::Key::Z)),
                cmd && !shift && i.key_pressed(egui::Key::C),
                cmd && !shift && i.key_pressed(egui::Key::V),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                !shift && i.key_pressed(egui::Key::Enter),
                shift && i.key_pressed(egui::Key::Enter),
                !shift && i.key_pressed(egui::Key::Tab),
                shift && i.key_pressed(egui::Key::Tab),
                i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace),
                i.key_pressed(egui::Key::F2),
            )
        });

        if undo {
            self.do_undo();
        } else if redo {
            self.do_redo();
        } else if copy {
            self.copy_selection_tsv(ctx);
        } else if paste {
            self.paste_selection_tsv();
        } else if f2 {
            self.begin_inline_edit(self.sel_row, self.sel_col);
        } else if del {
            self.clear_selection();
        } else if up || shift_enter {
            self.sel_row = self.sel_row.saturating_sub(1);
            self.sel_anchor = (self.sel_row, self.sel_col);
            self.ensure_selection_visible();
            self.sync_formula_bar();
        } else if down || enter {
            self.sel_row = (self.sel_row + 1).min(MAX_ROW_IDX);
            self.sel_anchor = (self.sel_row, self.sel_col);
            self.ensure_selection_visible();
            self.sync_formula_bar();
        } else if left || shift_tab {
            self.sel_col = self.sel_col.saturating_sub(1);
            self.sel_anchor = (self.sel_row, self.sel_col);
            self.ensure_selection_visible();
            self.sync_formula_bar();
        } else if right || tab {
            self.sel_col = (self.sel_col + 1).min(MAX_COL_IDX);
            self.sel_anchor = (self.sel_row, self.sel_col);
            self.ensure_selection_visible();
            self.sync_formula_bar();
        }
    }
}

impl eframe::App for GridApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(22, 163, 74);
        let ctx = ui.ctx().clone();

        let cmds = [
            ("New Workbook", ""),
            ("Save Workbook", "Ctrl+S"),
            ("Open Workbook", "Ctrl+O"),
            ("Export XLSX", ""),
            ("Export ODS", ""),
            ("Export CSV", ""),
            ("Export PDF", "Ctrl+Shift+P"),
            ("Copy Chart to Vellum Clipboard", ""),
            ("Copy Table to Vellum Clipboard", ""),
            ("Copy Range (TSV)", "Ctrl+C"),
            ("Paste Range (TSV)", "Ctrl+V"),
            ("Clear Range", "Del"),
            ("Auto-Fill Series Down", ""),
            ("Auto-Fill Series Right", ""),
            ("Toggle Auto-Filter Bar", ""),
            ("Clear All Filters", ""),
        ];
        if let Some(i) =
            draw_command_palette(&ctx, &mut self.palette_open, &mut self.palette_query, &cmds)
        {
            match i {
                0 => self.new_workbook(),
                1 => self.save_native(false),
                2 => self.open_any(),
                3 => self.export_format("xlsx"),
                4 => self.export_format("ods"),
                5 => self.export_format("csv"),
                6 => self.export_format("pdf"),
                7 => self.publish_chart_interop(),
                8 => self.publish_table_interop(),
                9 => self.copy_selection_tsv(&ctx),
                10 => self.paste_selection_tsv(),
                11 => self.clear_selection(),
                12 => self.auto_fill(grid_ops::FillDirection::Down),
                13 => self.auto_fill(grid_ops::FillDirection::Right),
                14 => self.show_filter_bar = !self.show_filter_bar,
                15 => {
                    self.filter_state.clear_all();
                    self.filter_text.clear();
                    self.status = "Cleared all filters".into();
                }
                _ => {}
            }
        }

        self.handle_shortcuts(&ctx);

        egui::Panel::top("grid_top").show(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Grid",
                &self.wb.title,
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("New Workbook").clicked() {
                        self.new_workbook();
                        ui.close();
                    }
                    if ui.button("Open...").clicked() {
                        self.open_any();
                        ui.close();
                    }
                    if ui.button("Save").clicked() {
                        self.save_native(false);
                        ui.close();
                    }
                    if ui.button("Save As...").clicked() {
                        self.save_native(true);
                        ui.close();
                    }
                    ui.separator();
                    ui.checkbox(&mut self.export_csv_values, "Export CSV as values");
                    if ui.button("Export XLSX...").clicked() {
                        self.export_format("xlsx");
                        ui.close();
                    }
                    if ui.button("Export ODS...").clicked() {
                        self.export_format("ods");
                        ui.close();
                    }
                    if ui.button("Export CSV...").clicked() {
                        self.export_format("csv");
                        ui.close();
                    }
                    if ui.button("Export PDF...").clicked() {
                        self.export_format("pdf");
                        ui.close();
                    }
                });
                ui.menu_button("Edit", |ui| {
                    if ui.button("Copy Range (TSV)  Ctrl+C").clicked() {
                        self.copy_selection_tsv(&ctx);
                        ui.close();
                    }
                    if ui.button("Paste Range (TSV)  Ctrl+V").clicked() {
                        self.paste_selection_tsv();
                        ui.close();
                    }
                    if ui.button("Clear Range  Del").clicked() {
                        self.clear_selection();
                        ui.close();
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("Fill count:");
                        ui.add(egui::DragValue::new(&mut self.fill_count).range(1..=100));
                    });
                    if ui.button("Fill Series Down").clicked() {
                        self.auto_fill(grid_ops::FillDirection::Down);
                        ui.close();
                    }
                    if ui.button("Fill Series Right").clicked() {
                        self.auto_fill(grid_ops::FillDirection::Right);
                        ui.close();
                    }
                });
                if ui
                    .add_enabled(self.history.can_undo(), egui::Button::new("Undo"))
                    .clicked()
                {
                    self.do_undo();
                }
                if ui
                    .add_enabled(self.history.can_redo(), egui::Button::new("Redo"))
                    .clicked()
                {
                    self.do_redo();
                }
                ui.separator();
                if ui.button("Sort Asc").clicked() {
                    self.history.push(self.wb.clone());
                    self.wb.sort_active_by_column(self.sel_col, true, true);
                    self.dirty = true;
                    self.invalidate_cache();
                    self.sync_formula_bar();
                    self.status = format!("Sorted column {} ascending", col_to_a1(self.sel_col));
                }
                if ui.button("Sort Desc").clicked() {
                    self.history.push(self.wb.clone());
                    self.wb.sort_active_by_column(self.sel_col, false, true);
                    self.dirty = true;
                    self.invalidate_cache();
                    self.sync_formula_bar();
                    self.status = format!("Sorted column {} descending", col_to_a1(self.sel_col));
                }
                ui.menu_button("Rows/Cols", |ui| {
                    if ui.button("Insert Row Above").clicked() {
                        self.history.push(self.wb.clone());
                        let si = self.wb.active_sheet;
                        self.wb.insert_row(si, self.sel_row);
                        self.dirty = true;
                        self.invalidate_cache();
                        self.sync_formula_bar();
                        self.status = format!("Inserted row at {}", self.sel_row + 1);
                        ui.close();
                    }
                    if ui.button("Delete Row").clicked() {
                        self.history.push(self.wb.clone());
                        let si = self.wb.active_sheet;
                        self.wb.delete_row(si, self.sel_row);
                        self.dirty = true;
                        self.invalidate_cache();
                        self.sync_formula_bar();
                        self.status = format!("Deleted row {}", self.sel_row + 1);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Insert Column Left").clicked() {
                        self.history.push(self.wb.clone());
                        let si = self.wb.active_sheet;
                        self.wb.insert_col(si, self.sel_col);
                        self.dirty = true;
                        self.invalidate_cache();
                        self.sync_formula_bar();
                        self.status = format!("Inserted column at {}", col_to_a1(self.sel_col));
                        ui.close();
                    }
                    if ui.button("Delete Column").clicked() {
                        self.history.push(self.wb.clone());
                        let si = self.wb.active_sheet;
                        self.wb.delete_col(si, self.sel_col);
                        self.dirty = true;
                        self.invalidate_cache();
                        self.sync_formula_bar();
                        self.status = format!("Deleted column {}", col_to_a1(self.sel_col));
                        ui.close();
                    }
                });
                ui.separator();

                let cur_fmt = self.wb.sheets[self.wb.active_sheet]
                    .cells
                    .get(&(self.sel_row, self.sel_col))
                    .map(|c| c.format.clone())
                    .unwrap_or_default();

                let mut chosen_nf = cur_fmt.number_format;
                egui::ComboBox::from_id_salt("num_fmt_sel")
                    .width(82.0)
                    .selected_text(match chosen_nf {
                        NumberFormat::General => "General",
                        NumberFormat::Integer => "Integer",
                        NumberFormat::TwoDecimals => "Decimal2",
                        NumberFormat::Currency => "Currency",
                        NumberFormat::Percent => "Percent",
                        NumberFormat::Date => "Date",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut chosen_nf, NumberFormat::General, "General");
                        ui.selectable_value(&mut chosen_nf, NumberFormat::Integer, "Integer");
                        ui.selectable_value(&mut chosen_nf, NumberFormat::TwoDecimals, "Decimal2");
                        ui.selectable_value(&mut chosen_nf, NumberFormat::Currency, "Currency");
                        ui.selectable_value(&mut chosen_nf, NumberFormat::Percent, "Percent");
                        ui.selectable_value(&mut chosen_nf, NumberFormat::Date, "Date");
                    });
                if chosen_nf != cur_fmt.number_format {
                    self.mutate_selected_format(|c| c.format.number_format = chosen_nf);
                }

                if ui.selectable_label(cur_fmt.bold, "B").clicked() {
                    let next = !cur_fmt.bold;
                    self.mutate_selected_format(|c| c.format.bold = next);
                }
                if ui.selectable_label(cur_fmt.italic, "I").clicked() {
                    let next = !cur_fmt.italic;
                    self.mutate_selected_format(|c| c.format.italic = next);
                }
                if ui.small_button("$").clicked() {
                    self.mutate_selected_format(|c| {
                        c.format.number_format = NumberFormat::Currency;
                    });
                }
                if ui.small_button("%").clicked() {
                    self.mutate_selected_format(|c| {
                        c.format.number_format = NumberFormat::Percent;
                    });
                }
                if ui
                    .selectable_label(cur_fmt.align == CellAlign::Left, "L")
                    .clicked()
                {
                    self.mutate_selected_format(|c| c.format.align = CellAlign::Left);
                }
                if ui
                    .selectable_label(cur_fmt.align == CellAlign::Center, "C")
                    .clicked()
                {
                    self.mutate_selected_format(|c| c.format.align = CellAlign::Center);
                }
                if ui
                    .selectable_label(cur_fmt.align == CellAlign::Right, "R")
                    .clicked()
                {
                    self.mutate_selected_format(|c| c.format.align = CellAlign::Right);
                }
                ui.separator();
                if ui.button("Copy Chart").clicked() {
                    self.publish_chart_interop();
                }
                if ui.button("Copy Table").clicked() {
                    self.publish_table_interop();
                }
                if ui.small_button("Fill Down").clicked() {
                    self.auto_fill(grid_ops::FillDirection::Down);
                }
                if ui.small_button("Fill Right").clicked() {
                    self.auto_fill(grid_ops::FillDirection::Right);
                }
                ui.toggle_value(&mut self.show_filter_bar, "Filter");
                ui.toggle_value(&mut self.show_chart, "Chart");
                ui.toggle_value(&mut self.show_pivot, "Pivot");
            });

            ui.horizontal(|ui| {
                ui.strong(self.selection_range().to_a1_range());
                ui.label("fx");
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.formula_bar)
                        .desired_width((ui.available_width() - 80.0).max(120.0)),
                );
                if resp.lost_focus() {
                    let pressed_enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let pressed_tab = ui.input(|i| i.key_pressed(egui::Key::Tab));
                    if pressed_enter || pressed_tab {
                        self.commit_formula_bar(pressed_enter, pressed_tab);
                    }
                }
                if ui.button("Apply").clicked() {
                    self.commit_formula_bar(false, false);
                }
            });

            if self.show_filter_bar {
                ui.horizontal_wrapped(|ui| {
                    ui.strong("Filter:");
                    ui.label("Header row");
                    ui.add(
                        egui::DragValue::new(&mut self.filter_state.header_row)
                            .range(0..=MAX_ROW_IDX),
                    );
                    ui.label(format!("Col {}", col_to_a1(self.filter_col)));
                    ui.add(egui::DragValue::new(&mut self.filter_col).range(0..=MAX_COL_IDX));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.filter_text)
                            .hint_text("contains...")
                            .desired_width(140.0),
                    );
                    if ui.small_button("Apply Filter").clicked() {
                        self.filter_state
                            .set_contains_filter(self.filter_col, self.filter_text.clone());
                        self.status = if self.filter_text.is_empty() {
                            format!("Cleared filter on column {}", col_to_a1(self.filter_col))
                        } else {
                            format!(
                                "Filtered column {} contains '{}'",
                                col_to_a1(self.filter_col),
                                self.filter_text
                            )
                        };
                    }
                    if ui.small_button("Clear Col").clicked() {
                        self.filter_state.clear_column(self.filter_col);
                        self.status =
                            format!("Cleared filter on column {}", col_to_a1(self.filter_col));
                    }
                    if ui.small_button("Clear All").clicked() {
                        self.filter_state.clear_all();
                        self.filter_text.clear();
                        self.status = "Cleared all filters".into();
                    }
                    if self.filter_state.is_active() {
                        let sheet = &self.wb.sheets[self.wb.active_sheet];
                        let (mr, _) = sheet.get_effective_row_col_bounds();
                        let matched = self
                            .filter_state
                            .matching_rows(sheet, mr.saturating_sub(1))
                            .len();
                        ui.small(format!(
                            "({} predicate(s), {matched} matching row(s))",
                            self.filter_state.predicates.len()
                        ));
                    }
                });
            }
        });

        egui::Panel::bottom("grid_bottom").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for i in 0..self.wb.sheets.len() {
                    let active = i == self.wb.active_sheet;
                    if ui
                        .selectable_label(active, &self.wb.sheets[i].name)
                        .clicked()
                    {
                        self.wb.active_sheet = i;
                        self.editing_cell = None;
                        self.clamp_state();
                        self.sync_sheet_rename_buf();
                        self.invalidate_cache();
                        self.sync_formula_bar();
                    }
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_sheet_name)
                        .hint_text("Sheet name")
                        .desired_width(82.0),
                );
                if ui.small_button("+ Sheet").clicked() {
                    self.history.push(self.wb.clone());
                    let n = if self.new_sheet_name.trim().is_empty() {
                        format!("Sheet{}", self.wb.sheets.len() + 1)
                    } else {
                        std::mem::take(&mut self.new_sheet_name)
                            .trim()
                            .to_string()
                    };
                    self.wb.add_sheet(&n);
                    self.wb.active_sheet = self.wb.sheets.len() - 1;
                    self.editing_cell = None;
                    self.dirty = true;
                    self.clamp_state();
                    self.sync_sheet_rename_buf();
                    self.invalidate_cache();
                    self.sync_formula_bar();
                }
                ui.separator();
                ui.add(
                    egui::TextEdit::singleline(&mut self.sheet_rename_buf)
                        .hint_text("Rename")
                        .desired_width(82.0),
                );
                if ui.small_button("Rename").clicked() {
                    let new_name = self.sheet_rename_buf.trim().to_string();
                    if !new_name.is_empty()
                        && new_name != self.wb.sheets[self.wb.active_sheet].name
                    {
                        self.history.push(self.wb.clone());
                        self.wb.sheets[self.wb.active_sheet].name = new_name;
                        self.dirty = true;
                        self.invalidate_cache();
                        self.status = "Renamed sheet".into();
                    }
                }
                if ui
                    .add_enabled(
                        self.wb.sheets.len() > 1,
                        egui::Button::new("Del Sheet").small(),
                    )
                    .clicked()
                {
                    self.history.push(self.wb.clone());
                    let removed = self.wb.sheets.remove(self.wb.active_sheet);
                    self.editing_cell = None;
                    self.dirty = true;
                    self.clamp_state();
                    self.sync_sheet_rename_buf();
                    self.invalidate_cache();
                    self.sync_formula_bar();
                    self.status = format!("Deleted sheet '{}'", removed.name);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let max_col_off = MAX_COL_IDX.saturating_sub(VISIBLE_COLS - 1);
                    if ui.small_button("Col >").clicked() {
                        self.col_offset = (self.col_offset + 1).min(max_col_off);
                    }
                    ui.add(
                        egui::DragValue::new(&mut self.col_offset)
                            .range(0..=max_col_off)
                            .prefix("Col "),
                    );
                    if ui.small_button("< Col").clicked() {
                        self.col_offset = self.col_offset.saturating_sub(1);
                    }
                    ui.separator();
                    let max_row_off = MAX_ROW_IDX.saturating_sub(VISIBLE_ROWS - 1);
                    ui.add(
                        egui::DragValue::new(&mut self.row_offset)
                            .range(0..=max_row_off)
                            .prefix("Row "),
                    );
                });
            });
            let vp = grid_ops::compute_viewport_bounds(
                self.row_offset,
                self.col_offset,
                VISIBLE_ROWS,
                VISIBLE_COLS,
                MAX_ROW_IDX,
                MAX_COL_IDX,
            );
            let sheet = &self.wb.sheets[self.wb.active_sheet];
            let (mr, mc) = sheet.get_effective_row_col_bounds();
            let merge_note = sheet
                .merged_range_at(self.sel_row, self.sel_col)
                .map(|(r1, c1, r2, c2)| {
                    format!(
                        " | merged {}{}:{}{}",
                        col_to_a1(c1),
                        r1 + 1,
                        col_to_a1(c2),
                        r2 + 1
                    )
                })
                .unwrap_or_default();
            let filter_note = if self.filter_state.is_active() {
                format!(
                    " | filter: {} row(s)",
                    self.filter_state
                        .matching_rows(sheet, mr.saturating_sub(1))
                        .len()
                )
            } else {
                String::new()
            };
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{mr} rows × {mc} cols | {} cells | view {}{}-{}{} | last recalc: {}{merge_note}{filter_note}",
                    sheet.cells.len(),
                    col_to_a1(vp.col_start),
                    vp.row_start + 1,
                    col_to_a1(vp.col_end.saturating_sub(1)),
                    vp.row_end,
                    self.wb.last_recalc_count
                ),
            );
        });

        // Refresh caches before panel rendering (no per-frame allocations).
        self.ensure_view_cache();
        if self.show_chart {
            self.ensure_chart_cache(accent);
        }
        if self.show_pivot {
            self.ensure_pivot_cache();
        }

        if self.show_chart || self.show_pivot {
            egui::Panel::right("grid_side")
                .default_size(300.0)
                .show(ui, |ui| {
                    if self.show_chart {
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.chart_kind, ChartKind::Bar, "Bar");
                            ui.selectable_value(
                                &mut self.chart_kind,
                                ChartKind::HorizontalBar,
                                "HBar",
                            );
                            ui.selectable_value(&mut self.chart_kind, ChartKind::Line, "Line");
                            ui.selectable_value(&mut self.chart_kind, ChartKind::Pie, "Pie");
                        });
                        ui.horizontal(|ui| {
                            ui.label("Label col:");
                            ui.add(
                                egui::DragValue::new(&mut self.chart_label_col)
                                    .range(0..=MAX_COL_IDX),
                            );
                            ui.label("Value col:");
                            ui.add(
                                egui::DragValue::new(&mut self.chart_val_col)
                                    .range(0..=MAX_COL_IDX),
                            );
                        });
                        if let Some(spec) = &self.cached_chart {
                            draw_chart(ui, spec, 185.0);
                        }
                        ui.separator();
                    }
                    if self.show_pivot {
                        ui.heading("Pivot Summary");
                        ui.horizontal(|ui| {
                            ui.label("Group col:");
                            ui.add(egui::DragValue::new(&mut self.pivot_group_col).range(0..=255));
                            ui.label("Sum col:");
                            ui.add(egui::DragValue::new(&mut self.pivot_val_col).range(0..=255));
                        });
                        for (k, v) in &self.cached_pivot {
                            ui.horizontal(|ui| {
                                ui.label(k);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.strong(format!("{v:.2}"));
                                    },
                                );
                            });
                        }
                        ui.separator();
                    }
                    ui.collapsing("Conditional Formatting & Validation", |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Col:");
                            ui.add(egui::DragValue::new(&mut self.cond_col).range(0..=255));
                            egui::ComboBox::from_id_salt("cond_op_sel")
                                .width(64.0)
                                .selected_text(&self.cond_op)
                                .show_ui(ui, |ui| {
                                    for op in [">", ">=", "<", "<=", "=", "contains"] {
                                        ui.selectable_value(&mut self.cond_op, op.into(), op);
                                    }
                                });
                            ui.add(
                                egui::TextEdit::singleline(&mut self.cond_threshold)
                                    .desired_width(60.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            if ui.small_button("Add Cond Rule").clicked() {
                                self.history.push(self.wb.clone());
                                self.wb.sheets[self.wb.active_sheet].conditional_rules.push(
                                    ConditionalRule {
                                        col: self.cond_col,
                                        op: self.cond_op.clone(),
                                        threshold: self.cond_threshold.clone(),
                                        bg_color: ColorRgba::rgba(250, 204, 21, 70),
                                    },
                                );
                                self.dirty = true;
                                self.invalidate_cache();
                                self.status = "Added conditional formatting rule".into();
                            }
                            if ui.small_button("Clear Cond").clicked() {
                                self.history.push(self.wb.clone());
                                self.wb.sheets[self.wb.active_sheet]
                                    .conditional_rules
                                    .clear();
                                self.dirty = true;
                                self.invalidate_cache();
                            }
                        });
                        ui.small(format!(
                            "Active cond rules: {}",
                            self.wb.sheets[self.wb.active_sheet].conditional_rules.len()
                        ));
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label("Val col:");
                            ui.add(egui::DragValue::new(&mut self.val_col).range(0..=255));
                            ui.add(egui::DragValue::new(&mut self.val_min).prefix("min "));
                            ui.add(egui::DragValue::new(&mut self.val_max).prefix("max "));
                        });
                        ui.horizontal(|ui| {
                            if ui.small_button("Add Range Rule").clicked() {
                                self.history.push(self.wb.clone());
                                self.wb.sheets[self.wb.active_sheet].validation_rules.push(
                                    ValidationRule {
                                        col: self.val_col,
                                        kind: ValidationKind::NumberRange {
                                            min: self.val_min,
                                            max: self.val_max,
                                        },
                                    },
                                );
                                self.dirty = true;
                                self.status = "Added number range validation rule".into();
                            }
                            if ui.small_button("Add NonEmpty").clicked() {
                                self.history.push(self.wb.clone());
                                self.wb.sheets[self.wb.active_sheet].validation_rules.push(
                                    ValidationRule {
                                        col: self.val_col,
                                        kind: ValidationKind::NonEmpty,
                                    },
                                );
                                self.dirty = true;
                                self.status = "Added non-empty validation rule".into();
                            }
                            if ui.small_button("Clear Val").clicked() {
                                self.history.push(self.wb.clone());
                                self.wb.sheets[self.wb.active_sheet]
                                    .validation_rules
                                    .clear();
                                self.dirty = true;
                            }
                        });
                        ui.small(format!(
                            "Active validation rules: {}",
                            self.wb.sheets[self.wb.active_sheet].validation_rules.len()
                        ));
                    });
                });
        }

        // Virtualized grid window using cached visible cell descriptors.
        let mut clicked_cell: Option<(usize, usize, bool)> = None;
        let mut dbl_clicked_cell: Option<(usize, usize)> = None;
        let mut commit_inline_delta: Option<(isize, isize)> = None;
        let mut cancel_inline = false;
        let accent_c32 = to_egui_color(accent);
        let sel_range = self.selection_range();
        let shift_held = ctx.input(|i| i.modifiers.shift);

        egui::CentralPanel::default().show(ui, |ui| {
            let dark = self.prefs.theme == ThemeMode::Dark;
            let header_bg = if dark {
                egui::Color32::from_rgb(36, 48, 42)
            } else {
                egui::Color32::from_rgb(232, 243, 236)
            };
            let error_fg = if dark {
                egui::Color32::from_rgb(252, 165, 165)
            } else {
                egui::Color32::from_rgb(185, 28, 28)
            };
            let error_stroke = egui::Stroke::new(1.0, egui::Color32::from_rgb(220, 38, 38));
            let merge_stroke = egui::Stroke::new(1.0, egui::Color32::from_rgb(14, 165, 233));

            egui::ScrollArea::both().show(ui, |ui| {
                egui::Grid::new("vellum_grid_table")
                    .striped(true)
                    .spacing([2.0, 2.0])
                    .show(ui, |ui| {
                        ui.strong("");
                        for j in 0..VISIBLE_COLS {
                            let c = self.col_offset + j;
                            let lbl = col_to_a1(c);
                            if c == self.sel_col {
                                ui.strong(
                                    egui::RichText::new(format!("  {lbl}  ")).color(accent_c32),
                                );
                            } else {
                                ui.strong(format!("  {lbl}  "));
                            }
                        }
                        ui.end_row();

                        for (i, row_cells) in self.cached_cells.iter().enumerate() {
                            let r = self.row_offset + i;
                            if self.filter_state.is_active()
                                && r > self.filter_state.header_row
                                && !self
                                    .filter_state
                                    .matches_row(&self.wb.sheets[self.wb.active_sheet], r)
                            {
                                continue;
                            }
                            if r == self.sel_row {
                                ui.strong(
                                    egui::RichText::new(format!("{:>4}", r + 1)).color(accent_c32),
                                );
                            } else {
                                ui.weak(format!("{:>4}", r + 1));
                            }

                            for (j, cell) in row_cells.iter().enumerate() {
                                let c = self.col_offset + j;
                                if self.editing_cell == Some((r, c)) {
                                    let te = ui.add_sized(
                                        [92.0, 22.0],
                                        egui::TextEdit::singleline(&mut self.inline_buf),
                                    );
                                    if self.focus_inline {
                                        te.request_focus();
                                        self.focus_inline = false;
                                    }
                                    if te.has_focus() {
                                        self.inline_had_focus = true;
                                    }
                                    let (esc, enter, tab, shift_tab) = ui.input(|inp| {
                                        (
                                            inp.key_pressed(egui::Key::Escape),
                                            inp.key_pressed(egui::Key::Enter),
                                            !inp.modifiers.shift && inp.key_pressed(egui::Key::Tab),
                                            inp.modifiers.shift && inp.key_pressed(egui::Key::Tab),
                                        )
                                    });
                                    if esc {
                                        cancel_inline = true;
                                    } else if enter {
                                        commit_inline_delta = Some((1, 0));
                                    } else if tab {
                                        commit_inline_delta = Some((0, 1));
                                    } else if shift_tab {
                                        commit_inline_delta = Some((0, -1));
                                    } else if te.lost_focus() && self.inline_had_focus {
                                        commit_inline_delta = Some((0, 0));
                                    }
                                    continue;
                                }

                                let is_active = r == self.sel_row && c == self.sel_col;
                                let in_range = sel_range.contains(r, c);
                                let text_val =
                                    if cell.align == CellAlign::Right && !cell.display.is_empty() {
                                        format!("{} ", cell.display)
                                    } else {
                                        cell.display.clone()
                                    };
                                let mut rt = egui::RichText::new(text_val);
                                if cell.bold || cell.is_frozen {
                                    rt = rt.strong();
                                }
                                if cell.italic {
                                    rt = rt.italics();
                                }
                                if cell.is_error {
                                    rt = rt.color(error_fg);
                                }

                                let mut btn = egui::Button::new(rt)
                                    .selected(is_active || in_range)
                                    .truncate();
                                if let Some(bg) = cell.bg_color {
                                    btn = btn.fill(to_egui_color(bg));
                                } else if cell.is_frozen && !is_active && !in_range {
                                    btn = btn.fill(header_bg);
                                }
                                if is_active {
                                    btn = btn.stroke(egui::Stroke::new(1.5, accent_c32));
                                } else if in_range {
                                    btn = btn.stroke(egui::Stroke::new(1.0, accent_c32));
                                } else if cell.is_error {
                                    btn = btn.stroke(error_stroke);
                                } else if cell.merged_label.is_some() {
                                    btn = btn.stroke(merge_stroke);
                                }

                                let mut resp = ui.add_sized([92.0, 22.0], btn);
                                if let Some(m) = &cell.merged_label {
                                    resp = resp.on_hover_text(format!("Merged range {m}"));
                                } else if cell.is_error {
                                    resp = resp.on_hover_text("Formula error");
                                }
                                if resp.double_clicked() {
                                    dbl_clicked_cell = Some((r, c));
                                } else if resp.clicked() {
                                    clicked_cell = Some((r, c, shift_held));
                                }
                            }
                            ui.end_row();
                        }
                    });
            });
        });

        if cancel_inline {
            self.cancel_inline_edit();
        } else if let Some((dr, dc)) = commit_inline_delta {
            self.commit_inline_edit(dr, dc);
        }
        if let Some((r, c)) = dbl_clicked_cell {
            self.begin_inline_edit(r, c);
        } else if let Some((r, c, extend)) = clicked_cell {
            if !extend {
                self.sel_anchor = (r, c);
            }
            self.sel_row = r;
            self.sel_col = c;
            self.sync_formula_bar();
        }
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Grid — Offline Spreadsheet",
        [1240.0, 760.0],
        |cc| Box::new(GridApp::new(cc)),
    )
}
