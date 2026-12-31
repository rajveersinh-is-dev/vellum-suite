//! Vellum Plan — Offline Project & Gantt app with Kahn's topological sort
//! Critical Path Method (CPM) engine, cycle & dangling-dependency detection,
//! multi-predecessor support, working-day/holiday calendars, baselines with
//! schedule variance, interactive dependency Gantt chart, undo/redo, Command
//! Palette, and PDF export.

use eframe::egui;

#[allow(dead_code)]
mod plan_ops;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use vellum_core::{ColorRgba, HistoryStack, SuitePreferences, now_iso};
use vellum_pdf::{PdfDocument, PdfFont};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_command_palette, draw_status_bar, pick_open_file,
    pick_save_file, run_vellum_app,
};

fn today_ymd() -> String {
    now_iso().get(..10).unwrap_or("2026-12-31").to_string()
}

/// Converts a proleptic Gregorian calendar date to days since 1970-01-01.
/// (Howard Hinnant's `days_from_civil` algorithm.)
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Converts days since 1970-01-01 back to `(year, month, day)`.
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (y + i64::from(m <= 2)) as i32;
    (year, m, d)
}

fn parse_ymd(s: &str) -> Option<(i32, u32, u32)> {
    let mut parts = s.trim().split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((y, m, d))
}

fn format_ymd(days_since_epoch: i64) -> String {
    let (y, m, d) = civil_from_days(days_since_epoch);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Returns `true` when the epoch day falls on Saturday or Sunday.
/// 1970-01-01 was a Thursday (4 when Monday = 1 .. Sunday = 7).
fn is_weekend(days_since_epoch: i64) -> bool {
    let dow = (days_since_epoch + 3).rem_euclid(7); // Mon=0..Fri=4, Sat=5, Sun=6
    dow >= 5
}

fn parse_holidays(csv: &str) -> HashSet<u64> {
    csv.split([',', ';', ' '])
        .filter_map(|tok| {
            let t = tok.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<u64>().ok()
            }
        })
        .collect()
}

fn format_variance(variance: Option<i64>) -> String {
    match variance {
        None => "—".into(),
        Some(0) => "On track".into(),
        Some(v) if v > 0 => format!("+{v}d"),
        Some(v) => format!("{v}d"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectTask {
    pub id: u64,
    pub name: String,
    pub duration_days: u64,
    #[serde(default)]
    pub depends_on: Option<u64>,
    #[serde(default)]
    pub predecessors: Vec<u64>,
    pub assignee: String,
    pub progress_pct: u8,
    pub milestone: bool,
    #[serde(default)]
    pub wbs_level: u8,
    #[serde(default)]
    pub baseline_end: Option<u64>,
}

impl ProjectTask {
    /// Returns deduplicated effective predecessor IDs combining legacy `depends_on`
    /// and multi-predecessor `predecessors`.
    pub fn effective_predecessors(&self) -> Vec<u64> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(d) = self.depends_on
            && seen.insert(d)
        {
            out.push(d);
        }
        for &p in &self.predecessors {
            if seen.insert(p) {
                out.push(p);
            }
        }
        out
    }

    pub fn set_predecessors(&mut self, preds: Vec<u64>) {
        let mut dedup = Vec::new();
        let mut seen = HashSet::new();
        for p in preds {
            if p != self.id && seen.insert(p) {
                dedup.push(p);
            }
        }
        self.depends_on = dedup.first().copied();
        self.predecessors = dedup;
    }

    pub fn remove_predecessor(&mut self, target_id: u64) {
        if self.depends_on == Some(target_id) {
            self.depends_on = None;
        }
        self.predecessors.retain(|&p| p != target_id);
        if self.depends_on.is_none() {
            self.depends_on = self.predecessors.first().copied();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CpmTiming {
    es: u64,
    ef: u64,
    ls: u64,
    lf: u64,
    slack: u64,
    critical: bool,
    in_cycle: bool,
}

#[derive(Debug, Clone, Default)]
struct CpmResult {
    timings: HashMap<u64, CpmTiming>,
    project_end: u64,
    cycle_warnings: Vec<String>,
    dangling_warnings: Vec<String>,
    duplicate_id_warnings: Vec<String>,
}

impl CpmResult {
    fn has_warnings(&self) -> bool {
        !self.cycle_warnings.is_empty()
            || !self.dangling_warnings.is_empty()
            || !self.duplicate_id_warnings.is_empty()
    }

    fn all_warnings(&self) -> Vec<String> {
        let mut all = Vec::new();
        all.extend(self.cycle_warnings.iter().cloned());
        all.extend(self.dangling_warnings.iter().cloned());
        all.extend(self.duplicate_id_warnings.iter().cloned());
        all
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Project {
    title: String,
    tasks: Vec<ProjectTask>,
    #[serde(default = "today_ymd")]
    start_date: String,
    #[serde(default)]
    skip_weekends: bool,
    #[serde(default)]
    holidays_csv: String,
}

impl Project {
    fn sample() -> Self {
        Self {
            title: "Vellum v0.2 Release".into(),
            start_date: today_ymd(),
            skip_weekends: true,
            holidays_csv: String::new(),
            tasks: vec![
                ProjectTask {
                    id: 1,
                    name: "Architecture Audit".into(),
                    duration_days: 3,
                    depends_on: None,
                    predecessors: vec![],
                    assignee: "Alice".into(),
                    progress_pct: 100,
                    milestone: false,
                    wbs_level: 0,
                    baseline_end: Some(3),
                },
                ProjectTask {
                    id: 2,
                    name: "Core Engine Build".into(),
                    duration_days: 6,
                    depends_on: Some(1),
                    predecessors: vec![1],
                    assignee: "Bob".into(),
                    progress_pct: 90,
                    milestone: false,
                    wbs_level: 1,
                    baseline_end: Some(9),
                },
                ProjectTask {
                    id: 3,
                    name: "UI & Themes".into(),
                    duration_days: 3,
                    depends_on: Some(1),
                    predecessors: vec![1],
                    assignee: "Carol".into(),
                    progress_pct: 70,
                    milestone: false,
                    wbs_level: 1,
                    baseline_end: Some(6),
                },
                ProjectTask {
                    id: 4,
                    name: "QA & Benchmarks".into(),
                    duration_days: 4,
                    depends_on: Some(2),
                    predecessors: vec![2],
                    assignee: "Dave".into(),
                    progress_pct: 40,
                    milestone: false,
                    wbs_level: 1,
                    baseline_end: Some(13),
                },
                ProjectTask {
                    id: 5,
                    name: "Release Cut".into(),
                    duration_days: 1,
                    depends_on: Some(4),
                    predecessors: vec![4],
                    assignee: "Team".into(),
                    progress_pct: 0,
                    milestone: true,
                    wbs_level: 0,
                    baseline_end: Some(14),
                },
            ],
        }
    }

    /// Computes CPM forward pass (ES/EF) and backward pass (LS/LF/slack) using
    /// Kahn's topological sort with explicit cycle, dangling-predecessor, and
    /// duplicate-ID detection.
    fn compute_cpm(&self) -> CpmResult {
        let mut result = CpmResult::default();
        let mut by_id: HashMap<u64, &ProjectTask> = HashMap::new();
        let mut ordered_ids: Vec<u64> = Vec::new();

        for t in &self.tasks {
            if by_id.contains_key(&t.id) {
                result.duplicate_id_warnings.push(format!(
                    "Duplicate task ID #{} ('{}') ignored in scheduling.",
                    t.id, t.name
                ));
                continue;
            }
            by_id.insert(t.id, t);
            ordered_ids.push(t.id);
        }

        let mut preds_map: HashMap<u64, Vec<u64>> = HashMap::new();
        let mut succs_map: HashMap<u64, Vec<u64>> = HashMap::new();
        let mut indegree: HashMap<u64, usize> = ordered_ids.iter().map(|&id| (id, 0)).collect();
        let mut self_cycle_ids: HashSet<u64> = HashSet::new();

        for &id in &ordered_ids {
            let task = by_id[&id];
            let mut valid_preds = Vec::new();
            for p in task.effective_predecessors() {
                if p == id {
                    self_cycle_ids.insert(id);
                    result.cycle_warnings.push(format!(
                        "Self-dependency cycle on task #{} ('{}').",
                        id, task.name
                    ));
                    continue;
                }
                if !by_id.contains_key(&p) {
                    result.dangling_warnings.push(format!(
                        "Task #{} ('{}') references missing predecessor #{p}.",
                        id, task.name
                    ));
                    continue;
                }
                valid_preds.push(p);
                succs_map.entry(p).or_default().push(id);
                *indegree.entry(id).or_insert(0) += 1;
            }
            preds_map.insert(id, valid_preds);
        }

        // Kahn's topological sort
        let mut queue: VecDeque<u64> = VecDeque::new();
        for &id in &ordered_ids {
            if indegree[&id] == 0 && !self_cycle_ids.contains(&id) {
                queue.push_back(id);
            }
        }

        let mut topo_order: Vec<u64> = Vec::with_capacity(ordered_ids.len());
        while let Some(u) = queue.pop_front() {
            topo_order.push(u);
            if let Some(succs) = succs_map.get(&u) {
                for &v in succs {
                    if self_cycle_ids.contains(&v) {
                        continue;
                    }
                    if let Some(deg) = indegree.get_mut(&v) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 {
                            queue.push_back(v);
                        }
                    }
                }
            }
        }

        let scheduled_set: HashSet<u64> = topo_order.iter().copied().collect();
        let cycle_nodes: Vec<String> = ordered_ids
            .iter()
            .filter(|id| !scheduled_set.contains(id) && !self_cycle_ids.contains(id))
            .map(|id| format!("#{id} ({})", by_id[id].name))
            .collect();
        if !cycle_nodes.is_empty() {
            result.cycle_warnings.push(format!(
                "Dependency cycle detected involving: {}. Cyclic tasks are excluded from CPM totals.",
                cycle_nodes.join(", ")
            ));
        }

        // Forward pass along topological order (no bogus inflated dates)
        let mut es: HashMap<u64, u64> = HashMap::new();
        let mut ef: HashMap<u64, u64> = HashMap::new();
        for &id in &topo_order {
            let task = by_id[&id];
            let start = preds_map
                .get(&id)
                .map(|ps| {
                    ps.iter()
                        .filter_map(|p| ef.get(p).copied())
                        .max()
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            es.insert(id, start);
            ef.insert(id, start.saturating_add(task.duration_days));
        }

        let project_end = ef.values().copied().max().unwrap_or(0);
        result.project_end = project_end;

        // Backward pass in reverse topological order
        let mut lf: HashMap<u64, u64> = HashMap::new();
        let mut ls: HashMap<u64, u64> = HashMap::new();
        for &id in topo_order.iter().rev() {
            let task = by_id[&id];
            let latest_finish = succs_map
                .get(&id)
                .map(|ss| {
                    ss.iter()
                        .filter_map(|s| ls.get(s).copied())
                        .min()
                        .unwrap_or(project_end)
                })
                .unwrap_or(project_end);
            lf.insert(id, latest_finish);
            ls.insert(id, latest_finish.saturating_sub(task.duration_days));
        }

        for &id in &ordered_ids {
            if scheduled_set.contains(&id) {
                let s = es[&id];
                let f = ef[&id];
                let l_s = ls[&id];
                let l_f = lf[&id];
                let slack = l_s.saturating_sub(s);
                result.timings.insert(
                    id,
                    CpmTiming {
                        es: s,
                        ef: f,
                        ls: l_s,
                        lf: l_f,
                        slack,
                        critical: slack == 0,
                        in_cycle: false,
                    },
                );
            } else {
                result.timings.insert(
                    id,
                    CpmTiming {
                        es: 0,
                        ef: 0,
                        ls: 0,
                        lf: 0,
                        slack: 0,
                        critical: false,
                        in_cycle: true,
                    },
                );
            }
        }

        result
    }

    fn calendar_date_for_day(&self, work_day: u64) -> String {
        let start_epoch = parse_ymd(&self.start_date)
            .map(|(y, m, d)| days_from_civil(y, m, d))
            .unwrap_or_else(|| days_from_civil(2026, 12, 31));
        if work_day == 0 {
            return format_ymd(start_epoch);
        }
        let holidays = parse_holidays(&self.holidays_csv);
        let mut cursor = start_epoch;
        let mut counted = 0u64;
        let mut offset = 0u64;
        while counted < work_day {
            cursor += 1;
            offset += 1;
            if self.skip_weekends && is_weekend(cursor) {
                continue;
            }
            if holidays.contains(&offset) {
                continue;
            }
            counted += 1;
            // Safety cap to prevent infinite loop on pathological inputs
            if offset > work_day.saturating_add(100_000) {
                break;
            }
        }
        format_ymd(cursor)
    }

    fn capture_baseline(&mut self, cpm: &CpmResult) {
        for task in &mut self.tasks {
            if let Some(tm) = cpm.timings.get(&task.id)
                && !tm.in_cycle
            {
                task.baseline_end = Some(tm.ef);
            }
        }
    }

    fn clear_baseline(&mut self) {
        for task in &mut self.tasks {
            task.baseline_end = None;
        }
    }

    fn delete_task(&mut self, id: u64) -> bool {
        let before = self.tasks.len();
        self.tasks.retain(|t| t.id != id);
        if self.tasks.len() == before {
            return false;
        }
        for t in &mut self.tasks {
            t.remove_predecessor(id);
        }
        true
    }

    fn move_task(&mut self, id: u64, delta: isize) -> bool {
        let Some(pos) = self.tasks.iter().position(|t| t.id == id) else {
            return false;
        };
        let new_pos = pos as isize + delta;
        if new_pos < 0 || new_pos >= self.tasks.len() as isize {
            return false;
        }
        self.tasks.swap(pos, new_pos as usize);
        true
    }

    fn next_task_id(&self) -> u64 {
        self.tasks.iter().map(|t| t.id).max().unwrap_or(0) + 1
    }

    fn to_pdf(&self, cpm: &CpmResult) -> PdfDocument {
        let mut doc = PdfDocument::new(&self.title);
        doc.set_creator("Vellum Plan");
        let headers = vec![
            "ID".into(),
            "Task (WBS)".into(),
            "Preds".into(),
            "Assignee".into(),
            "ES".into(),
            "EF".into(),
            "Slack".into(),
            "Var".into(),
            "Crit".into(),
            "Prog".into(),
        ];
        let rows: Vec<Vec<String>> = self
            .tasks
            .iter()
            .map(|t| {
                let indent = "  ".repeat((t.wbs_level as usize).min(3));
                let preds = {
                    let ps = t.effective_predecessors();
                    if ps.is_empty() {
                        "—".into()
                    } else {
                        ps.iter()
                            .map(|p| p.to_string())
                            .collect::<Vec<_>>()
                            .join(",")
                    }
                };
                let (es_s, ef_s, slack_s, var_s, crit_s) = match cpm.timings.get(&t.id) {
                    Some(tm) if tm.in_cycle => (
                        "CYCLE".into(),
                        "CYCLE".into(),
                        "—".into(),
                        "—".into(),
                        "ERR".into(),
                    ),
                    Some(tm) => {
                        let var = t.baseline_end.map(|b| tm.ef as i64 - b as i64);
                        (
                            format!("D{}", tm.es),
                            format!("D{}", tm.ef),
                            format!("{}d", tm.slack),
                            format_variance(var),
                            if tm.critical { "YES" } else { "no" }.into(),
                        )
                    }
                    None => ("—".into(), "—".into(), "—".into(), "—".into(), "—".into()),
                };
                let label = if t.milestone {
                    format!("{indent}◆ {}", t.name)
                } else {
                    format!("{indent}{}", t.name)
                };
                vec![
                    t.id.to_string(),
                    label,
                    preds,
                    t.assignee.clone(),
                    es_s,
                    ef_s,
                    slack_s,
                    var_s,
                    crit_s,
                    format!("{}%", t.progress_pct),
                ]
            })
            .collect();
        doc.add_paginated_table(
            &self.title,
            &[30.0, 178.0, 52.0, 72.0, 44.0, 44.0, 48.0, 62.0, 42.0, 48.0],
            &headers,
            &rows,
            792.0,
            612.0,
            8.5,
        );
        if cpm.has_warnings()
            && let Some(first_page) = doc.pages.first_mut()
        {
            let banner = format!("WARNING: {}", cpm.all_warnings().join(" | "));
            first_page.fill_rect(48.0, 58.0, 696.0, 12.0, ColorRgba::rgb(254, 226, 226));
            let clipped: String = banner.chars().take(125).collect();
            first_page.draw_text(
                &clipped,
                52.0,
                60.0,
                PdfFont::HelveticaBold,
                7.2,
                ColorRgba::rgb(185, 28, 28),
            );
        }
        doc
    }
}

struct PlanApp {
    project: Project,
    history: HistoryStack<Project>,
    dirty: bool,
    current_path: Option<PathBuf>,
    cached_cpm: CpmResult,
    cpm_dirty: bool,
    selected_task_id: Option<u64>,
    task_costs: HashMap<u64, (f64, f64)>,
    baseline_snapshot: Option<plan_ops::BaselineSnapshot>,
    new_name: String,
    new_assignee: String,
    new_dur: u64,
    new_chain_last: bool,
    new_milestone: bool,
    palette_open: bool,
    palette_query: String,
    status: String,
    status_is_error: bool,
    prefs: SuitePreferences,
}

impl PlanApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, ColorRgba::rgb(79, 70, 229));
        let project = Project::sample();
        let cached_cpm = project.compute_cpm();
        let selected_task_id = project.tasks.first().map(|t| t.id);
        let mut task_costs = HashMap::new();
        for t in &project.tasks {
            let planned = t.duration_days as f64 * 800.0;
            let actual = planned * (t.progress_pct as f64 / 100.0);
            task_costs.insert(t.id, (planned, actual));
        }
        Self {
            project,
            history: HistoryStack::new(64),
            dirty: false,
            current_path: None,
            cached_cpm,
            cpm_dirty: false,
            selected_task_id,
            task_costs,
            baseline_snapshot: None,
            new_name: String::new(),
            new_assignee: "Unassigned".into(),
            new_dur: 3,
            new_chain_last: false,
            new_milestone: false,
            palette_open: false,
            palette_query: String::new(),
            status: "Ready (offline CPM scheduler active)".into(),
            status_is_error: false,
            prefs,
        }
    }

    fn set_status(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status = msg.into();
        self.status_is_error = is_error;
    }

    fn ensure_cpm(&mut self) {
        if self.cpm_dirty {
            self.cached_cpm = self.project.compute_cpm();
            self.cpm_dirty = false;
        }
    }

    fn record_undo_snapshot(&mut self) {
        self.history.push(self.project.clone());
        self.dirty = true;
        self.cpm_dirty = true;
    }

    fn mark_mutated(&mut self) {
        self.dirty = true;
        self.cpm_dirty = true;
    }

    fn undo(&mut self) {
        if let Some(prev) = self.history.undo(self.project.clone()) {
            self.project = prev;
            self.dirty = self.history.is_dirty_since_save();
            self.cpm_dirty = true;
            self.set_status("Undid last change", false);
        } else {
            self.set_status("Nothing to undo", false);
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.history.redo(self.project.clone()) {
            self.project = next;
            self.dirty = self.history.is_dirty_since_save();
            self.cpm_dirty = true;
            self.set_status("Redid change", false);
        } else {
            self.set_status("Nothing to redo", false);
        }
    }

    fn open_project_dialog(&mut self) {
        if let Some(p) = pick_open_file("Vellum Plan", &["vpln", "json"]) {
            match read_json::<Project>(&p) {
                Ok(pr) => {
                    self.selected_task_id = pr.tasks.first().map(|t| t.id);
                    self.project = pr;
                    self.history.clear();
                    self.history.mark_saved();
                    self.current_path = Some(p.clone());
                    self.dirty = false;
                    self.cpm_dirty = true;
                    self.prefs.add_recent_file(&p);
                    if let Err(e) = self.prefs.save() {
                        self.set_status(format!("Opened (prefs warning: {e})"), false);
                    } else {
                        self.set_status(format!("Opened {}", p.display()), false);
                    }
                }
                Err(e) => self.set_status(format!("Open failed: {e}"), true),
            }
        }
    }

    fn save_project(&mut self, force_dialog: bool) {
        let target = if force_dialog || self.current_path.is_none() {
            pick_save_file("Vellum Plan", &["vpln"], "project.vpln")
        } else {
            self.current_path.clone()
        };
        if let Some(p) = target {
            match atomic_write_json(&p, &self.project, self.prefs.max_backups) {
                Ok(()) => {
                    self.current_path = Some(p.clone());
                    self.history.mark_saved();
                    self.dirty = false;
                    self.prefs.add_recent_file(&p);
                    if let Err(e) = self.prefs.save() {
                        self.set_status(
                            format!("Saved {} (prefs warning: {e})", p.display()),
                            false,
                        );
                    } else {
                        self.set_status(format!("Saved {}", p.display()), false);
                    }
                }
                Err(e) => self.set_status(format!("Save failed: {e}"), true),
            }
        }
    }

    fn export_pdf_dialog(&mut self) {
        self.ensure_cpm();
        if let Some(p) = pick_save_file("PDF", &["pdf"], "schedule.pdf") {
            match self.project.to_pdf(&self.cached_cpm).save(&p) {
                Ok(()) => self.set_status(format!("Exported PDF: {}", p.display()), false),
                Err(e) => self.set_status(format!("PDF export failed: {e}"), true),
            }
        }
    }

    fn build_schedule_report(&self) -> (Vec<plan_ops::Dependency>, plan_ops::ScheduleReport) {
        let inputs: Vec<plan_ops::SchedTaskInput> = self
            .project
            .tasks
            .iter()
            .map(|t| plan_ops::SchedTaskInput {
                id: t.id,
                name: t.name.clone(),
                duration_days: t.duration_days,
            })
            .collect();
        let mut deps = Vec::new();
        for t in &self.project.tasks {
            for pred_id in t.effective_predecessors() {
                deps.push(plan_ops::Dependency {
                    from: pred_id,
                    to: t.id,
                    dep_type: plan_ops::DepType::FS,
                    lag_days: 0,
                });
            }
        }
        let report = plan_ops::schedule_tasks_with_deps(&inputs, &deps);
        (deps, report)
    }

    fn build_export_rows(
        &self,
        cpm: &CpmResult,
    ) -> Vec<(u64, String, String, String, u64, u8, bool, String)> {
        self.project
            .tasks
            .iter()
            .map(|t| {
                let (es, ef) = cpm
                    .timings
                    .get(&t.id)
                    .map(|tm| (tm.es, tm.ef))
                    .unwrap_or((0, t.duration_days));
                (
                    t.id,
                    t.name.clone(),
                    self.project.calendar_date_for_day(es),
                    self.project.calendar_date_for_day(ef),
                    t.duration_days,
                    t.progress_pct,
                    t.milestone,
                    t.assignee.clone(),
                )
            })
            .collect()
    }

    fn build_cost_summary(&self) -> plan_ops::CostSummary {
        let items: Vec<plan_ops::TaskCost> = self
            .project
            .tasks
            .iter()
            .map(|t| {
                let (planned, actual) = self.task_costs.get(&t.id).copied().unwrap_or((0.0, 0.0));
                plan_ops::TaskCost {
                    task_id: t.id,
                    planned,
                    actual,
                    progress_pct: t.progress_pct,
                }
            })
            .collect();
        plan_ops::summarize_project_cost(&items)
    }

    fn detect_resource_overallocations(
        &self,
        sched: &plan_ops::ScheduleReport,
    ) -> Vec<plan_ops::OverallocationWarning> {
        let mut res_ids: HashMap<String, u64> = HashMap::new();
        let mut resources: Vec<plan_ops::Resource> = Vec::new();
        let mut assignments: Vec<plan_ops::ResourceAssignment> = Vec::new();
        for t in &self.project.tasks {
            let name = t.assignee.trim();
            if name.is_empty() || name.eq_ignore_ascii_case("unassigned") {
                continue;
            }
            let key = name.to_ascii_lowercase();
            let rid = if let Some(&existing) = res_ids.get(&key) {
                existing
            } else {
                let next_id = resources.len() as u64 + 1;
                res_ids.insert(key, next_id);
                resources.push(plan_ops::Resource {
                    id: next_id,
                    name: name.to_string(),
                    max_capacity_pct: 100,
                    hourly_rate: 100.0,
                });
                next_id
            };
            assignments.push(plan_ops::ResourceAssignment {
                task_id: t.id,
                resource_id: rid,
                allocation_pct: 100,
            });
        }
        plan_ops::detect_overallocation(&resources, &assignments, sched)
    }

    fn export_msp_xml_dialog(&mut self) {
        self.ensure_cpm();
        if let Some(p) = pick_save_file("MS Project XML", &["xml"], "schedule.xml") {
            let (deps, _) = self.build_schedule_report();
            let owned = self.build_export_rows(&self.cached_cpm);
            let refs: Vec<plan_ops::ExportTask<'_>> = owned
                .iter()
                .map(|r| plan_ops::ExportTask {
                    id: r.0,
                    name: &r.1,
                    start_ymd: &r.2,
                    end_ymd: &r.3,
                    duration_days: r.4,
                    progress_pct: r.5,
                    milestone: r.6,
                    assignee: &r.7,
                })
                .collect();
            let xml = plan_ops::export_plan_msp_xml(&self.project.title, &refs, &deps);
            match std::fs::write(&p, xml) {
                Ok(()) => {
                    self.set_status(format!("Exported MS Project XML: {}", p.display()), false)
                }
                Err(e) => self.set_status(format!("XML export failed: {e}"), true),
            }
        }
    }

    fn export_csv_dialog(&mut self) {
        self.ensure_cpm();
        if let Some(p) = pick_save_file("CSV", &["csv"], "schedule.csv") {
            let owned = self.build_export_rows(&self.cached_cpm);
            let refs: Vec<plan_ops::ExportTask<'_>> = owned
                .iter()
                .map(|r| plan_ops::ExportTask {
                    id: r.0,
                    name: &r.1,
                    start_ymd: &r.2,
                    end_ymd: &r.3,
                    duration_days: r.4,
                    progress_pct: r.5,
                    milestone: r.6,
                    assignee: &r.7,
                })
                .collect();
            let csv = plan_ops::export_plan_csv(&refs);
            match std::fs::write(&p, csv) {
                Ok(()) => {
                    self.set_status(format!("Exported formula-safe CSV: {}", p.display()), false)
                }
                Err(e) => self.set_status(format!("CSV export failed: {e}"), true),
            }
        }
    }

    fn export_ical_dialog(&mut self) {
        self.ensure_cpm();
        if let Some(p) = pick_save_file("iCalendar", &["ics"], "schedule.ics") {
            let owned = self.build_export_rows(&self.cached_cpm);
            let refs: Vec<plan_ops::ExportTask<'_>> = owned
                .iter()
                .map(|r| plan_ops::ExportTask {
                    id: r.0,
                    name: &r.1,
                    start_ymd: &r.2,
                    end_ymd: &r.3,
                    duration_days: r.4,
                    progress_pct: r.5,
                    milestone: r.6,
                    assignee: &r.7,
                })
                .collect();
            let ics = plan_ops::export_plan_ical(&self.project.title, &refs);
            match std::fs::write(&p, ics) {
                Ok(()) => self.set_status(format!("Exported iCal: {}", p.display()), false),
                Err(e) => self.set_status(format!("iCal export failed: {e}"), true),
            }
        }
    }

    fn add_new_task(&mut self) {
        let trimmed = self.new_name.trim().to_string();
        if trimmed.is_empty() {
            self.set_status("Task name cannot be empty", true);
            return;
        }
        self.record_undo_snapshot();
        let id = self.project.next_task_id();
        let preds = if self.new_chain_last {
            self.project
                .tasks
                .last()
                .map(|t| vec![t.id])
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let dur = if self.new_milestone { 0 } else { self.new_dur };
        let task = ProjectTask {
            id,
            name: trimmed,
            duration_days: dur,
            depends_on: preds.first().copied(),
            predecessors: preds,
            assignee: self.new_assignee.trim().to_string(),
            progress_pct: 0,
            milestone: self.new_milestone,
            wbs_level: 0,
            baseline_end: None,
        };
        self.project.tasks.push(task);
        self.selected_task_id = Some(id);
        self.new_name.clear();
        self.set_status(format!("Added task #{id}"), false);
    }
}

impl eframe::App for PlanApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(79, 70, 229);
        let ctx = ui.ctx().clone();

        // Keyboard shortcuts
        let (do_save, do_save_as, do_open, do_undo, do_redo) = ctx.input(|i| {
            let cmd = i.modifiers.command;
            let shift = i.modifiers.shift;
            (
                cmd && !shift && i.key_pressed(egui::Key::S),
                cmd && shift && i.key_pressed(egui::Key::S),
                cmd && i.key_pressed(egui::Key::O),
                cmd && !shift && i.key_pressed(egui::Key::Z),
                (cmd && i.key_pressed(egui::Key::Y))
                    || (cmd && shift && i.key_pressed(egui::Key::Z)),
            )
        });
        if do_save_as {
            self.save_project(true);
        } else if do_save {
            self.save_project(false);
        }
        if do_open {
            self.open_project_dialog();
        }
        if do_undo {
            self.undo();
        }
        if do_redo {
            self.redo();
        }

        let cmds = [
            ("Open .vpln...", "Ctrl+O"),
            ("Save .vpln", "Ctrl+S"),
            ("Save As .vpln...", "Ctrl+Shift+S"),
            ("Export Schedule PDF...", ""),
            ("Export MS Project XML...", ""),
            ("Export Formula-Safe CSV...", ""),
            ("Export iCalendar (.ics)...", ""),
            ("Undo", "Ctrl+Z"),
            ("Redo", "Ctrl+Y"),
            ("Capture Baseline", ""),
            ("Clear Baseline", ""),
            ("Toggle Skip Weekends", ""),
            ("Delete Selected Task", ""),
        ];
        if let Some(idx) =
            draw_command_palette(&ctx, &mut self.palette_open, &mut self.palette_query, &cmds)
        {
            match idx {
                0 => self.open_project_dialog(),
                1 => self.save_project(false),
                2 => self.save_project(true),
                3 => self.export_pdf_dialog(),
                4 => self.export_msp_xml_dialog(),
                5 => self.export_csv_dialog(),
                6 => self.export_ical_dialog(),
                7 => self.undo(),
                8 => self.redo(),
                9 => {
                    self.ensure_cpm();
                    let snap = self.cached_cpm.clone();
                    let (_, sched) = self.build_schedule_report();
                    self.record_undo_snapshot();
                    self.project.capture_baseline(&snap);
                    self.baseline_snapshot = Some(plan_ops::capture_baseline_snapshot(
                        "Baseline",
                        &today_ymd(),
                        &sched,
                    ));
                    self.set_status("Captured baseline from current CPM EF dates", false);
                }
                10 => {
                    self.record_undo_snapshot();
                    self.project.clear_baseline();
                    self.baseline_snapshot = None;
                    self.set_status("Cleared baseline dates", false);
                }
                11 => {
                    self.record_undo_snapshot();
                    self.project.skip_weekends = !self.project.skip_weekends;
                    self.set_status(
                        format!(
                            "Skip weekends: {}",
                            if self.project.skip_weekends {
                                "ON"
                            } else {
                                "OFF"
                            }
                        ),
                        false,
                    );
                }
                12 => {
                    if let Some(id) = self.selected_task_id {
                        self.record_undo_snapshot();
                        if self.project.delete_task(id) {
                            self.selected_task_id = self.project.tasks.first().map(|t| t.id);
                            self.set_status(
                                format!("Deleted task #{id} and cleaned dependencies"),
                                false,
                            );
                        }
                    }
                }
                _ => {}
            }
        }

        self.ensure_cpm();
        let cpm = self.cached_cpm.clone();
        let project_end = cpm.project_end;
        let (_, sched_report) = self.build_schedule_report();
        let overallocations = self.detect_resource_overallocations(&sched_report);
        let cost_summary = self.build_cost_summary();

        egui::Panel::top("plan_top").show(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Plan",
                &self.project.title,
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vpln... (Ctrl+O)").clicked() {
                        self.open_project_dialog();
                        ui.close();
                    }
                    if ui.button("Save .vpln (Ctrl+S)").clicked() {
                        self.save_project(false);
                        ui.close();
                    }
                    if ui.button("Save As .vpln...").clicked() {
                        self.save_project(true);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Export Schedule PDF...").clicked() {
                        self.export_pdf_dialog();
                        ui.close();
                    }
                    if ui.button("Export MS Project XML...").clicked() {
                        self.export_msp_xml_dialog();
                        ui.close();
                    }
                    if ui.button("Export Formula-Safe CSV...").clicked() {
                        self.export_csv_dialog();
                        ui.close();
                    }
                    if ui.button("Export iCalendar (.ics)...").clicked() {
                        self.export_ical_dialog();
                        ui.close();
                    }
                });
                if ui
                    .add_enabled(self.history.can_undo(), egui::Button::new("Undo"))
                    .clicked()
                {
                    self.undo();
                }
                if ui
                    .add_enabled(self.history.can_redo(), egui::Button::new("Redo"))
                    .clicked()
                {
                    self.redo();
                }
                ui.separator();
                if ui.button("Capture Baseline").clicked() {
                    self.record_undo_snapshot();
                    self.project.capture_baseline(&cpm);
                    self.baseline_snapshot = Some(plan_ops::capture_baseline_snapshot(
                        "Baseline",
                        &today_ymd(),
                        &sched_report,
                    ));
                    self.set_status("Captured baseline for all scheduled tasks", false);
                }
                if ui.small_button("Clear Baseline").clicked() {
                    self.record_undo_snapshot();
                    self.project.clear_baseline();
                    self.baseline_snapshot = None;
                    self.set_status("Baseline cleared", false);
                }
                ui.separator();
                if ui
                    .checkbox(&mut self.project.skip_weekends, "Skip Weekends")
                    .changed()
                {
                    self.dirty = true;
                }
                ui.label("Start:");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.project.start_date)
                            .desired_width(82.0)
                            .hint_text("YYYY-MM-DD"),
                    )
                    .changed()
                {
                    self.dirty = true;
                }
                ui.label("Holidays (days):");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.project.holidays_csv)
                            .desired_width(72.0)
                            .hint_text("e.g. 5,12"),
                    )
                    .changed()
                {
                    self.dirty = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_name)
                        .hint_text("New task name")
                        .desired_width(170.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_assignee)
                        .hint_text("Assignee")
                        .desired_width(92.0),
                );
                ui.add(
                    egui::DragValue::new(&mut self.new_dur)
                        .range(0..=365)
                        .suffix("d"),
                );
                ui.checkbox(&mut self.new_milestone, "Milestone");
                ui.checkbox(&mut self.new_chain_last, "Chain to last");
                if ui.button("+ Add Task").clicked() {
                    self.add_new_task();
                }
                if ui.small_button("Palette (Ctrl+K)").clicked() {
                    self.palette_open = true;
                    self.palette_query.clear();
                }
            });
            if cpm.has_warnings() || !overallocations.is_empty() {
                ui.separator();
                let warn_col = if ui.visuals().dark_mode {
                    egui::Color32::from_rgb(252, 165, 165)
                } else {
                    egui::Color32::from_rgb(185, 28, 28)
                };
                for w in cpm.all_warnings() {
                    ui.colored_label(warn_col, format!("⚠ {w}"));
                }
                if !overallocations.is_empty() {
                    let first = &overallocations[0];
                    ui.colored_label(
                        warn_col,
                        format!(
                            "⚠ Resource over-allocation ({} conflict day(s)): '{}' at {}% (max {}%) on D{} (tasks {:?})",
                            overallocations.len(),
                            first.resource_name,
                            first.total_pct,
                            first.max_pct,
                            first.day,
                            first.task_ids
                        ),
                    );
                }
            }
        });

        egui::Panel::bottom("plan_bottom").show(ui, |ui| {
            let crit_count = cpm.timings.values().filter(|t| t.critical).count();
            let end_cal = self.project.calendar_date_for_day(project_end);
            let left = if self.status_is_error {
                format!("Error: {}", self.status)
            } else {
                self.status.clone()
            };
            draw_status_bar(
                ui,
                &left,
                &format!(
                    "{} tasks | {} critical | {} work days | End: {end_cal}",
                    self.project.tasks.len(),
                    crit_count,
                    project_end
                ),
            );
        });

        egui::Panel::right("plan_editor")
            .resizable(true)
            .default_size(270.0)
            .show(ui, |ui| {
                ui.heading("Task Editor");
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("plan_editor_scroll")
                    .show(ui, |ui| {
                        let Some(sel_id) = self.selected_task_id else {
                            ui.weak("Select a task row to edit its properties.");
                            return;
                        };
                        let all_tasks: Vec<(u64, String)> = self
                            .project
                            .tasks
                            .iter()
                            .filter(|t| t.id != sel_id)
                            .map(|t| (t.id, format!("#{}: {}", t.id, t.name)))
                            .collect();
                        let Some(idx) = self.project.tasks.iter().position(|t| t.id == sel_id)
                        else {
                            ui.weak("Selected task no longer exists.");
                            return;
                        };

                        let pre_edit = self.project.clone();
                        let mut mutated = false;
                        let mut push_undo = false;
                        {
                            let t = &mut self.project.tasks[idx];
                            ui.strong(format!("Task #{}", t.id));
                            ui.label("Name:");
                            let nr = ui.text_edit_singleline(&mut t.name);
                            if nr.gained_focus() {
                                push_undo = true;
                            }
                            if nr.changed() {
                                mutated = true;
                            }
                            ui.label("Assignee:");
                            let ar = ui.text_edit_singleline(&mut t.assignee);
                            if ar.gained_focus() {
                                push_undo = true;
                            }
                            if ar.changed() {
                                mutated = true;
                            }
                            ui.horizontal(|ui| {
                                ui.label("Duration:");
                                let dr = ui.add(
                                    egui::DragValue::new(&mut t.duration_days)
                                        .range(0..=365)
                                        .suffix("d"),
                                );
                                if dr.drag_started() {
                                    push_undo = true;
                                }
                                if dr.changed() {
                                    mutated = true;
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label("Progress:");
                                let pr = ui.add(
                                    egui::DragValue::new(&mut t.progress_pct)
                                        .range(0..=100)
                                        .suffix("%"),
                                );
                                if pr.drag_started() {
                                    push_undo = true;
                                }
                                if pr.changed() {
                                    mutated = true;
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label("WBS Level:");
                                for lvl in 0u8..=3 {
                                    if ui
                                        .selectable_value(&mut t.wbs_level, lvl, format!("L{lvl}"))
                                        .clicked()
                                    {
                                        push_undo = true;
                                        mutated = true;
                                    }
                                }
                            });
                            if ui
                                .checkbox(&mut t.milestone, "Milestone (diamond)")
                                .changed()
                            {
                                push_undo = true;
                                mutated = true;
                            }

                            ui.separator();
                            ui.strong("Predecessors");
                            let mut current_preds = t.effective_predecessors();
                            let mut preds_changed = false;
                            for (pid, plabel) in &all_tasks {
                                let mut checked = current_preds.contains(pid);
                                if ui.checkbox(&mut checked, plabel).changed() {
                                    if checked {
                                        current_preds.push(*pid);
                                    } else {
                                        current_preds.retain(|x| x != pid);
                                    }
                                    preds_changed = true;
                                }
                            }
                            if preds_changed {
                                push_undo = true;
                                t.set_predecessors(current_preds);
                                mutated = true;
                            }
                        }

                        if push_undo {
                            self.history.push(pre_edit);
                        }
                        if mutated {
                            self.mark_mutated();
                        }

                        if let Some(tm) = cpm.timings.get(&sel_id) {
                            ui.separator();
                            ui.strong("CPM Schedule");
                            if tm.in_cycle {
                                ui.colored_label(
                                    egui::Color32::from_rgb(225, 29, 72),
                                    "In dependency cycle",
                                );
                            } else {
                                let baseline_end = self.project.tasks[idx].baseline_end;
                                let var = baseline_end.map(|b| tm.ef as i64 - b as i64);
                                ui.small(format!(
                                    "ES: D{} | EF: D{} ({})",
                                    tm.es,
                                    tm.ef,
                                    self.project.calendar_date_for_day(tm.ef)
                                ));
                                ui.small(format!(
                                    "LS: D{} | LF: D{} | Slack: {}d",
                                    tm.ls, tm.lf, tm.slack
                                ));
                                ui.small(format!(
                                    "Variance: {} | Critical: {}",
                                    format_variance(var),
                                    if tm.critical { "YES" } else { "no" }
                                ));
                            }
                        }

                        ui.separator();
                        ui.strong("Project Cost Summary (EVM)");
                        ui.small(format!(
                            "Planned: ${:.0}  |  Actual: ${:.0}",
                            cost_summary.total_planned, cost_summary.total_actual
                        ));
                        let cpi_txt = cost_summary
                            .cpi
                            .map(|c| format!("{c:.2}"))
                            .unwrap_or_else(|| "—".into());
                        ui.small(format!(
                            "EV: ${:.0}  |  CV: ${:.0}  |  CPI: {cpi_txt}",
                            cost_summary.earned_value, cost_summary.cost_variance
                        ));
                        if let Some(ref snap) = self.baseline_snapshot {
                            let var_rep = plan_ops::compute_baseline_variance(snap, &sched_report);
                            ui.separator();
                            ui.strong(format!("Baseline Variance ({})", var_rep.label));
                            ui.small(format!(
                                "{} delayed  |  {} ahead  |  {} on track  |  Max slip: {}d",
                                var_rep.delayed_count,
                                var_rep.ahead_count,
                                var_rep.on_track_count,
                                var_rep.max_slip_days
                            ));
                        }
                        if let Some(cost_entry) = self.task_costs.get_mut(&sel_id) {
                            ui.separator();
                            ui.strong("Task Cost");
                            ui.horizontal(|ui| {
                                ui.label("Planned $:");
                                ui.add(
                                    egui::DragValue::new(&mut cost_entry.0)
                                        .range(0.0..=1_000_000.0)
                                        .speed(50.0),
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Actual $:");
                                ui.add(
                                    egui::DragValue::new(&mut cost_entry.1)
                                        .range(0.0..=1_000_000.0)
                                        .speed(50.0),
                                );
                            });
                        }

                        ui.separator();
                        ui.horizontal(|ui| {
                            if ui.button("Move Up").clicked() {
                                self.record_undo_snapshot();
                                if self.project.move_task(sel_id, -1) {
                                    self.set_status("Moved task up", false);
                                }
                            }
                            if ui.button("Move Down").clicked() {
                                self.record_undo_snapshot();
                                if self.project.move_task(sel_id, 1) {
                                    self.set_status("Moved task down", false);
                                }
                            }
                        });
                        if ui
                            .button("Delete Task")
                            .on_hover_text("Deletes task and cleans referencing predecessors")
                            .clicked()
                        {
                            self.record_undo_snapshot();
                            if self.project.delete_task(sel_id) {
                                self.selected_task_id = self.project.tasks.first().map(|t| t.id);
                                self.set_status(
                                    format!("Deleted task #{sel_id} and cleaned dependencies"),
                                    false,
                                );
                            }
                        }
                    });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            let max_baseline = self
                .project
                .tasks
                .iter()
                .filter_map(|t| t.baseline_end)
                .max()
                .unwrap_or(0);
            let total_days = project_end.max(max_baseline).max(16) + 2;
            let day_w = 34.0f32;
            let row_h = 28.0f32;
            let header_h = 24.0f32;
            let left_col_w = 438.0f32;
            let gantt_w = total_days as f32 * day_w;
            let dark = ui.visuals().dark_mode;
            let track_bg = ui.visuals().extreme_bg_color;
            let row_alt_bg = ui.visuals().faint_bg_color;
            let grid_col = ui.visuals().widgets.noninteractive.bg_stroke.color;
            let text_col = ui.visuals().text_color();
            let weak_col = ui.visuals().weak_text_color();

            egui::ScrollArea::both()
                .id_salt("plan_gantt_scroll")
                .show(ui, |ui| {
                    // Header row
                    let (hdr_rect, _) = ui.allocate_exact_size(
                        egui::vec2(left_col_w + gantt_w, header_h),
                        egui::Sense::hover(),
                    );
                    let hp = ui.painter_at(hdr_rect);
                    hp.rect_filled(hdr_rect, 0.0, row_alt_bg);
                    hp.line_segment(
                        [hdr_rect.left_bottom(), hdr_rect.right_bottom()],
                        egui::Stroke::new(1.0, grid_col),
                    );
                    hp.text(
                        egui::pos2(hdr_rect.left() + 8.0, hdr_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "Task (WBS)",
                        egui::FontId::proportional(11.5),
                        text_col,
                    );
                    hp.text(
                        egui::pos2(hdr_rect.left() + 216.0, hdr_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "Assignee",
                        egui::FontId::proportional(11.0),
                        weak_col,
                    );
                    hp.text(
                        egui::pos2(hdr_rect.left() + 290.0, hdr_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "Slack",
                        egui::FontId::proportional(11.0),
                        weak_col,
                    );
                    hp.text(
                        egui::pos2(hdr_rect.left() + 338.0, hdr_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "Var",
                        egui::FontId::proportional(11.0),
                        weak_col,
                    );
                    hp.text(
                        egui::pos2(hdr_rect.left() + 394.0, hdr_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "Prog",
                        egui::FontId::proportional(11.0),
                        weak_col,
                    );

                    // Day time-scale header ticks
                    let gantt_x = hdr_rect.left() + left_col_w;
                    for d in 0..=total_days {
                        let tx = gantt_x + d as f32 * day_w;
                        let is_major = d % 5 == 0;
                        if is_major {
                            hp.line_segment(
                                [egui::pos2(tx, hdr_rect.top()), egui::pos2(tx, hdr_rect.bottom())],
                                egui::Stroke::new(1.0, grid_col),
                            );
                            hp.text(
                                egui::pos2(tx + 3.0, hdr_rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                format!("D{d}"),
                                egui::FontId::proportional(10.0),
                                text_col,
                            );
                        } else {
                            hp.line_segment(
                                [
                                    egui::pos2(tx, hdr_rect.bottom() - 5.0),
                                    egui::pos2(tx, hdr_rect.bottom()),
                                ],
                                egui::Stroke::new(0.5, grid_col),
                            );
                        }
                    }

                    // Body canvas
                    let num_rows = self.project.tasks.len();
                    let body_h = (num_rows as f32 * row_h).max(row_h);
                    let (body_rect, _) = ui.allocate_exact_size(
                        egui::vec2(left_col_w + gantt_w, body_h),
                        egui::Sense::hover(),
                    );
                    let painter = ui.painter_at(body_rect);
                    let gx = body_rect.left() + left_col_w;

                    // Vertical day gridlines on Gantt area
                    for d in 0..=total_days {
                        let tx = gx + d as f32 * day_w;
                        let stroke = if d % 5 == 0 {
                            egui::Stroke::new(0.9, grid_col)
                        } else {
                            egui::Stroke::new(0.35, grid_col.linear_multiply(0.55))
                        };
                        painter.line_segment(
                            [egui::pos2(tx, body_rect.top()), egui::pos2(tx, body_rect.bottom())],
                            stroke,
                        );
                    }

                    // First pass: row backgrounds, labels, track bars, baseline markers, capture anchors
                    let mut anchors: HashMap<u64, (f32, f32, f32)> = HashMap::new();
                    let mut clicked_task: Option<u64> = None;

                    for (ri, task) in self.project.tasks.iter().enumerate() {
                        let ry = body_rect.top() + ri as f32 * row_h;
                        let row_rect = egui::Rect::from_min_size(
                            egui::pos2(body_rect.left(), ry),
                            egui::vec2(left_col_w + gantt_w, row_h),
                        );
                        let is_sel = self.selected_task_id == Some(task.id);
                        let row_bg = if is_sel {
                            ui.visuals().selection.bg_fill
                        } else if ri % 2 == 1 {
                            row_alt_bg
                        } else {
                            track_bg
                        };
                        painter.rect_filled(row_rect, 0.0, row_bg);

                        // Gantt track background (theme-aware for Dark & Light modes!)
                        let track_rect = egui::Rect::from_min_size(
                            egui::pos2(gx, ry + 1.0),
                            egui::vec2(gantt_w, row_h - 2.0),
                        );
                        painter.rect_filled(track_rect, 0.0, track_bg.linear_multiply(0.92));

                        let tm = cpm.timings.get(&task.id).copied().unwrap_or(CpmTiming {
                            es: 0,
                            ef: 0,
                            ls: 0,
                            lf: 0,
                            slack: 0,
                            critical: false,
                            in_cycle: true,
                        });
                        let var = task.baseline_end.map(|b| tm.ef as i64 - b as i64);

                        // Left table columns (clip task name so long titles never overlap Assignee)
                        let indent = (task.wbs_level as f32).min(3.0) * 12.0;
                        let title_lbl = if task.milestone {
                            format!("{}. ◆ {}", task.id, task.name)
                        } else {
                            format!("{}. {}", task.id, task.name)
                        };
                        let name_clip = egui::Rect::from_min_max(
                            egui::pos2(body_rect.left() + 4.0, ry),
                            egui::pos2(body_rect.left() + 210.0, ry + row_h),
                        );
                        ui.painter_at(name_clip).text(
                            egui::pos2(body_rect.left() + 8.0 + indent, row_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            title_lbl,
                            egui::FontId::proportional(11.5),
                            text_col,
                        );
                        let assignee_clip = egui::Rect::from_min_max(
                            egui::pos2(body_rect.left() + 212.0, ry),
                            egui::pos2(body_rect.left() + 286.0, ry + row_h),
                        );
                        ui.painter_at(assignee_clip).text(
                            egui::pos2(body_rect.left() + 216.0, row_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            &task.assignee,
                            egui::FontId::proportional(11.0),
                            weak_col,
                        );
                        let slack_txt = if tm.in_cycle {
                            "CYC".into()
                        } else {
                            format!("{}d", tm.slack)
                        };
                        painter.text(
                            egui::pos2(body_rect.left() + 290.0, row_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            slack_txt,
                            egui::FontId::proportional(11.0),
                            text_col,
                        );
                        let var_col = match var {
                            Some(v) if v > 0 => egui::Color32::from_rgb(225, 29, 72),
                            Some(v) if v < 0 => egui::Color32::from_rgb(22, 163, 74),
                            _ => weak_col,
                        };
                        painter.text(
                            egui::pos2(body_rect.left() + 338.0, row_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            format_variance(var),
                            egui::FontId::proportional(10.5),
                            var_col,
                        );
                        painter.text(
                            egui::pos2(body_rect.left() + 394.0, row_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            format!("{}%", task.progress_pct),
                            egui::FontId::proportional(10.5),
                            weak_col,
                        );

                        // Subtle baseline bar marker below main bar
                        if let Some(b_end) = task.baseline_end {
                            let bx0 = gx;
                            let bx1 = gx + b_end as f32 * day_w;
                            let by = ry + row_h - 4.0;
                            let bcol = if dark {
                                egui::Color32::from_rgb(148, 163, 184)
                            } else {
                                egui::Color32::from_rgb(100, 116, 139)
                            };
                            painter.line_segment(
                                [egui::pos2(bx0, by), egui::pos2(bx1, by)],
                                egui::Stroke::new(1.5, bcol.linear_multiply(0.6)),
                            );
                            painter.circle_filled(egui::pos2(bx1, by), 2.5, bcol);
                        }

                        // Main Gantt bar or diamond milestone
                        let bar_cy = ry + 12.0;
                        let base_color = if tm.in_cycle {
                            egui::Color32::from_rgb(217, 119, 6)
                        } else if tm.critical {
                            egui::Color32::from_rgb(225, 29, 72)
                        } else {
                            egui::Color32::from_rgb(79, 70, 229)
                        };
                        let start_x = gx + tm.es as f32 * day_w;
                        let end_x = gx + tm.ef as f32 * day_w;

                        if task.milestone {
                            let cx = if task.duration_days == 0 {
                                start_x
                            } else {
                                (start_x + end_x) * 0.5
                            };
                            let r = 8.0f32;
                            let pts = vec![
                                egui::pos2(cx, bar_cy - r),
                                egui::pos2(cx + r, bar_cy),
                                egui::pos2(cx, bar_cy + r),
                                egui::pos2(cx - r, bar_cy),
                            ];
                            painter.add(egui::Shape::convex_polygon(
                                pts,
                                base_color,
                                egui::Stroke::new(1.2, text_col),
                            ));
                            anchors.insert(task.id, (cx - r, cx + r, bar_cy));
                        } else {
                            let bw = (end_x - start_x).max(12.0);
                            let bar_rect = egui::Rect::from_min_size(
                                egui::pos2(start_x, ry + 4.0),
                                egui::vec2(bw, 16.0),
                            );
                            painter.rect_filled(bar_rect, 4.0, base_color);
                            // Inner thinner progress strip so critical-path red remains visible!
                            let done_w = (bw * (task.progress_pct as f32 / 100.0)).max(0.0);
                            if done_w > 1.0 {
                                let inner = egui::Rect::from_min_size(
                                    egui::pos2(bar_rect.left() + 1.0, bar_rect.center().y - 3.0),
                                    egui::vec2((done_w - 2.0).max(1.0), 6.0),
                                );
                                painter.rect_filled(
                                    inner,
                                    2.5,
                                    egui::Color32::from_rgb(34, 197, 94),
                                );
                            }
                            anchors.insert(task.id, (bar_rect.left(), bar_rect.right(), bar_cy));
                        }

                        // Subtle row divider
                        painter.line_segment(
                            [row_rect.left_bottom(), row_rect.right_bottom()],
                            egui::Stroke::new(0.4, grid_col.linear_multiply(0.5)),
                        );

                        // Interactive click + hover tooltip
                        let tip = if tm.in_cycle {
                            format!(
                                "#{} {}\n⚠ CYCLE DETECTED — excluded from CPM totals",
                                task.id, task.name
                            )
                        } else {
                            format!(
                                "#{} {}\nES: D{}  EF: D{} ({})\nLS: D{}  LF: D{}\nSlack: {}d  Variance: {}\nCritical: {}",
                                task.id,
                                task.name,
                                tm.es,
                                tm.ef,
                                self.project.calendar_date_for_day(tm.ef),
                                tm.ls,
                                tm.lf,
                                tm.slack,
                                format_variance(var),
                                if tm.critical { "YES" } else { "No" }
                            )
                        };
                        let resp = ui
                            .interact(
                                row_rect,
                                ui.scope_id().with(("plan_row", task.id, ri)),
                                egui::Sense::click(),
                            )
                            .on_hover_text(tip);
                        if resp.clicked() {
                            clicked_task = Some(task.id);
                        }
                    }

                    // Second pass: orthogonal/stepped dependency arrows with arrowheads
                    for task in &self.project.tasks {
                        let Some(&(succ_left, _, succ_cy)) = anchors.get(&task.id) else {
                            continue;
                        };
                        let succ_crit = cpm.timings.get(&task.id).is_some_and(|t| t.critical);
                        for pred_id in task.effective_predecessors() {
                            let Some(&(_, pred_right, pred_cy)) = anchors.get(&pred_id) else {
                                continue;
                            };
                            let pred_crit = cpm.timings.get(&pred_id).is_some_and(|t| t.critical);
                            let arrow_col = if pred_crit && succ_crit {
                                egui::Color32::from_rgb(225, 29, 72)
                            } else {
                                weak_col
                            };
                            let stroke = egui::Stroke::new(1.3, arrow_col);
                            let jog_x = pred_right + 8.0;
                            if succ_left >= jog_x {
                                painter.line_segment(
                                    [
                                        egui::pos2(pred_right, pred_cy),
                                        egui::pos2(jog_x, pred_cy),
                                    ],
                                    stroke,
                                );
                                painter.line_segment(
                                    [egui::pos2(jog_x, pred_cy), egui::pos2(jog_x, succ_cy)],
                                    stroke,
                                );
                                painter.line_segment(
                                    [egui::pos2(jog_x, succ_cy), egui::pos2(succ_left, succ_cy)],
                                    stroke,
                                );
                            } else {
                                let mid_y = (pred_cy + succ_cy) * 0.5;
                                let back_x = succ_left - 8.0;
                                painter.line_segment(
                                    [
                                        egui::pos2(pred_right, pred_cy),
                                        egui::pos2(jog_x, pred_cy),
                                    ],
                                    stroke,
                                );
                                painter.line_segment(
                                    [egui::pos2(jog_x, pred_cy), egui::pos2(jog_x, mid_y)],
                                    stroke,
                                );
                                painter.line_segment(
                                    [egui::pos2(jog_x, mid_y), egui::pos2(back_x, mid_y)],
                                    stroke,
                                );
                                painter.line_segment(
                                    [egui::pos2(back_x, mid_y), egui::pos2(back_x, succ_cy)],
                                    stroke,
                                );
                                painter.line_segment(
                                    [egui::pos2(back_x, succ_cy), egui::pos2(succ_left, succ_cy)],
                                    stroke,
                                );
                            }
                            // Arrowhead pointing right into successor start
                            let tip = egui::pos2(succ_left, succ_cy);
                            painter.add(egui::Shape::convex_polygon(
                                vec![
                                    tip,
                                    egui::pos2(tip.x - 5.5, tip.y - 3.5),
                                    egui::pos2(tip.x - 5.5, tip.y + 3.5),
                                ],
                                arrow_col,
                                egui::Stroke::NONE,
                            ));
                        }
                    }

                    if let Some(id) = clicked_task {
                        self.selected_task_id = Some(id);
                    }
                });
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Plan — Offline Project & Gantt",
        [1240.0, 720.0],
        |cc| Box::new(PlanApp::new(cc)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpm_computes_exact_es_ef_ls_lf_and_slack() {
        let p = Project::sample();
        let cpm = p.compute_cpm();
        assert!(!cpm.has_warnings());
        assert_eq!(cpm.project_end, 14); // 3 + 6 + 4 + 1
        assert_eq!(cpm.timings[&1].es, 0);
        assert_eq!(cpm.timings[&1].ef, 3);
        assert!(cpm.timings[&1].critical);
        assert!(cpm.timings[&2].critical);
        assert!(!cpm.timings[&3].critical);
        assert_eq!(cpm.timings[&3].slack, 8);
        assert!(cpm.timings[&4].critical);
        assert!(cpm.timings[&5].critical);
    }

    #[test]
    fn cpm_detects_cycles_without_bogus_dates() {
        let p = Project {
            title: "Cyclic".into(),
            start_date: "2026-12-31".into(),
            skip_weekends: false,
            holidays_csv: String::new(),
            tasks: vec![
                ProjectTask {
                    id: 1,
                    name: "A".into(),
                    duration_days: 5,
                    depends_on: Some(2),
                    predecessors: vec![2],
                    assignee: "Alice".into(),
                    progress_pct: 0,
                    milestone: false,
                    wbs_level: 0,
                    baseline_end: None,
                },
                ProjectTask {
                    id: 2,
                    name: "B".into(),
                    duration_days: 3,
                    depends_on: Some(1),
                    predecessors: vec![1],
                    assignee: "Bob".into(),
                    progress_pct: 0,
                    milestone: false,
                    wbs_level: 0,
                    baseline_end: None,
                },
            ],
        };
        let cpm = p.compute_cpm();
        assert!(!cpm.cycle_warnings.is_empty());
        assert_eq!(cpm.project_end, 0);
        assert!(cpm.timings[&1].in_cycle);
        assert!(cpm.timings[&2].in_cycle);
        assert!(!cpm.timings[&1].critical);
    }

    #[test]
    fn cpm_warns_on_dangling_predecessor() {
        let p = Project {
            title: "Dangling".into(),
            start_date: "2026-12-31".into(),
            skip_weekends: false,
            holidays_csv: String::new(),
            tasks: vec![ProjectTask {
                id: 1,
                name: "Orphan".into(),
                duration_days: 4,
                depends_on: Some(99),
                predecessors: vec![99],
                assignee: "Dev".into(),
                progress_pct: 0,
                milestone: false,
                wbs_level: 0,
                baseline_end: None,
            }],
        };
        let cpm = p.compute_cpm();
        assert_eq!(cpm.dangling_warnings.len(), 1);
        assert!(cpm.dangling_warnings[0].contains("99"));
        assert_eq!(cpm.project_end, 4);
    }

    #[test]
    fn cpm_handles_multi_predecessor_diamond_dag() {
        let p = Project {
            title: "Diamond".into(),
            start_date: "2026-12-31".into(),
            skip_weekends: false,
            holidays_csv: String::new(),
            tasks: vec![
                ProjectTask {
                    id: 1,
                    name: "Start".into(),
                    duration_days: 2,
                    depends_on: None,
                    predecessors: vec![],
                    assignee: "A".into(),
                    progress_pct: 0,
                    milestone: false,
                    wbs_level: 0,
                    baseline_end: None,
                },
                ProjectTask {
                    id: 2,
                    name: "Long Branch".into(),
                    duration_days: 7,
                    depends_on: Some(1),
                    predecessors: vec![1],
                    assignee: "B".into(),
                    progress_pct: 0,
                    milestone: false,
                    wbs_level: 1,
                    baseline_end: None,
                },
                ProjectTask {
                    id: 3,
                    name: "Short Branch".into(),
                    duration_days: 3,
                    depends_on: Some(1),
                    predecessors: vec![1],
                    assignee: "C".into(),
                    progress_pct: 0,
                    milestone: false,
                    wbs_level: 1,
                    baseline_end: None,
                },
                ProjectTask {
                    id: 4,
                    name: "Join".into(),
                    duration_days: 1,
                    depends_on: Some(2),
                    predecessors: vec![2, 3],
                    assignee: "D".into(),
                    progress_pct: 0,
                    milestone: false,
                    wbs_level: 0,
                    baseline_end: None,
                },
            ],
        };
        let cpm = p.compute_cpm();
        assert!(!cpm.has_warnings());
        assert_eq!(cpm.project_end, 10);
        assert_eq!(cpm.timings[&4].es, 9);
        assert_eq!(cpm.timings[&3].slack, 4);
        assert!(cpm.timings[&1].critical);
        assert!(cpm.timings[&2].critical);
        assert!(cpm.timings[&4].critical);
    }

    #[test]
    fn working_day_calendar_skips_weekends_and_holidays() {
        // 2027-01-01 is a Friday
        let p = Project {
            title: "Cal".into(),
            start_date: "2027-01-01".into(),
            skip_weekends: true,
            holidays_csv: "3".into(), // Skip Mon 2027-01-04 (day offset 3 from Fri Jan 1)
            tasks: vec![],
        };
        assert_eq!(p.calendar_date_for_day(0), "2027-01-01");
        // Fri Jan 1 -> skip Sat Jan 2, Sun Jan 3, Holiday Mon Jan 4 -> Tue Jan 5
        assert_eq!(p.calendar_date_for_day(1), "2027-01-05");
    }

    #[test]
    fn baseline_variance_and_delete_cleans_refs() {
        let mut p = Project::sample();
        let cpm = p.compute_cpm();
        p.capture_baseline(&cpm);
        assert_eq!(p.tasks[1].baseline_end, Some(9));
        p.tasks[1].duration_days = 8;
        let cpm2 = p.compute_cpm();
        let var = cpm2.timings[&2].ef as i64 - p.tasks[1].baseline_end.unwrap() as i64;
        assert_eq!(var, 2);
        assert_eq!(format_variance(Some(var)), "+2d");
        assert_eq!(format_variance(Some(0)), "On track");

        assert!(p.delete_task(2));
        let t4 = p.tasks.iter().find(|t| t.id == 4).unwrap();
        assert!(t4.effective_predecessors().is_empty());
        assert!(!p.compute_cpm().has_warnings());
    }

    #[test]
    fn duplicate_ids_guarded_and_pdf_has_creator() {
        let mut p = Project::sample();
        let dup = p.tasks[0].clone();
        p.tasks.push(dup);
        let cpm = p.compute_cpm();
        assert_eq!(cpm.duplicate_id_warnings.len(), 1);
        let pdf_bytes = p.to_pdf(&cpm).to_bytes().unwrap();
        let text = String::from_utf8_lossy(&pdf_bytes);
        assert!(text.contains("/Creator (Vellum Plan)"));
    }
}
