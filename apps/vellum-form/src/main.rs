//! Vellum Form — Offline Form Builder with rich question types, conditional
//! branching, domain validation, templates, response management, dynamic
//! Bar/Pie/HBar analytics, formula-safe CSV export, PDF summary report export,
//! undo/redo, Command Palette, and Vellum interop publishing.

mod form_ops;

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use vellum_core::{
    ChartKind, ChartSpec, ColorRgba, HistoryStack, SuitePreferences,
    interchange::{InterchangeEnvelope, TablePayload, VellumPayload},
    now_iso,
};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_chart, draw_command_palette, draw_status_bar,
    pick_open_file, pick_save_file, run_vellum_app,
};

fn now_timestamp() -> String {
    let iso = now_iso();
    if iso.len() >= 19 {
        format!("{} {}", &iso[..10], &iso[11..19])
    } else {
        iso
    }
}

fn is_valid_email(s: &str) -> bool {
    if s.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    let Some((host, tld)) = domain.rsplit_once('.') else {
        return false;
    };
    !host.is_empty() && !tld.is_empty() && !host.starts_with('.') && !host.ends_with('.')
}

fn is_valid_date_ymd(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let Ok(y) = s[0..4].parse::<i32>() else {
        return false;
    };
    let Ok(m) = s[5..7].parse::<u32>() else {
        return false;
    };
    let Ok(d) = s[8..10].parse::<u32>() else {
        return false;
    };
    if !(1..=12).contains(&m) || d == 0 {
        return false;
    }
    let max_d = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    d <= max_d
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum QKind {
    ShortText,
    Paragraph,
    Number,
    Email,
    Date,
    Rating1to5,
    MultipleChoice,
    YesNo,
}

impl QKind {
    const ALL: [Self; 8] = [
        Self::ShortText,
        Self::Paragraph,
        Self::Number,
        Self::Email,
        Self::Date,
        Self::Rating1to5,
        Self::MultipleChoice,
        Self::YesNo,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::ShortText => "Short Text",
            Self::Paragraph => "Paragraph",
            Self::Number => "Number",
            Self::Email => "Email",
            Self::Date => "Date (YYYY-MM-DD)",
            Self::Rating1to5 => "Rating 1-5",
            Self::MultipleChoice => "Multiple Choice",
            Self::YesNo => "Yes / No",
        }
    }

    fn default_options(self) -> Vec<String> {
        match self {
            Self::Rating1to5 => vec!["1".into(), "2".into(), "3".into(), "4".into(), "5".into()],
            Self::YesNo => vec!["Yes".into(), "No".into()],
            Self::MultipleChoice => vec!["Option A".into(), "Option B".into()],
            _ => vec![],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Question {
    prompt: String,
    kind: QKind,
    required: bool,
    options: Vec<String>,
    #[serde(default)]
    min_value: Option<f64>,
    #[serde(default)]
    max_value: Option<f64>,
    #[serde(default)]
    max_len: Option<usize>,
    #[serde(default)]
    must_contain: Option<String>,
    #[serde(default)]
    starts_with: Option<String>,
    #[serde(default)]
    show_if_question: Option<usize>,
    #[serde(default)]
    show_if_equals: String,
}

impl Question {
    fn simple(
        prompt: impl Into<String>,
        kind: QKind,
        required: bool,
        options: Vec<String>,
    ) -> Self {
        Self {
            prompt: prompt.into(),
            kind,
            required,
            options,
            min_value: None,
            max_value: None,
            max_len: None,
            must_contain: None,
            starts_with: None,
            show_if_question: None,
            show_if_equals: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct QuestionStats {
    counts: BTreeMap<String, f64>,
    answered: usize,
    total: usize,
    completion_pct: f64,
    numeric_min: Option<f64>,
    numeric_max: Option<f64>,
    numeric_avg: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FormProject {
    title: String,
    questions: Vec<Question>,
    responses: Vec<Vec<String>>,
    #[serde(default)]
    response_timestamps: Vec<String>,
}

impl FormProject {
    fn sample() -> Self {
        Self {
            title: "Offline Feedback Survey".into(),
            questions: vec![
                Question::simple("Name", QKind::ShortText, true, vec![]),
                Question::simple(
                    "How fast does Vellum feel?",
                    QKind::Rating1to5,
                    true,
                    QKind::Rating1to5.default_options(),
                ),
                Question::simple(
                    "Favorite app?",
                    QKind::MultipleChoice,
                    false,
                    vec!["Write".into(), "Grid".into(), "Deck".into(), "Base".into()],
                ),
            ],
            responses: vec![
                vec!["Asha".into(), "5".into(), "Grid".into()],
                vec!["Marcus".into(), "4".into(), "Write".into()],
                vec!["Devon".into(), "5".into(), "Grid".into()],
            ],
            response_timestamps: vec![
                "2026-12-28 09:15:00".into(),
                "2026-12-29 14:22:10".into(),
                "2026-12-30 17:04:45".into(),
            ],
        }
    }

    fn template_customer_feedback() -> Self {
        let mut details =
            Question::simple("What could we improve?", QKind::Paragraph, true, vec![]);
        details.show_if_question = Some(3);
        details.show_if_equals = "No".into();
        Self {
            title: "Customer Feedback".into(),
            questions: vec![
                Question::simple("Full Name", QKind::ShortText, true, vec![]),
                Question::simple("Email", QKind::Email, true, vec![]),
                Question::simple(
                    "Overall Satisfaction (1-5)",
                    QKind::Rating1to5,
                    true,
                    QKind::Rating1to5.default_options(),
                ),
                Question::simple(
                    "Would you recommend us?",
                    QKind::YesNo,
                    true,
                    QKind::YesNo.default_options(),
                ),
                details,
            ],
            responses: vec![],
            response_timestamps: vec![],
        }
    }

    fn template_event_registration() -> Self {
        let mut tickets = Question::simple("Number of Tickets", QKind::Number, true, vec![]);
        tickets.min_value = Some(1.0);
        tickets.max_value = Some(10.0);
        Self {
            title: "Event Registration".into(),
            questions: vec![
                Question::simple("Attendee Name", QKind::ShortText, true, vec![]),
                Question::simple("Email", QKind::Email, true, vec![]),
                Question::simple("Arrival Date", QKind::Date, true, vec![]),
                tickets,
                Question::simple(
                    "Meal Preference",
                    QKind::MultipleChoice,
                    false,
                    vec![
                        "Standard".into(),
                        "Vegetarian".into(),
                        "Vegan".into(),
                        "GF".into(),
                    ],
                ),
                Question::simple("Accessibility / Notes", QKind::Paragraph, false, vec![]),
            ],
            responses: vec![],
            response_timestamps: vec![],
        }
    }

    fn template_bug_report() -> Self {
        Self {
            title: "Bug Report".into(),
            questions: vec![
                Question::simple("Summary", QKind::ShortText, true, vec![]),
                Question::simple(
                    "Severity",
                    QKind::MultipleChoice,
                    true,
                    vec![
                        "Low".into(),
                        "Medium".into(),
                        "High".into(),
                        "Critical".into(),
                    ],
                ),
                Question::simple("Steps to Reproduce", QKind::Paragraph, true, vec![]),
                Question::simple("Date Observed", QKind::Date, true, vec![]),
                Question::simple("Reporter Email", QKind::Email, false, vec![]),
                Question::simple(
                    "Is this a regression?",
                    QKind::YesNo,
                    false,
                    QKind::YesNo.default_options(),
                ),
            ],
            responses: vec![],
            response_timestamps: vec![],
        }
    }

    /// Evaluates whether question `idx` is visible under conditional branching rules,
    /// guarding against accidental cycles.
    fn is_question_visible(&self, idx: usize, answers: &[String]) -> bool {
        let mut visited = HashSet::new();
        let mut cur = idx;
        while cur < self.questions.len() {
            if !visited.insert(cur) {
                return true; // Break branching cycle safely
            }
            let q = &self.questions[cur];
            let Some(parent) = q.show_if_question else {
                return true;
            };
            let expected = q.show_if_equals.trim();
            if expected.is_empty() || parent >= self.questions.len() {
                return true;
            }
            let actual = answers.get(parent).map(|s| s.trim()).unwrap_or("");
            if !actual.eq_ignore_ascii_case(expected) {
                return false;
            }
            cur = parent;
        }
        true
    }

    fn validate_submission(&self, draft: &[String]) -> Result<(), String> {
        for (i, q) in self.questions.iter().enumerate() {
            if !self.is_question_visible(i, draft) {
                continue;
            }
            let val = draft.get(i).map(|s| s.trim()).unwrap_or("");
            if q.required && val.is_empty() {
                return Err(format!("Question '{}' is required.", q.prompt));
            }
            if val.is_empty() {
                continue;
            }
            if let Some(max_len) = q.max_len
                && val.chars().count() > max_len
            {
                return Err(format!(
                    "Question '{}' exceeds max length of {max_len} characters.",
                    q.prompt
                ));
            }
            if let Some(needle) = &q.must_contain
                && !needle.is_empty()
                && !val.contains(needle.as_str())
            {
                return Err(format!("Question '{}' must contain '{needle}'.", q.prompt));
            }
            if let Some(prefix) = &q.starts_with
                && !prefix.is_empty()
                && !val.starts_with(prefix.as_str())
            {
                return Err(format!(
                    "Question '{}' must start with '{prefix}'.",
                    q.prompt
                ));
            }
            match q.kind {
                QKind::MultipleChoice | QKind::YesNo => {
                    if !q.options.iter().any(|o| o.trim() == val) {
                        return Err(format!(
                            "Question '{}' must match one of the allowed options.",
                            q.prompt
                        ));
                    }
                }
                QKind::Rating1to5 => {
                    let parsed = val.parse::<i32>().map_err(|_| {
                        format!("Question '{}' must be a whole number 1-5.", q.prompt)
                    })?;
                    if !(1..=5).contains(&parsed) {
                        return Err(format!("Question '{}' must be between 1 and 5.", q.prompt));
                    }
                }
                QKind::Number => {
                    let num = val
                        .parse::<f64>()
                        .map_err(|_| format!("Question '{}' must be a valid number.", q.prompt))?;
                    if !num.is_finite() {
                        return Err(format!("Question '{}' must be a finite number.", q.prompt));
                    }
                    if let Some(min_v) = q.min_value
                        && num < min_v
                    {
                        return Err(format!("Question '{}' must be at least {min_v}.", q.prompt));
                    }
                    if let Some(max_v) = q.max_value
                        && num > max_v
                    {
                        return Err(format!("Question '{}' must be at most {max_v}.", q.prompt));
                    }
                }
                QKind::Email => {
                    if !is_valid_email(val) {
                        return Err(format!(
                            "Question '{}' must be a valid email address.",
                            q.prompt
                        ));
                    }
                }
                QKind::Date => {
                    if !is_valid_date_ymd(val) {
                        return Err(format!(
                            "Question '{}' must be a valid YYYY-MM-DD date.",
                            q.prompt
                        ));
                    }
                }
                QKind::ShortText | QKind::Paragraph => {}
            }
        }
        Ok(())
    }

    fn delete_question(&mut self, idx: usize) -> bool {
        if idx >= self.questions.len() {
            return false;
        }
        self.questions.remove(idx);
        for row in &mut self.responses {
            if idx < row.len() {
                row.remove(idx);
            }
        }
        for q in &mut self.questions {
            q.show_if_question = match q.show_if_question {
                Some(p) if p == idx => None,
                Some(p) if p > idx => Some(p - 1),
                other => other,
            };
        }
        true
    }

    fn move_question(&mut self, idx: usize, delta: isize) -> Option<usize> {
        let new_idx = idx as isize + delta;
        if idx >= self.questions.len() || new_idx < 0 || new_idx >= self.questions.len() as isize {
            return None;
        }
        let target = new_idx as usize;
        self.questions.swap(idx, target);
        for row in &mut self.responses {
            let needed = idx.max(target) + 1;
            if row.len() < needed {
                row.resize(needed, String::new());
            }
            row.swap(idx, target);
        }
        for q in &mut self.questions {
            q.show_if_question = match q.show_if_question {
                Some(p) if p == idx => Some(target),
                Some(p) if p == target => Some(idx),
                other => other,
            };
        }
        Some(target)
    }

    fn delete_response(&mut self, idx: usize) -> bool {
        if idx >= self.responses.len() {
            return false;
        }
        self.responses.remove(idx);
        if idx < self.response_timestamps.len() {
            self.response_timestamps.remove(idx);
        }
        true
    }

    fn compute_question_stats(&self, q_idx: usize) -> QuestionStats {
        let total = self.responses.len();
        let mut stats = QuestionStats {
            total,
            ..Default::default()
        };
        let Some(q) = self.questions.get(q_idx) else {
            return stats;
        };
        let mut num_vals: Vec<f64> = Vec::new();
        for r in &self.responses {
            let val = r.get(q_idx).map(|s| s.trim()).unwrap_or("");
            if !val.is_empty() {
                stats.answered += 1;
                *stats.counts.entry(val.to_string()).or_insert(0.0) += 1.0;
                if matches!(q.kind, QKind::Rating1to5 | QKind::Number)
                    && let Ok(n) = val.parse::<f64>()
                    && n.is_finite()
                {
                    num_vals.push(n);
                }
            }
        }
        if total > 0 {
            stats.completion_pct = (stats.answered as f64 / total as f64) * 100.0;
        }
        if !num_vals.is_empty() {
            let min = num_vals.iter().copied().fold(f64::INFINITY, f64::min);
            let max = num_vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let avg = num_vals.iter().sum::<f64>() / num_vals.len() as f64;
            stats.numeric_min = Some(min);
            stats.numeric_max = Some(max);
            stats.numeric_avg = Some(avg);
        }
        stats
    }

    fn response_dataset(&self) -> form_ops::ResponseDataset {
        form_ops::ResponseDataset {
            title: self.title.clone(),
            headers: self.questions.iter().map(|q| q.prompt.clone()).collect(),
            rows: self.responses.clone(),
            timestamps: self.response_timestamps.clone(),
        }
    }

    /// Exports responses as formula-injection-safe CSV via `form_ops::export_responses_csv_safe`.
    fn export_csv(&self) -> String {
        form_ops::export_responses_csv_safe(&self.response_dataset())
    }
}

struct FormApp {
    form: FormProject,
    history: HistoryStack<FormProject>,
    dirty: bool,
    current_path: Option<PathBuf>,
    tab: u8,
    draft: Vec<String>,
    new_q: String,
    new_q_kind: QKind,
    new_opt_inputs: Vec<String>,
    chart_kind: ChartKind,
    chart_question_idx: usize,
    resp_search: String,
    editing_resp_idx: Option<usize>,
    editing_resp_buf: Vec<String>,
    palette_open: bool,
    palette_query: String,
    status: String,
    status_is_error: bool,
    prefs: SuitePreferences,
}

impl FormApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, ColorRgba::rgb(161, 98, 7));
        let form = FormProject::sample();
        let n = form.questions.len();
        Self {
            form,
            history: HistoryStack::new(64),
            dirty: false,
            current_path: None,
            tab: 0,
            draft: vec![String::new(); n],
            new_q: String::new(),
            new_q_kind: QKind::ShortText,
            new_opt_inputs: vec![String::new(); n],
            chart_kind: ChartKind::Pie,
            chart_question_idx: 2.min(n.saturating_sub(1)),
            resp_search: String::new(),
            editing_resp_idx: None,
            editing_resp_buf: Vec::new(),
            palette_open: false,
            palette_query: String::new(),
            status: "Ready (offline)".into(),
            status_is_error: false,
            prefs,
        }
    }

    fn set_status(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status = msg.into();
        self.status_is_error = is_error;
    }

    fn sync_vectors(&mut self) {
        let n = self.form.questions.len();
        self.draft.resize(n, String::new());
        self.new_opt_inputs.resize(n, String::new());
        if n == 0 {
            self.chart_question_idx = 0;
        } else if self.chart_question_idx >= n {
            self.chart_question_idx = n - 1;
        }
    }

    fn record_undo(&mut self) {
        self.history.push(self.form.clone());
        self.dirty = true;
    }

    fn load_form(&mut self, fp: FormProject, label: &str) {
        self.record_undo();
        self.form = fp;
        self.draft = vec![String::new(); self.form.questions.len()];
        self.new_opt_inputs = vec![String::new(); self.form.questions.len()];
        self.chart_question_idx = 0;
        self.editing_resp_idx = None;
        self.editing_resp_buf.clear();
        self.set_status(format!("Loaded template: {label}"), false);
    }

    fn undo(&mut self) {
        if let Some(prev) = self.history.undo(self.form.clone()) {
            self.form = prev;
            self.dirty = self.history.is_dirty_since_save();
            self.editing_resp_idx = None;
            self.sync_vectors();
            self.set_status("Undid last change", false);
        } else {
            self.set_status("Nothing to undo", false);
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.history.redo(self.form.clone()) {
            self.form = next;
            self.dirty = self.history.is_dirty_since_save();
            self.editing_resp_idx = None;
            self.sync_vectors();
            self.set_status("Redid change", false);
        } else {
            self.set_status("Nothing to redo", false);
        }
    }

    fn open_form_dialog(&mut self) {
        if let Some(p) = pick_open_file("Vellum Form", &["vfrm", "json"]) {
            match read_json::<FormProject>(&p) {
                Ok(fp) => {
                    self.form = fp;
                    self.draft = vec![String::new(); self.form.questions.len()];
                    self.new_opt_inputs = vec![String::new(); self.form.questions.len()];
                    self.chart_question_idx = 0;
                    self.editing_resp_idx = None;
                    self.history.clear();
                    self.history.mark_saved();
                    self.current_path = Some(p.clone());
                    self.dirty = false;
                    self.prefs.add_recent_file(&p);
                    if let Err(e) = self.prefs.save() {
                        self.set_status(
                            format!("Opened {} (prefs warning: {e})", p.display()),
                            false,
                        );
                    } else {
                        self.set_status(format!("Opened {}", p.display()), false);
                    }
                }
                Err(e) => self.set_status(format!("Open failed: {e}"), true),
            }
        }
    }

    fn save_form(&mut self, force_dialog: bool) {
        let target = if force_dialog || self.current_path.is_none() {
            pick_save_file("Vellum Form", &["vfrm"], "survey.vfrm")
        } else {
            self.current_path.clone()
        };
        if let Some(p) = target {
            match atomic_write_json(&p, &self.form, self.prefs.max_backups) {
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

    fn export_csv_dialog(&mut self) {
        if let Some(p) = pick_save_file("CSV", &["csv"], "responses.csv") {
            match std::fs::write(&p, self.form.export_csv()) {
                Ok(()) => {
                    self.set_status(format!("Exported formula-safe CSV: {}", p.display()), false)
                }
                Err(e) => self.set_status(format!("CSV export failed: {e}"), true),
            }
        }
    }

    fn import_csv_dialog(&mut self) {
        if let Some(p) = pick_open_file("CSV", &["csv"]) {
            match std::fs::read_to_string(&p) {
                Ok(raw) => {
                    let expected: Vec<String> = self
                        .form
                        .questions
                        .iter()
                        .map(|q| q.prompt.clone())
                        .collect();
                    match form_ops::import_responses_csv_mapped(&raw, &expected) {
                        Ok(ds) => {
                            let count = ds.rows.len();
                            if count == 0 {
                                self.set_status("No response rows found in CSV", true);
                                return;
                            }
                            self.record_undo();
                            let fallback_ts = now_timestamp();
                            for (ri, row) in ds.rows.into_iter().enumerate() {
                                let ts = ds
                                    .timestamps
                                    .get(ri)
                                    .filter(|s| !s.trim().is_empty())
                                    .cloned()
                                    .unwrap_or_else(|| fallback_ts.clone());
                                self.form.responses.push(row);
                                self.form.response_timestamps.push(ts);
                            }
                            self.set_status(
                                format!("Imported {count} response(s) from {}", p.display()),
                                false,
                            );
                        }
                        Err(e) => self.set_status(format!("CSV import failed: {e}"), true),
                    }
                }
                Err(e) => self.set_status(format!("CSV import failed: {e}"), true),
            }
        }
    }

    fn export_html_dialog(&mut self) {
        if let Some(p) = pick_save_file("HTML", &["html"], "form.html") {
            let html = form_ops::export_standalone_html_form(&self.form);
            match std::fs::write(&p, html) {
                Ok(()) => self.set_status(
                    format!("Exported offline HTML form: {}", p.display()),
                    false,
                ),
                Err(e) => self.set_status(format!("HTML export failed: {e}"), true),
            }
        }
    }

    fn export_pdf_dialog(&mut self) {
        if let Some(p) = pick_save_file("PDF", &["pdf"], "form_summary.pdf") {
            match form_ops::export_summary_pdf_via_vellum_pdf(&self.form) {
                Ok(bytes) => match std::fs::write(&p, bytes) {
                    Ok(()) => {
                        self.set_status(format!("Exported PDF summary: {}", p.display()), false)
                    }
                    Err(e) => self.set_status(format!("PDF export failed: {e}"), true),
                },
                Err(e) => self.set_status(format!("PDF generation failed: {e}"), true),
            }
        }
    }

    fn publish_clipboard(&mut self) {
        let rows: Vec<Vec<String>> = self
            .form
            .responses
            .iter()
            .map(|r| {
                (0..self.form.questions.len())
                    .map(|ci| r.get(ci).cloned().unwrap_or_default())
                    .collect()
            })
            .collect();
        let env = InterchangeEnvelope::new(
            "form",
            VellumPayload::Table(TablePayload {
                title: self.form.title.clone(),
                headers: self
                    .form
                    .questions
                    .iter()
                    .map(|q| q.prompt.clone())
                    .collect(),
                rows,
            }),
        );
        match env.publish_local() {
            Ok(_) => self.set_status("Copied responses table to Vellum shared clipboard", false),
            Err(e) => self.set_status(format!("Interop error: {e}"), true),
        }
    }
}

impl eframe::App for FormApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(161, 98, 7);
        let ctx = ui.ctx().clone();

        // Shortcuts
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
            self.save_form(true);
        } else if do_save {
            self.save_form(false);
        }
        if do_open {
            self.open_form_dialog();
        }
        if do_undo {
            self.undo();
        }
        if do_redo {
            self.redo();
        }

        let cmds = [
            ("Open .vfrm...", "Ctrl+O"),
            ("Save .vfrm", "Ctrl+S"),
            ("Save As .vfrm...", "Ctrl+Shift+S"),
            ("Export Formula-Safe CSV...", ""),
            ("Import Responses CSV...", ""),
            ("Export Offline HTML Form...", ""),
            ("Export Summary Report PDF...", ""),
            ("Send Table to Vellum Clipboard", ""),
            ("Template: Customer Feedback", ""),
            ("Template: Event Registration", ""),
            ("Template: Bug Report", ""),
            ("Undo", "Ctrl+Z"),
            ("Redo", "Ctrl+Y"),
        ];
        if let Some(idx) =
            draw_command_palette(&ctx, &mut self.palette_open, &mut self.palette_query, &cmds)
        {
            match idx {
                0 => self.open_form_dialog(),
                1 => self.save_form(false),
                2 => self.save_form(true),
                3 => self.export_csv_dialog(),
                4 => self.import_csv_dialog(),
                5 => self.export_html_dialog(),
                6 => self.export_pdf_dialog(),
                7 => self.publish_clipboard(),
                8 => self.load_form(
                    FormProject::template_customer_feedback(),
                    "Customer Feedback",
                ),
                9 => self.load_form(
                    FormProject::template_event_registration(),
                    "Event Registration",
                ),
                10 => self.load_form(FormProject::template_bug_report(), "Bug Report"),
                11 => self.undo(),
                12 => self.redo(),
                _ => {}
            }
        }

        egui::Panel::top("form_top").show(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Form",
                &self.form.title,
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vfrm... (Ctrl+O)").clicked() {
                        self.open_form_dialog();
                        ui.close();
                    }
                    if ui.button("Save .vfrm (Ctrl+S)").clicked() {
                        self.save_form(false);
                        ui.close();
                    }
                    if ui.button("Save As .vfrm...").clicked() {
                        self.save_form(true);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Export Formula-Safe CSV...").clicked() {
                        self.export_csv_dialog();
                        ui.close();
                    }
                    if ui.button("Import Responses CSV...").clicked() {
                        self.import_csv_dialog();
                        ui.close();
                    }
                    if ui.button("Export Offline HTML Form...").clicked() {
                        self.export_html_dialog();
                        ui.close();
                    }
                    if ui.button("Export PDF Summary Report...").clicked() {
                        self.export_pdf_dialog();
                        ui.close();
                    }
                });
                ui.menu_button("Templates", |ui| {
                    if ui.button("Customer Feedback").clicked() {
                        self.load_form(
                            FormProject::template_customer_feedback(),
                            "Customer Feedback",
                        );
                        ui.close();
                    }
                    if ui.button("Event Registration").clicked() {
                        self.load_form(
                            FormProject::template_event_registration(),
                            "Event Registration",
                        );
                        ui.close();
                    }
                    if ui.button("Bug Report").clicked() {
                        self.load_form(FormProject::template_bug_report(), "Bug Report");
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
                ui.selectable_value(&mut self.tab, 0, "Builder");
                ui.selectable_value(&mut self.tab, 1, "Fill Form");
                ui.selectable_value(&mut self.tab, 2, "Responses & Charts");
                if ui.button("Send Table to Vellum Clipboard").clicked() {
                    self.publish_clipboard();
                }
                if ui.small_button("Palette (Ctrl+K)").clicked() {
                    self.palette_open = true;
                    self.palette_query.clear();
                }
            });
        });

        egui::Panel::bottom("form_bottom").show(ui, |ui| {
            let left = if self.status_is_error {
                format!("Error: {}", self.status)
            } else {
                self.status.clone()
            };
            draw_status_bar(
                ui,
                &left,
                &format!(
                    "{} questions | {} responses",
                    self.form.questions.len(),
                    self.form.responses.len()
                ),
            );
        });

        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            0 => {
                self.sync_vectors();
                egui::ScrollArea::vertical()
                    .id_salt("form_builder_scroll")
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.heading("Form Builder");
                            ui.label("Title:");
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.form.title)
                                        .desired_width(240.0),
                                )
                                .changed()
                            {
                                self.dirty = true;
                            }
                        });
                        ui.separator();

                        // Visual Branching Graph & Cycle/Unreachable Warnings
                        let branch_graph = form_ops::build_branching_graph(&self.form);
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.strong("Branching Logic Graph");
                                ui.weak(format!(
                                    "({} nodes, {} edge(s))",
                                    branch_graph.node_count,
                                    branch_graph.edges.len()
                                ));
                                if branch_graph.warnings.is_empty() {
                                    ui.colored_label(
                                        egui::Color32::from_rgb(22, 163, 74),
                                        "✓ No cycles or unreachable questions",
                                    );
                                }
                            });
                            for edge in &branch_graph.edges {
                                ui.small(format!(
                                    "  Q{} → Q{} when answer = '{}'",
                                    edge.from_question + 1,
                                    edge.to_question + 1,
                                    edge.condition_equals
                                ));
                            }
                            if !branch_graph.warnings.is_empty() {
                                let warn_col = if ui.visuals().dark_mode {
                                    egui::Color32::from_rgb(252, 165, 165)
                                } else {
                                    egui::Color32::from_rgb(185, 28, 28)
                                };
                                for w in &branch_graph.warnings {
                                    ui.colored_label(warn_col, format!("⚠ {w}"));
                                }
                            }
                        });
                        ui.separator();

                        let q_labels: Vec<String> = self
                            .form
                            .questions
                            .iter()
                            .enumerate()
                            .map(|(i, q)| format!("Q{}: {}", i + 1, q.prompt))
                            .collect();

                        let mut move_action: Option<(usize, isize)> = None;
                        let mut delete_action: Option<usize> = None;
                        let mut push_undo = false;
                        let mut mutated = false;
                        let pre_snapshot = self.form.clone();

                        for i in 0..self.form.questions.len() {
                            let q_count = self.form.questions.len();
                            egui::Frame::group(ui.style()).show(ui, |ui| {
                                let q = &mut self.form.questions[i];
                                ui.horizontal_wrapped(|ui| {
                                    ui.strong(format!("Q{}", i + 1));
                                    egui::ComboBox::from_id_salt(("q_kind_edit", i))
                                        .selected_text(q.kind.label())
                                        .show_ui(ui, |ui| {
                                            for k in QKind::ALL {
                                                if ui
                                                    .selectable_value(&mut q.kind, k, k.label())
                                                    .clicked()
                                                {
                                                    push_undo = true;
                                                    mutated = true;
                                                    let defaults = k.default_options();
                                                    if matches!(k, QKind::YesNo | QKind::Rating1to5)
                                                        || (k == QKind::MultipleChoice
                                                            && q.options.is_empty())
                                                    {
                                                        q.options = defaults;
                                                    }
                                                }
                                            }
                                        });
                                    let pr = ui.add(
                                        egui::TextEdit::singleline(&mut q.prompt)
                                            .desired_width(260.0),
                                    );
                                    if pr.gained_focus() {
                                        push_undo = true;
                                    }
                                    if pr.changed() {
                                        mutated = true;
                                    }
                                    if ui.checkbox(&mut q.required, "Required").changed() {
                                        push_undo = true;
                                        mutated = true;
                                    }
                                    if ui
                                        .add_enabled(i > 0, egui::Button::new("↑"))
                                        .on_hover_text("Move up (migrates responses)")
                                        .clicked()
                                    {
                                        move_action = Some((i, -1));
                                    }
                                    if ui
                                        .add_enabled(i + 1 < q_count, egui::Button::new("↓"))
                                        .on_hover_text("Move down (migrates responses)")
                                        .clicked()
                                    {
                                        move_action = Some((i, 1));
                                    }
                                    if ui
                                        .small_button("Delete")
                                        .on_hover_text("Delete question & migrate responses")
                                        .clicked()
                                    {
                                        delete_action = Some(i);
                                    }
                                });

                                // MultipleChoice options editor
                                if q.kind == QKind::MultipleChoice {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.weak("Options:");
                                        let mut rm_opt = None;
                                        for (oi, opt) in q.options.iter_mut().enumerate() {
                                            let or = ui.add(
                                                egui::TextEdit::singleline(opt)
                                                    .desired_width(110.0),
                                            );
                                            if or.gained_focus() {
                                                push_undo = true;
                                            }
                                            if or.changed() {
                                                mutated = true;
                                            }
                                            if ui.small_button("✕").clicked() {
                                                rm_opt = Some(oi);
                                            }
                                        }
                                        if let Some(oi) = rm_opt {
                                            push_undo = true;
                                            q.options.remove(oi);
                                            mutated = true;
                                        }
                                        let opt_buf = &mut self.new_opt_inputs[i];
                                        ui.add(
                                            egui::TextEdit::singleline(opt_buf)
                                                .hint_text("New option")
                                                .desired_width(100.0),
                                        );
                                        if ui.small_button("+ Option").clicked()
                                            && !opt_buf.trim().is_empty()
                                        {
                                            push_undo = true;
                                            q.options.push(opt_buf.trim().to_string());
                                            opt_buf.clear();
                                            mutated = true;
                                        }
                                    });
                                }

                                // Validation rules
                                if q.kind == QKind::Number {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.weak("Range:");
                                        let mut has_min = q.min_value.is_some();
                                        if ui.checkbox(&mut has_min, "Min").changed() {
                                            push_undo = true;
                                            q.min_value = if has_min { Some(0.0) } else { None };
                                            mutated = true;
                                        }
                                        if let Some(ref mut mv) = q.min_value
                                            && ui.add(egui::DragValue::new(mv)).changed()
                                        {
                                            mutated = true;
                                        }
                                        let mut has_max = q.max_value.is_some();
                                        if ui.checkbox(&mut has_max, "Max").changed() {
                                            push_undo = true;
                                            q.max_value = if has_max { Some(100.0) } else { None };
                                            mutated = true;
                                        }
                                        if let Some(ref mut xv) = q.max_value
                                            && ui.add(egui::DragValue::new(xv)).changed()
                                        {
                                            mutated = true;
                                        }
                                    });
                                } else if matches!(
                                    q.kind,
                                    QKind::ShortText | QKind::Paragraph | QKind::Email
                                ) {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.weak("Rules:");
                                        let mut has_len = q.max_len.is_some();
                                        if ui.checkbox(&mut has_len, "Max len").changed() {
                                            push_undo = true;
                                            q.max_len = if has_len { Some(120) } else { None };
                                            mutated = true;
                                        }
                                        if let Some(ref mut ml) = q.max_len
                                            && ui
                                                .add(egui::DragValue::new(ml).range(1..=10_000))
                                                .changed()
                                        {
                                            mutated = true;
                                        }
                                        let mut contain =
                                            q.must_contain.clone().unwrap_or_default();
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(&mut contain)
                                                    .hint_text("Must contain")
                                                    .desired_width(105.0),
                                            )
                                            .changed()
                                        {
                                            push_undo = true;
                                            q.must_contain = if contain.is_empty() {
                                                None
                                            } else {
                                                Some(contain)
                                            };
                                            mutated = true;
                                        }
                                        let mut sw = q.starts_with.clone().unwrap_or_default();
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(&mut sw)
                                                    .hint_text("Starts with")
                                                    .desired_width(95.0),
                                            )
                                            .changed()
                                        {
                                            push_undo = true;
                                            q.starts_with =
                                                if sw.is_empty() { None } else { Some(sw) };
                                            mutated = true;
                                        }
                                    });
                                }

                                // Conditional branching rule
                                ui.horizontal_wrapped(|ui| {
                                    ui.weak("Show if:");
                                    let sel_text = q
                                        .show_if_question
                                        .and_then(|pi| q_labels.get(pi))
                                        .map(|s| s.as_str())
                                        .unwrap_or("Always visible");
                                    egui::ComboBox::from_id_salt(("q_branch", i))
                                        .selected_text(sel_text)
                                        .show_ui(ui, |ui| {
                                            if ui
                                                .selectable_value(
                                                    &mut q.show_if_question,
                                                    None,
                                                    "Always visible",
                                                )
                                                .clicked()
                                            {
                                                push_undo = true;
                                                mutated = true;
                                            }
                                            for (pi, pl) in q_labels.iter().enumerate() {
                                                if pi == i {
                                                    continue;
                                                }
                                                if ui
                                                    .selectable_value(
                                                        &mut q.show_if_question,
                                                        Some(pi),
                                                        pl,
                                                    )
                                                    .clicked()
                                                {
                                                    push_undo = true;
                                                    mutated = true;
                                                }
                                            }
                                        });
                                    if q.show_if_question.is_some() {
                                        ui.label("=");
                                        let er = ui.add(
                                            egui::TextEdit::singleline(&mut q.show_if_equals)
                                                .hint_text("expected value")
                                                .desired_width(120.0),
                                        );
                                        if er.gained_focus() {
                                            push_undo = true;
                                        }
                                        if er.changed() {
                                            mutated = true;
                                        }
                                    }
                                });
                            });
                        }

                        if push_undo {
                            self.history.push(pre_snapshot);
                        }
                        if mutated {
                            self.dirty = true;
                        }
                        if let Some((idx, delta)) = move_action {
                            self.record_undo();
                            if self.form.move_question(idx, delta).is_some() {
                                self.set_status("Reordered question and migrated responses", false);
                            }
                        }
                        if let Some(idx) = delete_action {
                            self.record_undo();
                            if self.form.delete_question(idx) {
                                self.sync_vectors();
                                self.set_status(
                                    format!("Deleted Q{} and migrated responses", idx + 1),
                                    false,
                                );
                            }
                        }

                        ui.separator();
                        ui.horizontal_wrapped(|ui| {
                            egui::ComboBox::from_id_salt("new_q_kind")
                                .selected_text(self.new_q_kind.label())
                                .show_ui(ui, |ui| {
                                    for k in QKind::ALL {
                                        ui.selectable_value(&mut self.new_q_kind, k, k.label());
                                    }
                                });
                            ui.add(
                                egui::TextEdit::singleline(&mut self.new_q)
                                    .hint_text("New question prompt...")
                                    .desired_width(260.0),
                            );
                            if ui.button("+ Add Question").clicked() {
                                let p = self.new_q.trim().to_string();
                                if p.is_empty() {
                                    self.set_status("Question prompt cannot be empty", true);
                                } else {
                                    self.record_undo();
                                    let opts = self.new_q_kind.default_options();
                                    self.form.questions.push(Question::simple(
                                        p,
                                        self.new_q_kind,
                                        false,
                                        opts,
                                    ));
                                    self.new_q.clear();
                                    self.sync_vectors();
                                    self.set_status("Added question", false);
                                }
                            }
                        });
                    });
            }
            1 => {
                self.sync_vectors();
                egui::ScrollArea::vertical()
                    .id_salt("form_fill_scroll")
                    .show(ui, |ui| {
                        ui.heading("Offline Form Submission");
                        ui.separator();
                        let mut visible_count = 0usize;
                        for (i, q) in self.form.questions.iter().enumerate() {
                            if !self.form.is_question_visible(i, &self.draft) {
                                continue;
                            }
                            visible_count += 1;
                            let req = if q.required { " *" } else { "" };
                            ui.strong(format!("Q{}. {}{req}", i + 1, q.prompt));
                            if let Some(slot) = self.draft.get_mut(i) {
                                match q.kind {
                                    QKind::ShortText | QKind::Email | QKind::Number => {
                                        let hint = match q.kind {
                                            QKind::Email => "name@example.local",
                                            QKind::Number => "Enter a number",
                                            _ => "Your answer",
                                        };
                                        ui.add(
                                            egui::TextEdit::singleline(slot)
                                                .hint_text(hint)
                                                .desired_width(340.0),
                                        );
                                    }
                                    QKind::Date => {
                                        ui.add(
                                            egui::TextEdit::singleline(slot)
                                                .hint_text("YYYY-MM-DD")
                                                .desired_width(140.0),
                                        );
                                    }
                                    QKind::Paragraph => {
                                        ui.add(
                                            egui::TextEdit::multiline(slot)
                                                .desired_rows(3)
                                                .desired_width(420.0),
                                        );
                                    }
                                    QKind::Rating1to5 | QKind::MultipleChoice | QKind::YesNo => {
                                        ui.horizontal_wrapped(|ui| {
                                            for opt in &q.options {
                                                ui.selectable_value(slot, opt.clone(), opt);
                                            }
                                        });
                                    }
                                }
                            }
                            ui.add_space(6.0);
                        }
                        if visible_count == 0 {
                            ui.weak("No visible questions.");
                        }
                        ui.separator();
                        ui.horizontal(|ui| {
                            if ui.button("Submit Response Locally").clicked() {
                                match self.form.validate_submission(&self.draft) {
                                    Ok(()) => {
                                        self.record_undo();
                                        let ts = now_timestamp();
                                        let row = self.draft.clone();
                                        self.form.responses.push(row);
                                        self.form.response_timestamps.push(ts);
                                        self.draft = vec![String::new(); self.form.questions.len()];
                                        self.set_status("Response saved offline!", false);
                                    }
                                    Err(msg) => {
                                        self.set_status(format!("Validation failed: {msg}"), true);
                                    }
                                }
                            }
                            if ui.small_button("Clear Form").clicked() {
                                self.draft = vec![String::new(); self.form.questions.len()];
                            }
                        });
                    });
            }
            _ => {
                self.sync_vectors();
                egui::ScrollArea::vertical()
                    .id_salt("form_resp_scroll")
                    .show(ui, |ui| {
                        ui.heading("Response Summary & Analytics");
                        ui.horizontal_wrapped(|ui| {
                            ui.selectable_value(&mut self.chart_kind, ChartKind::Pie, "Pie");
                            ui.selectable_value(&mut self.chart_kind, ChartKind::Bar, "Bar");
                            ui.selectable_value(
                                &mut self.chart_kind,
                                ChartKind::HorizontalBar,
                                "HBar",
                            );
                            ui.separator();
                            if !self.form.questions.is_empty() {
                                ui.label("Analyze question:");
                                let sel_prompt =
                                    &self.form.questions[self.chart_question_idx].prompt;
                                egui::ComboBox::from_id_salt("chart_q_selector")
                                    .selected_text(format!(
                                        "Q{}: {sel_prompt}",
                                        self.chart_question_idx + 1
                                    ))
                                    .show_ui(ui, |ui| {
                                        for (qi, q) in self.form.questions.iter().enumerate() {
                                            ui.selectable_value(
                                                &mut self.chart_question_idx,
                                                qi,
                                                format!("Q{}: {}", qi + 1, q.prompt),
                                            );
                                        }
                                    });
                            }
                        });

                        if let Some(q) = self.form.questions.get(self.chart_question_idx) {
                            let stats = self.form.compute_question_stats(self.chart_question_idx);
                            let mut summary_line = format!(
                                "Completion: {:.0}% ({}/{})",
                                stats.completion_pct, stats.answered, stats.total
                            );
                            if let (Some(mn), Some(mx), Some(av)) =
                                (stats.numeric_min, stats.numeric_max, stats.numeric_avg)
                            {
                                let _ = write!(
                                    summary_line,
                                    "  |  Min: {mn:.2}  Max: {mx:.2}  Avg: {av:.2}"
                                );
                            }
                            ui.small(summary_line);
                            let spec = ChartSpec {
                                title: q.prompt.clone(),
                                kind: self.chart_kind,
                                series: stats.counts.into_iter().collect(),
                                accent,
                            };
                            draw_chart(ui, &spec, 200.0);
                        } else {
                            ui.weak("Add questions to see analytics.");
                        }

                        ui.separator();
                        ui.horizontal_wrapped(|ui| {
                            ui.strong("Responses");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.resp_search)
                                    .hint_text("Search responses...")
                                    .desired_width(220.0),
                            );
                            if !self.resp_search.is_empty() && ui.small_button("Clear").clicked() {
                                self.resp_search.clear();
                            }
                            ui.separator();
                            if ui.small_button("Export CSV...").clicked() {
                                self.export_csv_dialog();
                            }
                            if ui.small_button("Import CSV...").clicked() {
                                self.import_csv_dialog();
                            }
                        });

                        let q_lower = self.resp_search.trim().to_lowercase();
                        let filtered_indices: Vec<usize> = self
                            .form
                            .responses
                            .iter()
                            .enumerate()
                            .filter(|(ri, r)| {
                                if q_lower.is_empty() {
                                    return true;
                                }
                                let ts = self
                                    .form
                                    .response_timestamps
                                    .get(*ri)
                                    .map(String::as_str)
                                    .unwrap_or("—");
                                r.iter().any(|c| c.to_lowercase().contains(&q_lower))
                                    || ts.to_lowercase().contains(&q_lower)
                            })
                            .map(|(ri, _)| ri)
                            .collect();
                        let mut start_edit = None;
                        let mut save_edit = false;
                        let mut cancel_edit = false;
                        let mut delete_resp = None;

                        let row_h = 24.0f32;
                        let total_filtered = filtered_indices.len();
                        egui::ScrollArea::horizontal()
                            .id_salt("form_resp_grid_scroll")
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("form_resp_rows_scroll")
                                    .max_height(320.0)
                                    .show_viewport(ui, |ui, viewport| {
                                        let vis = form_ops::visible_response_range(
                                            total_filtered,
                                            viewport.top(),
                                            viewport.height(),
                                            row_h,
                                            4,
                                        );
                                        ui.add_space(vis.start as f32 * row_h);
                                        egui::Grid::new("form_resp_grid")
                                            .striped(true)
                                            .min_row_height(row_h)
                                            .show(ui, |ui| {
                                                ui.strong("#");
                                                for q in &self.form.questions {
                                                    ui.strong(&q.prompt);
                                                }
                                                ui.strong("Submitted At");
                                                ui.strong("Actions");
                                                ui.end_row();

                                                for &ri in &filtered_indices[vis.clone()] {
                                                    let r = &self.form.responses[ri];
                                                    let ts = self
                                                        .form
                                                        .response_timestamps
                                                        .get(ri)
                                                        .map(String::as_str)
                                                        .unwrap_or("—");
                                                    ui.label(format!("{}", ri + 1));
                                                    if self.editing_resp_idx == Some(ri) {
                                                        for ci in 0..self.form.questions.len() {
                                                            if let Some(cell) =
                                                                self.editing_resp_buf.get_mut(ci)
                                                            {
                                                                ui.add(
                                                                    egui::TextEdit::singleline(
                                                                        cell,
                                                                    )
                                                                    .desired_width(110.0),
                                                                );
                                                            }
                                                        }
                                                        ui.small(ts);
                                                        ui.horizontal(|ui| {
                                                            if ui.small_button("Save").clicked() {
                                                                save_edit = true;
                                                            }
                                                            if ui.small_button("Cancel").clicked() {
                                                                cancel_edit = true;
                                                            }
                                                        });
                                                    } else {
                                                        for ci in 0..self.form.questions.len() {
                                                            ui.label(
                                                                r.get(ci)
                                                                    .map(String::as_str)
                                                                    .unwrap_or(""),
                                                            );
                                                        }
                                                        ui.small(ts);
                                                        ui.horizontal(|ui| {
                                                            if ui.small_button("Edit").clicked() {
                                                                start_edit = Some(ri);
                                                            }
                                                            if ui.small_button("Delete").clicked() {
                                                                delete_resp = Some(ri);
                                                            }
                                                        });
                                                    }
                                                    ui.end_row();
                                                }
                                            });
                                        ui.add_space(
                                            total_filtered.saturating_sub(vis.end) as f32 * row_h,
                                        );
                                    });
                            });

                        if let Some(ri) = start_edit {
                            let mut buf = self.form.responses[ri].clone();
                            buf.resize(self.form.questions.len(), String::new());
                            self.editing_resp_idx = Some(ri);
                            self.editing_resp_buf = buf;
                        }
                        if cancel_edit {
                            self.editing_resp_idx = None;
                            self.editing_resp_buf.clear();
                        }
                        if save_edit && let Some(ri) = self.editing_resp_idx {
                            match self.form.validate_submission(&self.editing_resp_buf) {
                                Ok(()) => {
                                    self.record_undo();
                                    if ri < self.form.responses.len() {
                                        self.form.responses[ri] = self.editing_resp_buf.clone();
                                    }
                                    self.editing_resp_idx = None;
                                    self.editing_resp_buf.clear();
                                    self.set_status("Updated response", false);
                                }
                                Err(e) => {
                                    self.set_status(format!("Validation failed: {e}"), true);
                                }
                            }
                        }
                        if let Some(ri) = delete_resp {
                            self.record_undo();
                            if self.form.delete_response(ri) {
                                if self.editing_resp_idx == Some(ri) {
                                    self.editing_resp_idx = None;
                                }
                                self.set_status(format!("Deleted response #{}", ri + 1), false);
                            }
                        }
                    });
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Form — Offline Forms & Surveys",
        [1140.0, 720.0],
        |cc| Box::new(FormApp::new(cc)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_validation_enforced() {
        let form = FormProject::sample();
        assert!(
            form.validate_submission(&["".into(), "5".into(), "Grid".into()])
                .is_err()
        );
        assert!(
            form.validate_submission(&["Asha".into(), "5".into(), "Grid".into()])
                .is_ok()
        );
    }

    #[test]
    fn conditional_branching_skips_hidden_required_field() {
        let form = FormProject::template_customer_feedback();
        // Q4 = "Yes" -> Q5 ("What could we improve?", required) is hidden and skipped!
        assert!(
            form.validate_submission(&[
                "Asha".into(),
                "asha@example.local".into(),
                "5".into(),
                "Yes".into(),
                "".into(),
            ])
            .is_ok()
        );
        // Q4 = "No" -> Q5 is visible and required!
        assert!(
            form.validate_submission(&[
                "Asha".into(),
                "asha@example.local".into(),
                "2".into(),
                "No".into(),
                "".into(),
            ])
            .is_err()
        );
        assert!(
            form.validate_submission(&[
                "Asha".into(),
                "asha@example.local".into(),
                "2".into(),
                "No".into(),
                "Add dark mode".into(),
            ])
            .is_ok()
        );
    }

    #[test]
    fn rating_and_multiple_choice_validation() {
        let form = FormProject::sample();
        assert!(
            form.validate_submission(&["Asha".into(), "6".into(), "Grid".into()])
                .is_err()
        );
        assert!(
            form.validate_submission(&["Asha".into(), "0".into(), "Grid".into()])
                .is_err()
        );
        assert!(
            form.validate_submission(&["Asha".into(), "3.5".into(), "Grid".into()])
                .is_err()
        );
        assert!(
            form.validate_submission(&["Asha".into(), "4".into(), "NotAnOption".into()])
                .is_err()
        );
    }

    #[test]
    fn number_minmax_and_email_and_date_validation() {
        let form = FormProject::template_event_registration();
        assert!(
            form.validate_submission(&[
                "Devon".into(),
                "devon@example.local".into(),
                "2027-02-15".into(),
                "2".into(),
                "Vegan".into(),
                "".into(),
            ])
            .is_ok()
        );
        assert!(
            form.validate_submission(&[
                "Devon".into(),
                "bad-email".into(),
                "2027-02-15".into(),
                "2".into(),
                "".into(),
                "".into(),
            ])
            .is_err()
        );
        assert!(
            form.validate_submission(&[
                "Devon".into(),
                "devon@example.local".into(),
                "2027-02-30".into(),
                "2".into(),
                "".into(),
                "".into(),
            ])
            .is_err()
        );
        assert!(
            form.validate_submission(&[
                "Devon".into(),
                "devon@example.local".into(),
                "2027-02-15".into(),
                "12".into(),
                "".into(),
                "".into(),
            ])
            .is_err()
        );
    }

    #[test]
    fn delete_and_move_question_migrates_responses() {
        let mut form = FormProject::sample();
        assert_eq!(form.move_question(2, -1), Some(1));
        assert_eq!(form.questions[1].prompt, "Favorite app?");
        assert_eq!(form.responses[0], vec!["Asha", "Grid", "5"]);

        assert!(form.delete_question(0));
        assert_eq!(form.questions.len(), 2);
        assert_eq!(form.responses[0], vec!["Grid", "5"]);
    }

    #[test]
    fn dynamic_question_stats_and_csv_formula_safety_and_pdf() {
        let mut form = FormProject::sample();
        let rating_stats = form.compute_question_stats(1);
        assert_eq!(rating_stats.answered, 3);
        assert_eq!(rating_stats.total, 3);
        assert_eq!(rating_stats.numeric_min, Some(4.0));
        assert_eq!(rating_stats.numeric_max, Some(5.0));
        assert!((rating_stats.numeric_avg.unwrap() - (14.0 / 3.0)).abs() < 1e-6);

        let app_stats = form.compute_question_stats(2);
        assert_eq!(app_stats.counts.get("Grid"), Some(&2.0));
        assert_eq!(app_stats.counts.get("Write"), Some(&1.0));

        form.responses
            .push(vec!["=cmd()".into(), "5".into(), "Grid".into()]);
        form.response_timestamps.push("2026-12-31 00:00:00".into());
        let csv = form.export_csv();
        assert!(csv.contains("'=cmd()"));

        let pdf = form_ops::export_summary_pdf_via_vellum_pdf(&form).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/Creator (Vellum Form)"));
        assert!(text.contains("How fast does Vellum feel?"));
    }
}
