//! Headless project scheduling & reporting operations for Vellum Plan:
//! - Kahn topological CPM scheduler supporting FS / SS / FF / SF dependencies with lag/lead days
//! - Resource pool, over-allocation warnings & slack-based leveling shift suggestions
//! - Cost tracking rollups (planned, actual, earned value, variance, CPI)
//! - Multiple baseline snapshots & schedule variance comparisons
//! - MS Project XML (MSPDI), formula-safe CSV, and iCalendar (`.ics`) exporters

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// Standard project dependency link types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepType {
    /// Finish-to-Start: successor starts after predecessor finishes.
    FS,
    /// Start-to-Start: successor starts after predecessor starts.
    SS,
    /// Finish-to-Finish: successor finishes after predecessor finishes.
    FF,
    /// Start-to-Finish: successor finishes after predecessor starts.
    SF,
}

impl DepType {
    pub fn label(self) -> &'static str {
        match self {
            Self::FS => "FS",
            Self::SS => "SS",
            Self::FF => "FF",
            Self::SF => "SF",
        }
    }

    /// MS Project MSPDI numeric dependency type code.
    pub fn msp_code(self) -> u8 {
        match self {
            Self::FF => 0,
            Self::FS => 1,
            Self::SF => 2,
            Self::SS => 3,
        }
    }
}

/// Directed scheduling dependency with optional lag (positive) or lead (negative) in days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dependency {
    pub from: u64,
    pub to: u64,
    pub dep_type: DepType,
    pub lag_days: i64,
}

/// Minimal task descriptor consumed by the extended CPM scheduler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedTaskInput {
    pub id: u64,
    pub name: String,
    pub duration_days: u64,
}

/// Computed CPM timing for a single task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduledTask {
    pub id: u64,
    pub es: i64,
    pub ef: i64,
    pub ls: i64,
    pub lf: i64,
    pub float_days: i64,
    pub critical: bool,
    pub in_cycle: bool,
}

/// Output of `schedule_tasks_with_deps`.
#[derive(Debug, Clone, Default)]
pub struct ScheduleReport {
    pub tasks: HashMap<u64, ScheduledTask>,
    pub topo_order: Vec<u64>,
    pub project_end: i64,
    pub cycle_warnings: Vec<String>,
    pub dangling_warnings: Vec<String>,
}

/// Runs Kahn's topological sort and forward/backward CPM passes supporting
/// FS, SS, FF, and SF links with positive lag or negative lead days.
pub fn schedule_tasks_with_deps(tasks: &[SchedTaskInput], deps: &[Dependency]) -> ScheduleReport {
    let mut report = ScheduleReport::default();
    let mut by_id: HashMap<u64, &SchedTaskInput> = HashMap::new();
    let mut ordered_ids = Vec::with_capacity(tasks.len());
    for t in tasks {
        if by_id.insert(t.id, t).is_none() {
            ordered_ids.push(t.id);
        }
    }

    let mut preds: HashMap<u64, Vec<Dependency>> = HashMap::new();
    let mut succs: HashMap<u64, Vec<Dependency>> = HashMap::new();
    let mut indeg: HashMap<u64, usize> = ordered_ids.iter().map(|&id| (id, 0)).collect();
    let mut self_cycle: HashSet<u64> = HashSet::new();

    for &dep in deps {
        let has_from = by_id.contains_key(&dep.from);
        let has_to = by_id.contains_key(&dep.to);
        if !has_from || !has_to {
            report.dangling_warnings.push(format!(
                "Dependency #{} -> #{} ({}) references a missing task.",
                dep.from,
                dep.to,
                dep.dep_type.label()
            ));
            continue;
        }
        if dep.from == dep.to {
            self_cycle.insert(dep.from);
            report.cycle_warnings.push(format!(
                "Self-dependency cycle on task #{} ({}).",
                dep.from,
                dep.dep_type.label()
            ));
            continue;
        }
        preds.entry(dep.to).or_default().push(dep);
        succs.entry(dep.from).or_default().push(dep);
        *indeg.entry(dep.to).or_insert(0) += 1;
    }

    let mut queue = VecDeque::new();
    for &id in &ordered_ids {
        if indeg[&id] == 0 && !self_cycle.contains(&id) {
            queue.push_back(id);
        }
    }

    while let Some(u) = queue.pop_front() {
        report.topo_order.push(u);
        if let Some(out_edges) = succs.get(&u) {
            for edge in out_edges {
                if self_cycle.contains(&edge.to) {
                    continue;
                }
                if let Some(d) = indeg.get_mut(&edge.to) {
                    *d = d.saturating_sub(1);
                    if *d == 0 {
                        queue.push_back(edge.to);
                    }
                }
            }
        }
    }

    let scheduled: HashSet<u64> = report.topo_order.iter().copied().collect();
    let cyclic: Vec<u64> = ordered_ids
        .iter()
        .copied()
        .filter(|id| !scheduled.contains(id) && !self_cycle.contains(id))
        .collect();
    if !cyclic.is_empty() {
        let names: Vec<String> = cyclic
            .iter()
            .map(|id| format!("#{id} ({})", by_id[id].name))
            .collect();
        report.cycle_warnings.push(format!(
            "Dependency cycle detected involving: {}.",
            names.join(", ")
        ));
    }

    // Forward pass (clamped at day 0 so leads cannot push tasks before project start).
    let mut es: HashMap<u64, i64> = HashMap::new();
    let mut ef: HashMap<u64, i64> = HashMap::new();
    for &id in &report.topo_order {
        let dur = by_id[&id].duration_days as i64;
        let mut start = 0i64;
        if let Some(in_edges) = preds.get(&id) {
            for edge in in_edges {
                let p_es = es[&edge.from];
                let p_ef = ef[&edge.from];
                let req_es = match edge.dep_type {
                    DepType::FS => p_ef + edge.lag_days,
                    DepType::SS => p_es + edge.lag_days,
                    DepType::FF => p_ef + edge.lag_days - dur,
                    DepType::SF => p_es + edge.lag_days - dur,
                };
                if req_es > start {
                    start = req_es;
                }
            }
        }
        es.insert(id, start);
        ef.insert(id, start + dur);
    }

    let project_end = ef.values().copied().max().unwrap_or(0);
    report.project_end = project_end;

    // Backward pass
    let mut ls: HashMap<u64, i64> = HashMap::new();
    let mut lf: HashMap<u64, i64> = HashMap::new();
    for &id in report.topo_order.iter().rev() {
        let dur = by_id[&id].duration_days as i64;
        let mut finish = project_end;
        if let Some(out_edges) = succs.get(&id) {
            for edge in out_edges {
                if !scheduled.contains(&edge.to) {
                    continue;
                }
                let s_ls = ls[&edge.to];
                let s_lf = lf[&edge.to];
                let max_lf = match edge.dep_type {
                    DepType::FS => s_ls - edge.lag_days,
                    DepType::SS => s_ls - edge.lag_days + dur,
                    DepType::FF => s_lf - edge.lag_days,
                    DepType::SF => s_lf - edge.lag_days + dur,
                };
                if max_lf < finish {
                    finish = max_lf;
                }
            }
        }
        lf.insert(id, finish);
        ls.insert(id, finish - dur);
    }

    for &id in &ordered_ids {
        if scheduled.contains(&id) {
            let s = es[&id];
            let f = ef[&id];
            let l_s = ls[&id];
            let l_f = lf[&id];
            let float_days = l_s - s;
            report.tasks.insert(
                id,
                ScheduledTask {
                    id,
                    es: s,
                    ef: f,
                    ls: l_s,
                    lf: l_f,
                    float_days,
                    critical: float_days <= 0,
                    in_cycle: false,
                },
            );
        } else {
            report.tasks.insert(
                id,
                ScheduledTask {
                    id,
                    es: 0,
                    ef: 0,
                    ls: 0,
                    lf: 0,
                    float_days: 0,
                    critical: false,
                    in_cycle: true,
                },
            );
        }
    }

    report
}

/// Resource pool member with maximum daily allocation capacity (usually 100%).
#[derive(Debug, Clone, PartialEq)]
pub struct Resource {
    pub id: u64,
    pub name: String,
    pub max_capacity_pct: u32,
    pub hourly_rate: f64,
}

/// Allocation of a resource to a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceAssignment {
    pub task_id: u64,
    pub resource_id: u64,
    pub allocation_pct: u32,
}

/// Daily over-allocation conflict detected for a resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverallocationWarning {
    pub resource_id: u64,
    pub resource_name: String,
    pub day: i64,
    pub total_pct: u32,
    pub max_pct: u32,
    pub task_ids: Vec<u64>,
}

/// Suggested delay to resolve a resource over-allocation without moving critical tasks first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelingHint {
    pub task_id: u64,
    pub resource_id: u64,
    pub shift_days: i64,
    pub reason: String,
}

/// Scans every scheduled working day `[es, ef)` for resources exceeding `max_capacity_pct`.
pub fn detect_overallocation(
    resources: &[Resource],
    assignments: &[ResourceAssignment],
    schedule: &ScheduleReport,
) -> Vec<OverallocationWarning> {
    let mut warnings = Vec::new();
    for res in resources {
        let mut by_day: BTreeMap<i64, (u32, Vec<u64>)> = BTreeMap::new();
        for a in assignments.iter().filter(|a| a.resource_id == res.id) {
            let Some(tm) = schedule.tasks.get(&a.task_id) else {
                continue;
            };
            if tm.in_cycle || tm.ef <= tm.es {
                continue;
            }
            for day in tm.es..tm.ef {
                let entry = by_day.entry(day).or_insert((0, Vec::new()));
                entry.0 = entry.0.saturating_add(a.allocation_pct);
                if !entry.1.contains(&a.task_id) {
                    entry.1.push(a.task_id);
                }
            }
        }
        for (day, (total_pct, mut task_ids)) in by_day {
            if total_pct > res.max_capacity_pct {
                task_ids.sort_unstable();
                warnings.push(OverallocationWarning {
                    resource_id: res.id,
                    resource_name: res.name.clone(),
                    day,
                    total_pct,
                    max_pct: res.max_capacity_pct,
                    task_ids,
                });
            }
        }
    }
    warnings
}

/// Produces greedy leveling shift suggestions by delaying the highest-float overlapping task
/// until after the earliest conflicting task completes.
pub fn suggest_leveling_shifts(
    resources: &[Resource],
    assignments: &[ResourceAssignment],
    schedule: &ScheduleReport,
) -> Vec<LevelingHint> {
    let mut hints = Vec::new();
    let mut seen_tasks = HashSet::new();
    for w in detect_overallocation(resources, assignments, schedule) {
        if w.task_ids.len() < 2 {
            continue;
        }
        let mut ranked: Vec<ScheduledTask> = w
            .task_ids
            .iter()
            .filter_map(|id| schedule.tasks.get(id).copied())
            .collect();
        // Sort so the task with the largest float (least critical) is shifted first.
        ranked.sort_by(|a, b| {
            b.float_days
                .cmp(&a.float_days)
                .then_with(|| b.id.cmp(&a.id))
        });
        let candidate = ranked[0];
        let anchor = ranked.iter().skip(1).copied().min_by_key(|t| t.ef);
        if let Some(anchor_task) = anchor
            && seen_tasks.insert((candidate.id, w.resource_id))
        {
            let shift = (anchor_task.ef - candidate.es).max(1);
            hints.push(LevelingHint {
                task_id: candidate.id,
                resource_id: w.resource_id,
                shift_days: shift,
                reason: format!(
                    "Resource '{}' over-allocated at {}% (max {}%) on day {}; shift task #{} past task #{}.",
                    w.resource_name, w.total_pct, w.max_pct, w.day, candidate.id, anchor_task.id
                ),
            });
        }
    }
    hints
}

/// Per-task budget and actual cost tracking record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TaskCost {
    pub task_id: u64,
    pub planned: f64,
    pub actual: f64,
    pub progress_pct: u8,
}

/// Rolled-up Earned Value Management (EVM) cost summary.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CostSummary {
    pub total_planned: f64,
    pub total_actual: f64,
    pub earned_value: f64,
    /// `earned_value - total_actual` (negative = over budget).
    pub cost_variance: f64,
    /// Cost Performance Index (`earned_value / total_actual`), `None` when `total_actual == 0`.
    pub cpi: Option<f64>,
}

/// Summarizes planned, actual, earned value, cost variance, and CPI across tasks.
pub fn summarize_project_cost(costs: &[TaskCost]) -> CostSummary {
    let mut total_planned = 0.0;
    let mut total_actual = 0.0;
    let mut earned_value = 0.0;
    for c in costs {
        let pct = f64::from(c.progress_pct.min(100)) / 100.0;
        total_planned += c.planned;
        total_actual += c.actual;
        earned_value += c.planned * pct;
    }
    let cost_variance = earned_value - total_actual;
    let cpi = if total_actual.abs() > 1e-9 {
        Some(earned_value / total_actual)
    } else {
        None
    };
    CostSummary {
        total_planned,
        total_actual,
        earned_value,
        cost_variance,
        cpi,
    }
}

/// Named baseline snapshot storing each task's expected finish day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineSnapshot {
    pub label: String,
    pub captured_at: String,
    pub task_ends: HashMap<u64, i64>,
}

/// Per-task schedule variance row comparing current finish against a baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaselineVarianceRow {
    pub task_id: u64,
    pub baseline_end: i64,
    pub current_end: i64,
    /// `current_end - baseline_end` (positive = slipped/late, negative = ahead).
    pub variance_days: i64,
}

/// Aggregate variance report against a specific baseline snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineVarianceSummary {
    pub label: String,
    pub rows: Vec<BaselineVarianceRow>,
    pub delayed_count: usize,
    pub ahead_count: usize,
    pub on_track_count: usize,
    pub max_slip_days: i64,
}

pub fn capture_baseline_snapshot(
    label: &str,
    captured_at: &str,
    schedule: &ScheduleReport,
) -> BaselineSnapshot {
    let task_ends = schedule
        .tasks
        .iter()
        .filter(|(_, tm)| !tm.in_cycle)
        .map(|(&id, tm)| (id, tm.ef))
        .collect();
    BaselineSnapshot {
        label: label.into(),
        captured_at: captured_at.into(),
        task_ends,
    }
}

pub fn compute_baseline_variance(
    baseline: &BaselineSnapshot,
    current: &ScheduleReport,
) -> BaselineVarianceSummary {
    let mut rows = Vec::new();
    let mut delayed_count = 0usize;
    let mut ahead_count = 0usize;
    let mut on_track_count = 0usize;
    let mut max_slip_days = 0i64;

    let mut ids: Vec<u64> = baseline.task_ends.keys().copied().collect();
    ids.sort_unstable();
    for id in ids {
        let baseline_end = baseline.task_ends[&id];
        let Some(tm) = current.tasks.get(&id) else {
            continue;
        };
        if tm.in_cycle {
            continue;
        }
        let variance_days = tm.ef - baseline_end;
        if variance_days > 0 {
            delayed_count += 1;
            max_slip_days = max_slip_days.max(variance_days);
        } else if variance_days < 0 {
            ahead_count += 1;
        } else {
            on_track_count += 1;
        }
        rows.push(BaselineVarianceRow {
            task_id: id,
            baseline_end,
            current_end: tm.ef,
            variance_days,
        });
    }

    BaselineVarianceSummary {
        label: baseline.label.clone(),
        rows,
        delayed_count,
        ahead_count,
        on_track_count,
        max_slip_days,
    }
}

/// Escapes text safely for XML element bodies and quoted attributes.
pub fn xml_escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Escapes a CSV field and neutralizes spreadsheet formula injection (`=`, `+`, `-`, `@`).
pub fn csv_escape_safe(s: &str) -> String {
    let neutralized = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{s}")
    } else {
        s.to_string()
    };
    if neutralized.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", neutralized.replace('"', "\"\""))
    } else {
        neutralized
    }
}

/// Escapes text values per RFC 5545 (iCalendar).
pub fn ical_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            _ => out.push(ch),
        }
    }
    out
}

/// Task view passed to MSPDI XML, CSV, and iCalendar exporters.
#[derive(Debug, Clone, Copy)]
pub struct ExportTask<'a> {
    pub id: u64,
    pub name: &'a str,
    pub start_ymd: &'a str,
    pub end_ymd: &'a str,
    pub duration_days: u64,
    pub progress_pct: u8,
    pub milestone: bool,
    pub assignee: &'a str,
}

/// Exports project tasks and typed dependencies as MS Project Data Interchange (MSPDI) XML.
pub fn export_plan_msp_xml(title: &str, tasks: &[ExportTask<'_>], deps: &[Dependency]) -> String {
    let mut preds_by_task: HashMap<u64, Vec<Dependency>> = HashMap::new();
    for &d in deps {
        preds_by_task.entry(d.to).or_default().push(d);
    }

    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<Project xmlns=\"http://schemas.microsoft.com/project\">\n");
    xml.push_str(&format!("  <Name>{}</Name>\n", xml_escape_text(title)));
    xml.push_str("  <Tasks>\n");
    for t in tasks {
        let hours = t.duration_days.saturating_mul(8);
        xml.push_str("    <Task>\n");
        xml.push_str(&format!("      <UID>{}</UID>\n", t.id));
        xml.push_str(&format!("      <ID>{}</ID>\n", t.id));
        xml.push_str(&format!("      <Name>{}</Name>\n", xml_escape_text(t.name)));
        xml.push_str(&format!(
            "      <Start>{}T08:00:00</Start>\n",
            xml_escape_text(t.start_ymd)
        ));
        xml.push_str(&format!(
            "      <Finish>{}T17:00:00</Finish>\n",
            xml_escape_text(t.end_ymd)
        ));
        xml.push_str(&format!("      <Duration>PT{hours}H0M0S</Duration>\n"));
        xml.push_str(&format!(
            "      <PercentComplete>{}</PercentComplete>\n",
            t.progress_pct.min(100)
        ));
        xml.push_str(&format!(
            "      <Milestone>{}</Milestone>\n",
            u8::from(t.milestone)
        ));
        if !t.assignee.trim().is_empty() {
            xml.push_str(&format!(
                "      <Notes>{}</Notes>\n",
                xml_escape_text(t.assignee)
            ));
        }
        if let Some(links) = preds_by_task.get(&t.id) {
            for link in links {
                xml.push_str("      <PredecessorLink>\n");
                xml.push_str(&format!(
                    "        <PredecessorUID>{}</PredecessorUID>\n",
                    link.from
                ));
                xml.push_str(&format!(
                    "        <Type>{}</Type>\n",
                    link.dep_type.msp_code()
                ));
                xml.push_str(&format!(
                    "        <LinkLag>{}</LinkLag>\n",
                    link.lag_days.saturating_mul(4800)
                ));
                xml.push_str("      </PredecessorLink>\n");
            }
        }
        xml.push_str("    </Task>\n");
    }
    xml.push_str("  </Tasks>\n");
    xml.push_str("</Project>\n");
    xml
}

/// Exports project tasks as formula-safe RFC 4180 CSV.
pub fn export_plan_csv(tasks: &[ExportTask<'_>]) -> String {
    let mut csv = String::from("ID,Name,Start,End,DurationDays,ProgressPct,Milestone,Assignee\n");
    for t in tasks {
        csv.push_str(&format!(
            "{},{},{},{},{},{},{},{}\n",
            t.id,
            csv_escape_safe(t.name),
            csv_escape_safe(t.start_ymd),
            csv_escape_safe(t.end_ymd),
            t.duration_days,
            t.progress_pct.min(100),
            if t.milestone { "true" } else { "false" },
            csv_escape_safe(t.assignee),
        ));
    }
    csv
}

fn compact_ymd(ymd: &str) -> String {
    ymd.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Exports project tasks as an RFC 5545 iCalendar (`.ics`) feed.
pub fn export_plan_ical(calendar_name: &str, tasks: &[ExportTask<'_>]) -> String {
    let mut ics = String::new();
    ics.push_str("BEGIN:VCALENDAR\r\n");
    ics.push_str("VERSION:2.0\r\n");
    ics.push_str("PRODID:-//Vellum Office//Vellum Plan//EN\r\n");
    ics.push_str(&format!("X-WR-CALNAME:{}\r\n", ical_escape(calendar_name)));
    for t in tasks {
        ics.push_str("BEGIN:VEVENT\r\n");
        ics.push_str(&format!("UID:vellum-plan-task-{}@local\r\n", t.id));
        ics.push_str(&format!(
            "DTSTART;VALUE=DATE:{}\r\n",
            compact_ymd(t.start_ymd)
        ));
        ics.push_str(&format!("DTEND;VALUE=DATE:{}\r\n", compact_ymd(t.end_ymd)));
        let summary = if t.milestone {
            format!("Milestone: {}", t.name)
        } else {
            t.name.to_string()
        };
        ics.push_str(&format!("SUMMARY:{}\r\n", ical_escape(&summary)));
        let desc = format!(
            "Assignee: {} | Progress: {}% | Duration: {}d",
            t.assignee,
            t.progress_pct.min(100),
            t.duration_days
        );
        ics.push_str(&format!("DESCRIPTION:{}\r\n", ical_escape(&desc)));
        ics.push_str("END:VEVENT\r\n");
    }
    ics.push_str("END:VCALENDAR\r\n");
    ics
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: u64, name: &str, dur: u64) -> SchedTaskInput {
        SchedTaskInput {
            id,
            name: name.into(),
            duration_days: dur,
        }
    }

    #[test]
    fn cpm_fs_with_lag_and_negative_lead() {
        let tasks = vec![task(1, "Design", 5), task(2, "Build", 4), task(3, "QA", 3)];
        let deps = vec![
            Dependency {
                from: 1,
                to: 2,
                dep_type: DepType::FS,
                lag_days: 2, // 2-day lag after Design
            },
            Dependency {
                from: 2,
                to: 3,
                dep_type: DepType::FS,
                lag_days: -1, // 1-day lead overlap with Build
            },
        ];
        let rep = schedule_tasks_with_deps(&tasks, &deps);
        assert!(rep.cycle_warnings.is_empty());
        assert!(rep.dangling_warnings.is_empty());
        assert_eq!(rep.tasks[&1].es, 0);
        assert_eq!(rep.tasks[&1].ef, 5);
        assert_eq!(rep.tasks[&2].es, 7);
        assert_eq!(rep.tasks[&2].ef, 11);
        assert_eq!(rep.tasks[&3].es, 10);
        assert_eq!(rep.tasks[&3].ef, 13);
        assert_eq!(rep.project_end, 13);
        assert!(rep.tasks[&1].critical && rep.tasks[&2].critical && rep.tasks[&3].critical);
    }

    #[test]
    fn cpm_ss_ff_and_sf_dependency_types() {
        let tasks = vec![
            task(1, "Draft", 6),
            task(2, "Review", 3),
            task(3, "Publish", 2),
            task(4, "Standby", 4),
        ];
        let deps = vec![
            // Review starts 2 days after Draft starts -> ES=2, EF=5
            Dependency {
                from: 1,
                to: 2,
                dep_type: DepType::SS,
                lag_days: 2,
            },
            // Publish finishes 1 day after Draft finishes (EF=6+1=7 -> ES=5)
            Dependency {
                from: 1,
                to: 3,
                dep_type: DepType::FF,
                lag_days: 1,
            },
            // Standby finishes at least 5 days after Draft starts (EF>=5 -> ES=1)
            Dependency {
                from: 1,
                to: 4,
                dep_type: DepType::SF,
                lag_days: 5,
            },
        ];
        let rep = schedule_tasks_with_deps(&tasks, &deps);
        assert_eq!(rep.tasks[&2].es, 2);
        assert_eq!(rep.tasks[&2].ef, 5);
        assert_eq!(rep.tasks[&3].es, 5);
        assert_eq!(rep.tasks[&3].ef, 7);
        assert_eq!(rep.tasks[&4].es, 1);
        assert_eq!(rep.tasks[&4].ef, 5);
        assert_eq!(rep.project_end, 7);
        assert!(rep.tasks[&3].critical);
    }

    #[test]
    fn cpm_detects_cycles_self_loops_and_dangling_refs() {
        let tasks = vec![
            task(1, "A", 2),
            task(2, "B", 3),
            task(3, "Self", 1),
            task(4, "Valid", 4),
        ];
        let deps = vec![
            Dependency {
                from: 1,
                to: 2,
                dep_type: DepType::FS,
                lag_days: 0,
            },
            Dependency {
                from: 2,
                to: 1,
                dep_type: DepType::FS,
                lag_days: 0,
            },
            Dependency {
                from: 3,
                to: 3,
                dep_type: DepType::FS,
                lag_days: 0,
            },
            Dependency {
                from: 99,
                to: 4,
                dep_type: DepType::FS,
                lag_days: 0,
            },
        ];
        let rep = schedule_tasks_with_deps(&tasks, &deps);
        assert!(rep.tasks[&1].in_cycle);
        assert!(rep.tasks[&2].in_cycle);
        assert!(rep.tasks[&3].in_cycle);
        assert!(!rep.tasks[&4].in_cycle);
        assert_eq!(rep.dangling_warnings.len(), 1);
        assert!(rep.cycle_warnings.len() >= 2);
        assert_eq!(rep.project_end, 4);
    }

    #[test]
    fn resource_overallocation_and_leveling_hints() {
        let tasks = vec![task(1, "Critical", 6), task(2, "SideTask", 2)];
        let schedule = schedule_tasks_with_deps(&tasks, &[]);
        let resources = vec![Resource {
            id: 1,
            name: "Alice".into(),
            max_capacity_pct: 100,
            hourly_rate: 120.0,
        }];
        let assignments = vec![
            ResourceAssignment {
                task_id: 1,
                resource_id: 1,
                allocation_pct: 75,
            },
            ResourceAssignment {
                task_id: 2,
                resource_id: 1,
                allocation_pct: 50,
            },
        ];
        let warnings = detect_overallocation(&resources, &assignments, &schedule);
        // Overlapping days 0 and 1 are at 125%
        assert_eq!(warnings.len(), 2);
        assert_eq!(warnings[0].day, 0);
        assert_eq!(warnings[0].total_pct, 125);

        let hints = suggest_leveling_shifts(&resources, &assignments, &schedule);
        assert_eq!(hints.len(), 1);
        // Task 2 has float=4 > task 1 float=0, so task 2 should be shifted past task 1.
        assert_eq!(hints[0].task_id, 2);
        assert_eq!(hints[0].shift_days, 6);
    }

    #[test]
    fn cost_tracking_planned_actual_earned_value_and_cpi() {
        let costs = vec![
            TaskCost {
                task_id: 1,
                planned: 1000.0,
                actual: 1200.0,
                progress_pct: 100,
            },
            TaskCost {
                task_id: 2,
                planned: 2000.0,
                actual: 800.0,
                progress_pct: 50,
            },
        ];
        let s = summarize_project_cost(&costs);
        assert!((s.total_planned - 3000.0).abs() < 1e-6);
        assert!((s.total_actual - 2000.0).abs() < 1e-6);
        assert!((s.earned_value - 2000.0).abs() < 1e-6);
        assert!((s.cost_variance - 0.0).abs() < 1e-6);
        assert!((s.cpi.unwrap() - 1.0).abs() < 1e-6);

        let zero_actual = summarize_project_cost(&[TaskCost {
            task_id: 3,
            planned: 500.0,
            actual: 0.0,
            progress_pct: 0,
        }]);
        assert!(zero_actual.cpi.is_none());
    }

    #[test]
    fn multiple_baselines_compute_independent_variance() {
        let tasks_v1 = vec![task(1, "Alpha", 4), task(2, "Beta", 3)];
        let deps = vec![Dependency {
            from: 1,
            to: 2,
            dep_type: DepType::FS,
            lag_days: 0,
        }];
        let sched_v1 = schedule_tasks_with_deps(&tasks_v1, &deps);
        let b1 = capture_baseline_snapshot("Baseline 1", "2026-12-01", &sched_v1);

        let tasks_v2 = vec![task(1, "Alpha", 6), task(2, "Beta", 3)];
        let sched_v2 = schedule_tasks_with_deps(&tasks_v2, &deps);
        let b2 = capture_baseline_snapshot("Baseline 2", "2026-12-10", &sched_v2);

        let tasks_v3 = vec![task(1, "Alpha", 5), task(2, "Beta", 3)];
        let sched_v3 = schedule_tasks_with_deps(&tasks_v3, &deps);

        let v1_rep = compute_baseline_variance(&b1, &sched_v3);
        assert_eq!(v1_rep.label, "Baseline 1");
        assert_eq!(v1_rep.delayed_count, 2);
        assert_eq!(v1_rep.max_slip_days, 1);

        let v2_rep = compute_baseline_variance(&b2, &sched_v3);
        assert_eq!(v2_rep.label, "Baseline 2");
        assert_eq!(v2_rep.ahead_count, 2);
        assert_eq!(v2_rep.delayed_count, 0);
    }

    #[test]
    fn msp_xml_export_escapes_and_encodes_typed_links() {
        let tasks = vec![
            ExportTask {
                id: 1,
                name: "Scope & <Spec>",
                start_ymd: "2027-01-04",
                end_ymd: "2027-01-06",
                duration_days: 2,
                progress_pct: 100,
                milestone: false,
                assignee: "Alice \"A\"",
            },
            ExportTask {
                id: 2,
                name: "Ship",
                start_ymd: "2027-01-07",
                end_ymd: "2027-01-07",
                duration_days: 0,
                progress_pct: 0,
                milestone: true,
                assignee: "Team",
            },
        ];
        let deps = vec![Dependency {
            from: 1,
            to: 2,
            dep_type: DepType::SS,
            lag_days: 1,
        }];
        let xml = export_plan_msp_xml("Plan <2027>", &tasks, &deps);
        assert!(xml.contains("<Name>Plan &lt;2027&gt;</Name>"));
        assert!(xml.contains("Scope &amp; &lt;Spec&gt;"));
        assert!(xml.contains("<Milestone>1</Milestone>"));
        assert!(xml.contains("<Type>3</Type>")); // SS = 3
        assert!(xml.contains("<LinkLag>4800</LinkLag>"));
    }

    #[test]
    fn csv_export_neutralizes_formula_injection() {
        let tasks = vec![ExportTask {
            id: 1,
            name: "=CMD('calc'), \"bad\"",
            start_ymd: "2027-01-04",
            end_ymd: "2027-01-05",
            duration_days: 1,
            progress_pct: 50,
            milestone: false,
            assignee: "+Bob",
        }];
        let csv = export_plan_csv(&tasks);
        assert!(csv.starts_with("ID,Name,Start,End,DurationDays,ProgressPct,Milestone,Assignee\n"));
        assert!(csv.contains("\"'=CMD('calc'), \"\"bad\"\"\""));
        assert!(csv.contains("'+Bob"));
    }

    #[test]
    fn ical_export_escapes_and_uses_crlf() {
        let tasks = vec![ExportTask {
            id: 7,
            name: "Launch; Phase, 1",
            start_ymd: "2027-02-01",
            end_ymd: "2027-02-02",
            duration_days: 1,
            progress_pct: 100,
            milestone: true,
            assignee: "Ops",
        }];
        let ics = export_plan_ical("My; Plan", &tasks);
        assert!(ics.contains("BEGIN:VCALENDAR\r\n"));
        assert!(ics.contains("X-WR-CALNAME:My\\; Plan\r\n"));
        assert!(ics.contains("DTSTART;VALUE=DATE:20270201\r\n"));
        assert!(ics.contains("SUMMARY:Milestone: Launch\\; Phase\\, 1\r\n"));
        assert!(ics.ends_with("END:VCALENDAR\r\n"));
    }

    #[test]
    fn large_schedule_500_tasks_cpm_stress_test() {
        let mut tasks = Vec::with_capacity(500);
        let mut deps = Vec::with_capacity(499);
        for i in 1..=500u64 {
            tasks.push(task(i, &format!("Task {i}"), 1));
            if i > 1 {
                deps.push(Dependency {
                    from: i - 1,
                    to: i,
                    dep_type: DepType::FS,
                    lag_days: 0,
                });
            }
        }
        let rep = schedule_tasks_with_deps(&tasks, &deps);
        assert_eq!(rep.topo_order.len(), 500);
        assert!(rep.cycle_warnings.is_empty());
        assert!(rep.dangling_warnings.is_empty());
        assert_eq!(rep.project_end, 500);
        assert_eq!(rep.tasks[&500].es, 499);
        assert!(rep.tasks[&250].critical);
    }
}
