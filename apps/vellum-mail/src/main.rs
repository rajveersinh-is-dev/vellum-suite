//! Vellum Mail — Offline-first email archive (EML/MBOX import/export),
//! inverted-index search with snippets, threading, drafts with autosave,
//! calendar with month grid, contacts, tasks & overdue reminders.
//! Note: External SMTP/IMAP delivery requires network connectivity; all drafts,
//! queues, archives, calendar events, contacts, and tasks work 100% offline.

mod mail_ops;

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use vellum_core::search::{InvertedIndex, extract_snippet};
use vellum_core::{ColorRgba, HistoryStack, SuitePreferences, next_id, now_iso};
use vellum_formats::{EmailRecord, export_eml, export_mbox, import_eml, import_mbox};
use vellum_storage::{app_data_dir, atomic_write_json, read_json, write_recovery_snapshot};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_command_palette, draw_status_bar, pick_open_file,
    pick_save_file, run_vellum_app,
};

const FOLDERS: &[&str] = &["Inbox", "Drafts", "Outbox (Queued)", "Archive", "Trash"];

fn today_ymd() -> String {
    now_iso().get(..10).unwrap_or("2026-12-31").to_string()
}

fn now_hm() -> String {
    now_iso().get(11..16).unwrap_or("00:00").to_string()
}

fn generate_message_id() -> String {
    format!("<vellum-{}-{}@local>", std::process::id(), next_id())
}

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

fn add_days_ymd(base_ymd: &str, delta: i64) -> String {
    let (y, m, d) = parse_ymd(base_ymd).unwrap_or((2026, 12, 31));
    let (ny, nm, nd) = civil_from_days(days_from_civil(y, m, d) + delta);
    format!("{ny:04}-{nm:02}-{nd:02}")
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
            if leap { 29 } else { 28 }
        }
        _ => 30,
    }
}

fn month_name(m: u32) -> &'static str {
    match m {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "Month",
    }
}

fn normalize_subject_prefix(subject: &str, prefix: &str) -> String {
    let trimmed = subject.trim();
    if trimmed
        .to_ascii_lowercase()
        .starts_with(&prefix.to_ascii_lowercase())
    {
        trimmed.to_string()
    } else {
        format!("{prefix} {trimmed}")
    }
}

fn validate_compose(to: &str, subject: &str) -> Result<(), String> {
    if to.trim().is_empty() {
        return Err("Recipient ('To') is required.".into());
    }
    if subject.trim().is_empty() {
        return Err("Subject is required.".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct MailMessage {
    folder: String,
    from: String,
    to: String,
    subject: String,
    body: String,
    date: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    message_id: String,
    #[serde(default)]
    in_reply_to: String,
    #[serde(default)]
    read: bool,
    #[serde(default)]
    starred: bool,
}

impl MailMessage {
    fn to_email_record(&self) -> EmailRecord {
        EmailRecord {
            from: self.from.clone(),
            to: self.to.clone(),
            subject: self.subject.clone(),
            date: self.date.clone(),
            message_id: self.message_id.clone(),
            body: self.body.clone(),
            attachments: self.attachments.clone(),
        }
    }

    fn from_email_record(rec: EmailRecord, folder: &str) -> Self {
        Self {
            folder: folder.to_string(),
            from: rec.from,
            to: rec.to,
            subject: rec.subject,
            body: rec.body,
            date: if rec.date.trim().is_empty() {
                today_ymd()
            } else {
                rec.date
            },
            attachments: rec.attachments,
            message_id: if rec.message_id.trim().is_empty() {
                generate_message_id()
            } else {
                rec.message_id
            },
            in_reply_to: String::new(),
            read: false,
            starred: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Contact {
    name: String,
    email: String,
    phone: String,
    org: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct CalEvent {
    date: String,
    time: String,
    title: String,
    #[serde(default = "default_duration_mins")]
    duration_mins: u32,
}

fn default_duration_mins() -> u32 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct TaskItem {
    done: bool,
    due: String,
    title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MailStore {
    messages: Vec<MailMessage>,
    contacts: Vec<Contact>,
    events: Vec<CalEvent>,
    tasks: Vec<TaskItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SearchResultRow {
    msg_idx: usize,
    folder: String,
    snippet: String,
}

impl MailStore {
    fn sample() -> Self {
        let today = today_ymd();
        let tomorrow = add_days_ymd(&today, 1);
        let in_three_days = add_days_ymd(&today, 3);
        Self {
            messages: vec![MailMessage {
                folder: "Inbox".into(),
                from: "team@local".into(),
                to: "you@local".into(),
                subject: "Welcome to Vellum Mail (Offline)".into(),
                body: "Your local inbox, drafts, outbox queue, EML/MBOX archives, calendar, contacts, and tasks work 100% offline with zero background network calls.".into(),
                date: today.clone(),
                attachments: vec![],
                message_id: "<welcome-1@local>".into(),
                in_reply_to: String::new(),
                read: true,
                starred: false,
            }],
            contacts: vec![Contact {
                name: "Asha Rao".into(),
                email: "asha@example.local".into(),
                phone: "+91 00000 00000".into(),
                org: "Vellum Studio".into(),
            }],
            events: vec![CalEvent {
                date: tomorrow,
                time: "10:00".into(),
                title: "Release Retrospective".into(),
                duration_mins: 45,
            }],
            tasks: vec![TaskItem {
                done: false,
                due: in_three_days,
                title: "Review offline backup rotation".into(),
            }],
        }
    }

    fn to_email_records(&self) -> Vec<EmailRecord> {
        self.messages.iter().map(|m| m.to_email_record()).collect()
    }

    fn build_search_index(&self) -> InvertedIndex {
        let mut idx = InvertedIndex::new();
        for (i, m) in self.messages.iter().enumerate() {
            let body = format!("{} {} {} {}", m.from, m.to, m.folder, m.body);
            idx.index_document(i, &m.subject, &body);
        }
        idx
    }

    fn search_messages(&self, index: &InvertedIndex, query: &str) -> Vec<SearchResultRow> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let mut hit_ids: Vec<usize> = index
            .search(trimmed, 100)
            .into_iter()
            .map(|h| h.doc_id)
            .collect();
        if hit_ids.is_empty() {
            // Substring fallback for 1-character or partial queries skipped by tokenizer
            let q = trimmed.to_lowercase();
            for (i, m) in self.messages.iter().enumerate() {
                if m.subject.to_lowercase().contains(&q)
                    || m.from.to_lowercase().contains(&q)
                    || m.to.to_lowercase().contains(&q)
                    || m.body.to_lowercase().contains(&q)
                {
                    hit_ids.push(i);
                }
            }
        }
        hit_ids
            .into_iter()
            .filter_map(|i| {
                let m = self.messages.get(i)?;
                let snip = extract_snippet(&m.body, trimmed, 32);
                Some(SearchResultRow {
                    msg_idx: i,
                    folder: m.folder.clone(),
                    snippet: snip,
                })
            })
            .collect()
    }

    fn thread_counts(&self) -> HashMap<String, usize> {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for m in &self.messages {
            let key = if !m.in_reply_to.is_empty() {
                m.in_reply_to.as_str()
            } else if !m.message_id.is_empty() {
                m.message_id.as_str()
            } else {
                continue;
            };
            *counts.entry(key.to_string()).or_insert(0) += 1;
        }
        counts
    }

    fn thread_key_for(msg: &MailMessage) -> Option<&str> {
        if !msg.in_reply_to.is_empty() {
            Some(msg.in_reply_to.as_str())
        } else if !msg.message_id.is_empty() {
            Some(msg.message_id.as_str())
        } else {
            None
        }
    }

    fn task_counts(&self, today: &str) -> (usize, usize) {
        let mut open = 0usize;
        let mut overdue = 0usize;
        for t in &self.tasks {
            if !t.done {
                open += 1;
                if parse_ymd(&t.due).is_some() && t.due.as_str() < today {
                    overdue += 1;
                }
            }
        }
        (open, overdue)
    }

    fn create_reply(&mut self, msg_idx: usize) -> Option<(String, String, String, String)> {
        let msg = self.messages.get_mut(msg_idx)?;
        if msg.message_id.is_empty() {
            msg.message_id = generate_message_id();
        }
        let parent_id = if !msg.in_reply_to.is_empty() {
            msg.in_reply_to.clone()
        } else {
            msg.message_id.clone()
        };
        let to = msg.from.clone();
        let subject = normalize_subject_prefix(&msg.subject, "Re:");
        let quoted_body = msg
            .body
            .lines()
            .map(|l| format!("> {l}"))
            .collect::<Vec<_>>()
            .join("\n");
        let body = format!(
            "\n\n--- On {}, {} wrote: ---\n{quoted_body}",
            msg.date, msg.from
        );
        Some((to, subject, body, parent_id))
    }

    fn create_forward(&self, msg_idx: usize) -> Option<(String, String, Vec<String>)> {
        let msg = self.messages.get(msg_idx)?;
        let subject = normalize_subject_prefix(&msg.subject, "Fwd:");
        let body = format!(
            "\n\n--- Forwarded message ---\nFrom: {}\nDate: {}\nSubject: {}\nTo: {}\n\n{}",
            msg.from, msg.date, msg.subject, msg.to, msg.body
        );
        Some((subject, body, msg.attachments.clone()))
    }
}

struct MailApp {
    store: MailStore,
    history: HistoryStack<MailStore>,
    dirty: bool,
    current_path: Option<PathBuf>,
    search_index: InvertedIndex,
    search_index_dirty: bool,
    tab: u8,
    folder: String,
    search: String,
    focus_search: bool,
    sel_msg: Option<usize>,

    // Compose state
    editing_draft_idx: Option<usize>,
    compose_to: String,
    compose_subject: String,
    compose_body: String,
    compose_in_reply_to: String,
    compose_attachments: Vec<String>,
    draft_autosaved_at: Option<String>,

    // Calendar form
    cal_edit_idx: Option<usize>,
    cal_title: String,
    cal_date: String,
    cal_time: String,
    cal_duration: u32,

    // Contacts form
    contact_edit_idx: Option<usize>,
    contact_name: String,
    contact_email: String,
    contact_phone: String,
    contact_org: String,

    // Tasks form
    task_edit_idx: Option<usize>,
    task_title: String,
    task_due: String,

    // Threading, Rules & optional disabled-by-default Sync Settings
    thread_view: bool,
    collapsed_threads: HashSet<String>,
    rules: Vec<mail_ops::MailRule>,
    show_rules_panel: bool,
    new_rule_name: String,
    new_rule_from: String,
    new_rule_subject: String,
    new_rule_folder: String,
    sync_cfg: mail_ops::SyncConfig,
    sync_dialog_open: bool,
    sync_validation_errors: Vec<String>,

    palette_open: bool,
    palette_query: String,
    status: String,
    status_is_error: bool,
    prefs: SuitePreferences,
}

impl MailApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, ColorRgba::rgb(14, 116, 144));
        let store = MailStore::sample();
        let search_index = store.build_search_index();
        let today = today_ymd();
        Self {
            store,
            history: HistoryStack::new(64),
            dirty: false,
            current_path: None,
            search_index,
            search_index_dirty: false,
            tab: 0,
            folder: "Inbox".into(),
            search: String::new(),
            focus_search: false,
            sel_msg: Some(0),
            editing_draft_idx: None,
            compose_to: String::new(),
            compose_subject: String::new(),
            compose_body: String::new(),
            compose_in_reply_to: String::new(),
            compose_attachments: Vec::new(),
            draft_autosaved_at: None,
            cal_edit_idx: None,
            cal_title: String::new(),
            cal_date: today.clone(),
            cal_time: "14:00".into(),
            cal_duration: 30,
            contact_edit_idx: None,
            contact_name: String::new(),
            contact_email: String::new(),
            contact_phone: String::new(),
            contact_org: String::new(),
            task_edit_idx: None,
            task_title: String::new(),
            task_due: add_days_ymd(&today, 3),
            thread_view: true,
            collapsed_threads: HashSet::new(),
            rules: vec![mail_ops::MailRule {
                id: "rule-newsletters".into(),
                name: "Archive Newsletters".into(),
                enabled: true,
                stop_processing: false,
                condition: mail_ops::RuleCondition::FromContains("newsletter@".into()),
                actions: vec![
                    mail_ops::RuleAction::MoveToFolder("Archive".into()),
                    mail_ops::RuleAction::MarkRead,
                ],
            }],
            show_rules_panel: false,
            new_rule_name: String::new(),
            new_rule_from: String::new(),
            new_rule_subject: String::new(),
            new_rule_folder: "Archive".into(),
            sync_cfg: mail_ops::SyncConfig::default(),
            sync_dialog_open: false,
            sync_validation_errors: Vec::new(),
            palette_open: false,
            palette_query: String::new(),
            status: "Offline mode — queued mail stays local (no background network calls)".into(),
            status_is_error: false,
            prefs,
        }
    }

    fn set_status(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status = msg.into();
        self.status_is_error = is_error;
    }

    fn ensure_search_index(&mut self) {
        if self.search_index_dirty {
            self.search_index = self.store.build_search_index();
            self.search_index_dirty = false;
        }
    }

    fn record_undo(&mut self) {
        self.history.push(self.store.clone());
        self.dirty = true;
        self.search_index_dirty = true;
    }

    fn visible_message_indices(&mut self) -> Vec<SearchResultRow> {
        self.ensure_search_index();
        if !self.search.trim().is_empty() {
            self.store.search_messages(&self.search_index, &self.search)
        } else {
            self.store
                .messages
                .iter()
                .enumerate()
                .filter(|(_, m)| m.folder == self.folder)
                .map(|(i, m)| SearchResultRow {
                    msg_idx: i,
                    folder: m.folder.clone(),
                    snippet: String::new(),
                })
                .collect()
        }
    }

    fn validate_sel_msg(&mut self) {
        let visible = self.visible_message_indices();
        if let Some(cur) = self.sel_msg
            && cur < self.store.messages.len()
            && visible.iter().any(|r| r.msg_idx == cur)
        {
            return;
        }
        self.sel_msg = visible.first().map(|r| r.msg_idx);
    }

    fn autosave_compose_snapshot(&mut self) {
        let payload = format!(
            "TO: {}\nSUBJECT: {}\nIN_REPLY_TO: {}\nATTACHMENTS: {}\n---\n{}",
            self.compose_to,
            self.compose_subject,
            self.compose_in_reply_to,
            self.compose_attachments.join("; "),
            self.compose_body
        );
        let doc_path = app_data_dir("vellum-mail").join("compose_draft.txt");
        match write_recovery_snapshot(&doc_path, payload.as_bytes()) {
            Ok(_) => self.draft_autosaved_at = Some(now_hm()),
            Err(e) => self.set_status(format!("Draft autosave failed: {e}"), true),
        }
    }

    fn clear_compose(&mut self) {
        self.editing_draft_idx = None;
        self.compose_to.clear();
        self.compose_subject.clear();
        self.compose_body.clear();
        self.compose_in_reply_to.clear();
        self.compose_attachments.clear();
        self.draft_autosaved_at = None;
    }

    fn save_draft(&mut self) {
        if self.compose_to.trim().is_empty()
            && self.compose_subject.trim().is_empty()
            && self.compose_body.trim().is_empty()
        {
            self.set_status("Cannot save a completely empty draft", true);
            return;
        }
        self.record_undo();
        let today = today_ymd();
        let msg = MailMessage {
            folder: "Drafts".into(),
            from: "you@local".into(),
            to: self.compose_to.trim().to_string(),
            subject: if self.compose_subject.trim().is_empty() {
                "(No subject)".into()
            } else {
                self.compose_subject.trim().to_string()
            },
            body: self.compose_body.clone(),
            date: today,
            attachments: self.compose_attachments.clone(),
            message_id: generate_message_id(),
            in_reply_to: self.compose_in_reply_to.clone(),
            read: true,
            starred: false,
        };
        let new_idx = if let Some(ei) = self.editing_draft_idx
            && ei < self.store.messages.len()
        {
            self.store.messages[ei] = msg;
            ei
        } else {
            self.store.messages.push(msg);
            self.store.messages.len() - 1
        };
        self.clear_compose();
        self.folder = "Drafts".into();
        self.sel_msg = Some(new_idx);
        self.set_status("Saved to local Drafts", false);
    }

    fn queue_outbox(&mut self) {
        if let Err(err) = validate_compose(&self.compose_to, &self.compose_subject) {
            self.set_status(err, true);
            return;
        }
        self.record_undo();
        let today = today_ymd();
        let msg = MailMessage {
            folder: "Outbox (Queued)".into(),
            from: "you@local".into(),
            to: self.compose_to.trim().to_string(),
            subject: self.compose_subject.trim().to_string(),
            body: self.compose_body.clone(),
            date: today,
            attachments: self.compose_attachments.clone(),
            message_id: generate_message_id(),
            in_reply_to: self.compose_in_reply_to.clone(),
            read: true,
            starred: false,
        };
        if let Some(ei) = self.editing_draft_idx
            && ei < self.store.messages.len()
        {
            self.store.messages.remove(ei);
        }
        self.store.messages.push(msg);
        let new_idx = self.store.messages.len() - 1;
        self.clear_compose();
        self.folder = "Outbox (Queued)".into();
        self.sel_msg = Some(new_idx);
        self.set_status(
            "Queued locally in Outbox (offline-first; no network sent)",
            false,
        );
    }

    fn undo(&mut self) {
        if let Some(prev) = self.history.undo(self.store.clone()) {
            self.store = prev;
            self.dirty = self.history.is_dirty_since_save();
            self.search_index_dirty = true;
            self.validate_sel_msg();
            self.set_status("Undid last change", false);
        } else {
            self.set_status("Nothing to undo", false);
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.history.redo(self.store.clone()) {
            self.store = next;
            self.dirty = self.history.is_dirty_since_save();
            self.search_index_dirty = true;
            self.validate_sel_msg();
            self.set_status("Redid change", false);
        } else {
            self.set_status("Nothing to redo", false);
        }
    }

    fn open_store_dialog(&mut self) {
        if let Some(p) = pick_open_file("Vellum Mail", &["vmal", "json"]) {
            match read_json::<MailStore>(&p) {
                Ok(st) => {
                    self.store = st;
                    self.history.clear();
                    self.history.mark_saved();
                    self.current_path = Some(p.clone());
                    self.dirty = false;
                    self.search_index_dirty = true;
                    self.sel_msg = None;
                    self.editing_draft_idx = None;
                    self.validate_sel_msg();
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

    fn save_store(&mut self, force_dialog: bool) {
        let target = if force_dialog || self.current_path.is_none() {
            pick_save_file("Vellum Mail", &["vmal"], "mailbox.vmal")
        } else {
            self.current_path.clone()
        };
        if let Some(p) = target {
            match atomic_write_json(&p, &self.store, self.prefs.max_backups) {
                Ok(()) => {
                    self.current_path = Some(p.clone());
                    self.history.mark_saved();
                    self.dirty = false;
                    self.prefs.add_recent_file(&p);
                    if let Err(e) = self.prefs.save() {
                        self.set_status(
                            format!("Saved locally: {} (prefs warning: {e})", p.display()),
                            false,
                        );
                    } else {
                        self.set_status(format!("Saved locally: {}", p.display()), false);
                    }
                }
                Err(e) => self.set_status(format!("Save failed: {e}"), true),
            }
        }
    }

    fn import_eml_dialog(&mut self) {
        if let Some(p) = pick_open_file("EML", &["eml"]) {
            match std::fs::read_to_string(&p) {
                Ok(raw) => {
                    let r = import_eml(&raw);
                    self.record_undo();
                    self.store
                        .messages
                        .push(MailMessage::from_email_record(r, "Inbox"));
                    self.folder = "Inbox".into();
                    self.sel_msg = Some(self.store.messages.len() - 1);
                    self.set_status(format!("Imported EML: {}", p.display()), false);
                }
                Err(e) => self.set_status(format!("EML import failed: {e}"), true),
            }
        }
    }

    fn import_mbox_dialog(&mut self) {
        if let Some(p) = pick_open_file("MBOX", &["mbox"]) {
            match std::fs::read_to_string(&p) {
                Ok(raw) => {
                    let imported = import_mbox(&raw);
                    let n = imported.len();
                    if n == 0 {
                        self.set_status("No messages found in MBOX file", true);
                        return;
                    }
                    self.record_undo();
                    for r in imported {
                        self.store
                            .messages
                            .push(MailMessage::from_email_record(r, "Archive"));
                    }
                    self.folder = "Archive".into();
                    self.sel_msg = Some(self.store.messages.len() - 1);
                    self.set_status(format!("Imported {n} message(s) from MBOX"), false);
                }
                Err(e) => self.set_status(format!("MBOX import failed: {e}"), true),
            }
        }
    }

    fn export_selected_eml_dialog(&mut self) {
        let Some(idx) = self.sel_msg else {
            self.set_status("No message selected to export", true);
            return;
        };
        let Some(m) = self.store.messages.get(idx) else {
            self.set_status("Selected message is invalid", true);
            return;
        };
        if let Some(p) = pick_save_file("EML", &["eml"], "message.eml") {
            let data = export_eml(&m.to_email_record());
            match std::fs::write(&p, data) {
                Ok(()) => self.set_status(format!("Exported EML: {}", p.display()), false),
                Err(e) => self.set_status(format!("EML export failed: {e}"), true),
            }
        }
    }

    fn export_all_mbox_dialog(&mut self) {
        if let Some(p) = pick_save_file("MBOX", &["mbox"], "archive.mbox") {
            let data = export_mbox(&self.store.to_email_records());
            match std::fs::write(&p, data) {
                Ok(()) => self.set_status(format!("Exported MBOX: {}", p.display()), false),
                Err(e) => self.set_status(format!("MBOX export failed: {e}"), true),
            }
        }
    }

    fn export_contacts_vcf_dialog(&mut self) {
        if let Some(p) = pick_save_file("vCard", &["vcf"], "contacts.vcf") {
            let data = mail_ops::export_contacts_vcard(&self.store.contacts);
            match std::fs::write(&p, data) {
                Ok(()) => self.set_status(format!("Exported vCard: {}", p.display()), false),
                Err(e) => self.set_status(format!("vCard export failed: {e}"), true),
            }
        }
    }

    fn import_contacts_vcf_dialog(&mut self) {
        if let Some(p) = pick_open_file("vCard", &["vcf"]) {
            match std::fs::read_to_string(&p) {
                Ok(raw) => {
                    let imported = mail_ops::import_contacts_vcard(&raw);
                    let count = imported.len();
                    if count == 0 {
                        self.set_status("No contacts found in vCard file", true);
                        return;
                    }
                    self.record_undo();
                    self.store.contacts.extend(imported);
                    self.set_status(
                        format!("Imported {count} contact(s) from {}", p.display()),
                        false,
                    );
                }
                Err(e) => self.set_status(format!("vCard import failed: {e}"), true),
            }
        }
    }

    fn export_events_ics_dialog(&mut self) {
        if let Some(p) = pick_save_file("iCalendar", &["ics"], "calendar.ics") {
            let rec_events: Vec<mail_ops::RecurringEvent> = self
                .store
                .events
                .iter()
                .enumerate()
                .map(|(i, ev)| mail_ops::RecurringEvent {
                    id: format!("ev-{i}"),
                    title: ev.title.clone(),
                    start_date: ev.date.clone(),
                    time: ev.time.clone(),
                    duration_mins: ev.duration_mins,
                    reminder_minutes_before: 15,
                    recurrence: None,
                })
                .collect();
            let data = mail_ops::export_events_ics(&rec_events);
            match std::fs::write(&p, data) {
                Ok(()) => self.set_status(format!("Exported iCal: {}", p.display()), false),
                Err(e) => self.set_status(format!("iCal export failed: {e}"), true),
            }
        }
    }

    fn import_events_ics_dialog(&mut self) {
        if let Some(p) = pick_open_file("iCalendar", &["ics"]) {
            match std::fs::read_to_string(&p) {
                Ok(raw) => {
                    let imported = mail_ops::import_events_ics(&raw);
                    let count = imported.len();
                    if count == 0 {
                        self.set_status("No events found in iCal file", true);
                        return;
                    }
                    self.record_undo();
                    for ev in imported {
                        self.store.events.push(CalEvent {
                            date: ev.start_date,
                            time: ev.time,
                            title: ev.title,
                            duration_mins: ev.duration_mins,
                        });
                    }
                    self.set_status(
                        format!("Imported {count} event(s) from {}", p.display()),
                        false,
                    );
                }
                Err(e) => self.set_status(format!("iCal import failed: {e}"), true),
            }
        }
    }

    fn run_mail_rules(&mut self) {
        if self.rules.is_empty() {
            self.set_status("No mail rules configured", false);
            return;
        }
        let mut matched = 0usize;
        let mut moved = 0usize;
        let mut marked_read = 0usize;
        let mut flagged = 0usize;
        let mut deleted = 0usize;

        let mut outcomes: Vec<(usize, mail_ops::RuleOutcome)> = Vec::new();
        for (i, m) in self.store.messages.iter().enumerate() {
            if m.folder != "Inbox" {
                continue;
            }
            let view = mail_ops::RuleMessageView {
                from: &m.from,
                to: &m.to,
                subject: &m.subject,
                body: &m.body,
                has_attachment: !m.attachments.is_empty(),
            };
            let outcome = mail_ops::evaluate_rules(&self.rules, &view);
            if !outcome.matched_rule_ids.is_empty() {
                outcomes.push((i, outcome));
            }
        }

        if outcomes.is_empty() {
            self.set_status("Rules evaluated: 0 Inbox message(s) matched", false);
            return;
        }

        self.record_undo();
        let mut to_delete = Vec::new();
        for (i, outcome) in outcomes {
            matched += 1;
            if outcome.delete {
                to_delete.push(i);
                continue;
            }
            if let Some(m) = self.store.messages.get_mut(i) {
                if let Some(folder) = outcome.move_to_folder
                    && m.folder != folder
                {
                    m.folder = folder;
                    moved += 1;
                }
                if outcome.mark_read && !m.read {
                    m.read = true;
                    marked_read += 1;
                }
                if outcome.flag && !m.starred {
                    m.starred = true;
                    flagged += 1;
                }
            }
        }
        to_delete.sort_unstable();
        to_delete.reverse();
        for idx in to_delete {
            self.store.messages.remove(idx);
            deleted += 1;
        }
        self.validate_sel_msg();
        self.set_status(
            format!(
                "Rules matched {matched} message(s): {moved} moved, {marked_read} read, {flagged} starred, {deleted} deleted"
            ),
            false,
        );
    }
}

impl eframe::App for MailApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(14, 116, 144);
        let ctx = ui.ctx().clone();
        let today = today_ymd();

        // Shortcuts
        let (do_save, do_save_as, do_open, do_undo, do_redo, do_find) = ctx.input(|i| {
            let cmd = i.modifiers.command;
            let shift = i.modifiers.shift;
            (
                cmd && !shift && i.key_pressed(egui::Key::S),
                cmd && shift && i.key_pressed(egui::Key::S),
                cmd && i.key_pressed(egui::Key::O),
                cmd && !shift && i.key_pressed(egui::Key::Z),
                (cmd && i.key_pressed(egui::Key::Y))
                    || (cmd && shift && i.key_pressed(egui::Key::Z)),
                cmd && i.key_pressed(egui::Key::F),
            )
        });
        if do_save_as {
            self.save_store(true);
        } else if do_save {
            self.save_store(false);
        }
        if do_open {
            self.open_store_dialog();
        }
        if do_undo {
            self.undo();
        }
        if do_redo {
            self.redo();
        }
        if do_find {
            self.tab = 0;
            self.focus_search = true;
        }

        let cmds = [
            ("Open .vmal...", "Ctrl+O"),
            ("Save .vmal", "Ctrl+S"),
            ("Save As .vmal...", "Ctrl+Shift+S"),
            ("Import .eml...", ""),
            ("Import .mbox...", ""),
            ("Export Selected .eml...", ""),
            ("Export All .mbox...", ""),
            ("Import Contacts (.vcf)...", ""),
            ("Export Contacts (.vcf)...", ""),
            ("Import Calendar (.ics)...", ""),
            ("Export Calendar (.ics)...", ""),
            ("Run Mail Rules", ""),
            ("Sync Settings...", ""),
            ("Undo", "Ctrl+Z"),
            ("Redo", "Ctrl+Y"),
            ("Search Mail", "Ctrl+F"),
            ("Go to Calendar", ""),
            ("Go to Contacts", ""),
            ("Go to Tasks", ""),
        ];
        if let Some(idx) =
            draw_command_palette(&ctx, &mut self.palette_open, &mut self.palette_query, &cmds)
        {
            match idx {
                0 => self.open_store_dialog(),
                1 => self.save_store(false),
                2 => self.save_store(true),
                3 => self.import_eml_dialog(),
                4 => self.import_mbox_dialog(),
                5 => self.export_selected_eml_dialog(),
                6 => self.export_all_mbox_dialog(),
                7 => self.import_contacts_vcf_dialog(),
                8 => self.export_contacts_vcf_dialog(),
                9 => self.import_events_ics_dialog(),
                10 => self.export_events_ics_dialog(),
                11 => self.run_mail_rules(),
                12 => self.sync_dialog_open = true,
                13 => self.undo(),
                14 => self.redo(),
                15 => {
                    self.tab = 0;
                    self.focus_search = true;
                }
                16 => self.tab = 1,
                17 => self.tab = 2,
                18 => self.tab = 3,
                _ => {}
            }
        }

        if self.sync_dialog_open {
            let mut open = self.sync_dialog_open;
            egui::Window::new("Optional Sync Settings")
                .open(&mut open)
                .resizable(false)
                .default_width(380.0)
                .show(&ctx, |ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(14, 116, 144),
                        "Offline-only by default; telemetry disabled.",
                    );
                    ui.weak("Vellum Mail makes zero automatic background network connections.");
                    ui.separator();
                    ui.checkbox(
                        &mut self.sync_cfg.enabled,
                        "Enable optional manual sync config",
                    );
                    ui.add_enabled_ui(self.sync_cfg.enabled, |ui| {
                        egui::Grid::new("mail_sync_cfg_grid")
                            .num_columns(2)
                            .spacing([8.0, 4.0])
                            .show(ui, |ui| {
                                ui.label("IMAP Host:");
                                ui.text_edit_singleline(&mut self.sync_cfg.imap_host);
                                ui.end_row();
                                ui.label("IMAP Port:");
                                ui.add(
                                    egui::DragValue::new(&mut self.sync_cfg.imap_port)
                                        .range(0..=65535),
                                );
                                ui.end_row();
                                ui.label("SMTP Host:");
                                ui.text_edit_singleline(&mut self.sync_cfg.smtp_host);
                                ui.end_row();
                                ui.label("SMTP Port:");
                                ui.add(
                                    egui::DragValue::new(&mut self.sync_cfg.smtp_port)
                                        .range(0..=65535),
                                );
                                ui.end_row();
                                ui.label("Username:");
                                ui.text_edit_singleline(&mut self.sync_cfg.username);
                                ui.end_row();
                                ui.label("Security:");
                                egui::ComboBox::from_id_salt("sync_sec_mode")
                                    .selected_text(match self.sync_cfg.security_mode {
                                        mail_ops::SecurityMode::TlsRequired => "TLS Required",
                                        mail_ops::SecurityMode::StartTls => "STARTTLS",
                                    })
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut self.sync_cfg.security_mode,
                                            mail_ops::SecurityMode::TlsRequired,
                                            "TLS Required",
                                        );
                                        ui.selectable_value(
                                            &mut self.sync_cfg.security_mode,
                                            mail_ops::SecurityMode::StartTls,
                                            "STARTTLS",
                                        );
                                    });
                                ui.end_row();
                            });
                    });
                    ui.separator();
                    ui.add_enabled(
                        false,
                        egui::Checkbox::new(
                            &mut self.sync_cfg.telemetry_enabled,
                            "Telemetry (always disabled)",
                        ),
                    );
                    ui.add_enabled(
                        false,
                        egui::Checkbox::new(
                            &mut self.sync_cfg.auto_connect,
                            "Auto-connect (always disabled)",
                        ),
                    );
                    if !self.sync_validation_errors.is_empty() {
                        ui.separator();
                        let err_col = egui::Color32::from_rgb(225, 29, 72);
                        for err in &self.sync_validation_errors {
                            ui.colored_label(err_col, format!("• {err}"));
                        }
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Validate Settings").clicked() {
                            match mail_ops::validate_sync_config(&self.sync_cfg) {
                                Ok(()) => {
                                    self.sync_validation_errors.clear();
                                    let msg = if self.sync_cfg.enabled {
                                        "Sync config valid (manual only; offline-safe)"
                                    } else {
                                        "Sync disabled — Offline-only mode active"
                                    };
                                    self.set_status(msg, false);
                                }
                                Err(errs) => {
                                    self.sync_validation_errors = errs;
                                    self.set_status("Sync config validation failed", true);
                                }
                            }
                        }
                    });
                });
            self.sync_dialog_open = open;
        }

        egui::Panel::top("mail_top").show(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Mail",
                "Local Mailbox",
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vmal... (Ctrl+O)").clicked() {
                        self.open_store_dialog();
                        ui.close();
                    }
                    if ui.button("Save .vmal (Ctrl+S)").clicked() {
                        self.save_store(false);
                        ui.close();
                    }
                    if ui.button("Save As .vmal...").clicked() {
                        self.save_store(true);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Import .eml...").clicked() {
                        self.import_eml_dialog();
                        ui.close();
                    }
                    if ui.button("Import .mbox...").clicked() {
                        self.import_mbox_dialog();
                        ui.close();
                    }
                    if ui.button("Export Selected .eml...").clicked() {
                        self.export_selected_eml_dialog();
                        ui.close();
                    }
                    if ui.button("Export All .mbox...").clicked() {
                        self.export_all_mbox_dialog();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Import Contacts (.vcf)...").clicked() {
                        self.import_contacts_vcf_dialog();
                        ui.close();
                    }
                    if ui.button("Export Contacts (.vcf)...").clicked() {
                        self.export_contacts_vcf_dialog();
                        ui.close();
                    }
                    if ui.button("Import Calendar (.ics)...").clicked() {
                        self.import_events_ics_dialog();
                        ui.close();
                    }
                    if ui.button("Export Calendar (.ics)...").clicked() {
                        self.export_events_ics_dialog();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Sync Settings...").clicked() {
                        self.sync_dialog_open = true;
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
                ui.selectable_value(&mut self.tab, 0, "Mail");
                ui.selectable_value(&mut self.tab, 1, "Calendar");
                ui.selectable_value(&mut self.tab, 2, "Contacts");
                ui.selectable_value(&mut self.tab, 3, "Tasks");

                let (open_tasks, overdue_tasks) = self.store.task_counts(&today);
                if overdue_tasks > 0 {
                    ui.colored_label(
                        egui::Color32::from_rgb(225, 29, 72),
                        format!("{overdue_tasks} overdue / {open_tasks} open"),
                    );
                } else if open_tasks > 0 {
                    ui.colored_label(
                        egui::Color32::from_rgb(217, 119, 6),
                        format!("{open_tasks} open"),
                    );
                }
                if ui.small_button("Palette (Ctrl+K)").clicked() {
                    self.palette_open = true;
                    self.palette_query.clear();
                }
            });
        });

        egui::Panel::bottom("mail_bottom").show(ui, |ui| {
            let unread_inbox = self
                .store
                .messages
                .iter()
                .filter(|m| m.folder == "Inbox" && !m.read)
                .count();
            let left = if self.status_is_error {
                format!("Error: {}", self.status)
            } else {
                self.status.clone()
            };
            draw_status_bar(
                ui,
                &left,
                &format!(
                    "{} msgs ({} unread) | {} events | {} contacts",
                    self.store.messages.len(),
                    unread_inbox,
                    self.store.events.len(),
                    self.store.contacts.len()
                ),
            );
        });

        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            0 => {
                ui.horizontal_wrapped(|ui| {
                    for &f in FOLDERS {
                        let count = self.store.messages.iter().filter(|m| m.folder == f).count();
                        if ui
                            .selectable_label(self.folder == f, format!("{f} ({count})"))
                            .clicked()
                        {
                            self.folder = f.into();
                            self.search.clear();
                            self.validate_sel_msg();
                        }
                    }
                    let sr = ui.add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Search all folders (Ctrl+F)...")
                            .desired_width(210.0),
                    );
                    if self.focus_search {
                        sr.request_focus();
                        self.focus_search = false;
                    }
                    if sr.changed() {
                        self.validate_sel_msg();
                    }
                    if !self.search.is_empty() && ui.small_button("Clear").clicked() {
                        self.search.clear();
                        self.validate_sel_msg();
                    }
                    ui.separator();
                    ui.checkbox(&mut self.thread_view, "Threaded");
                    if ui.small_button("Run Rules").clicked() {
                        self.run_mail_rules();
                    }
                    if ui
                        .selectable_label(self.show_rules_panel, "Rules")
                        .clicked()
                    {
                        self.show_rules_panel = !self.show_rules_panel;
                    }
                    if ui.small_button("Sync...").clicked() {
                        self.sync_dialog_open = true;
                    }
                });

                if self.show_rules_panel {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(format!("Automated Rules ({})", self.rules.len()));
                            if ui.small_button("Run Rules on Inbox").clicked() {
                                self.run_mail_rules();
                            }
                        });
                        let mut del_rule = None;
                        for (ri, rule) in self.rules.iter_mut().enumerate() {
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut rule.enabled, &rule.name);
                                if ui.small_button("Delete").clicked() {
                                    del_rule = Some(ri);
                                }
                            });
                        }
                        if let Some(ri) = del_rule {
                            self.rules.remove(ri);
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.new_rule_name)
                                    .hint_text("Rule name")
                                    .desired_width(120.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.new_rule_from)
                                    .hint_text("From contains")
                                    .desired_width(120.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.new_rule_subject)
                                    .hint_text("Subject contains")
                                    .desired_width(120.0),
                            );
                            ui.label("Move to:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.new_rule_folder)
                                    .hint_text("Archive")
                                    .desired_width(90.0),
                            );
                            if ui.small_button("+ Add Rule").clicked() {
                                let name = self.new_rule_name.trim().to_string();
                                let from_c = self.new_rule_from.trim().to_string();
                                let subj_c = self.new_rule_subject.trim().to_string();
                                if name.is_empty() || (from_c.is_empty() && subj_c.is_empty()) {
                                    self.set_status(
                                        "Rule needs a name and From or Subject filter",
                                        true,
                                    );
                                } else {
                                    let mut conds = Vec::new();
                                    if !from_c.is_empty() {
                                        conds.push(mail_ops::RuleCondition::FromContains(from_c));
                                    }
                                    if !subj_c.is_empty() {
                                        conds
                                            .push(mail_ops::RuleCondition::SubjectContains(subj_c));
                                    }
                                    let condition = if conds.len() == 1 {
                                        conds.pop().unwrap()
                                    } else {
                                        mail_ops::RuleCondition::All(conds)
                                    };
                                    let dest = if self.new_rule_folder.trim().is_empty() {
                                        "Archive".into()
                                    } else {
                                        self.new_rule_folder.trim().to_string()
                                    };
                                    self.rules.push(mail_ops::MailRule {
                                        id: format!("rule-{}", next_id()),
                                        name,
                                        enabled: true,
                                        stop_processing: false,
                                        condition,
                                        actions: vec![
                                            mail_ops::RuleAction::MoveToFolder(dest),
                                            mail_ops::RuleAction::MarkRead,
                                        ],
                                    });
                                    self.new_rule_name.clear();
                                    self.new_rule_from.clear();
                                    self.new_rule_subject.clear();
                                    self.set_status("Added mail rule", false);
                                }
                            }
                        });
                    });
                }

                if self.folder == "Outbox (Queued)" && self.search.trim().is_empty() {
                    ui.colored_label(
                        egui::Color32::from_rgb(14, 116, 144),
                        "Offline-first: queued locally; no background network calls",
                    );
                }
                ui.separator();

                let visible = self.visible_message_indices();
                let searching = !self.search.trim().is_empty();
                let thread_counts = self.store.thread_counts();

                egui::ScrollArea::vertical()
                    .id_salt("mail_tab_scroll")
                    .show(ui, |ui| {
                        // Message list
                        egui::ScrollArea::vertical()
                            .id_salt("mail_list_scroll")
                            .max_height(175.0)
                            .show(ui, |ui| {
                                if visible.is_empty() {
                                    ui.weak(if searching {
                                        "No messages matched your search."
                                    } else {
                                        "This folder is empty."
                                    });
                                }
                                if self.thread_view && !searching && !visible.is_empty() {
                                    let thread_msgs: Vec<mail_ops::ThreadMessage> = visible
                                        .iter()
                                        .map(|row| {
                                            let m = &self.store.messages[row.msg_idx];
                                            mail_ops::ThreadMessage {
                                                id: m.message_id.clone(),
                                                from: m.from.clone(),
                                                to: m.to.clone(),
                                                subject: m.subject.clone(),
                                                date: m.date.clone(),
                                                in_reply_to: m.in_reply_to.clone(),
                                                references: Vec::new(),
                                                read: m.read,
                                                folder: m.folder.clone(),
                                            }
                                        })
                                        .collect();
                                    let threads = mail_ops::build_conversation_threads(
                                        &thread_msgs,
                                        &self.collapsed_threads,
                                    );
                                    for thread in &threads {
                                        let flat = mail_ops::flatten_visible_thread_nodes(thread);
                                        for (local_idx, depth, is_collapsed) in flat {
                                            let msg_idx = visible[local_idx].msg_idx;
                                            let m = &self.store.messages[msg_idx];
                                            let star = if m.starred { "★ " } else { "" };
                                            let unread_mark = if !m.read { "● " } else { "" };
                                            let badge = if depth == 0 && thread.total_messages > 1 {
                                                format!(
                                                    " [{} msgs, {} unread]",
                                                    thread.total_messages, thread.unread_count
                                                )
                                            } else {
                                                String::new()
                                            };
                                            ui.horizontal(|ui| {
                                                if depth > 0 {
                                                    ui.add_space(depth as f32 * 18.0);
                                                }
                                                if depth == 0
                                                    && thread.total_messages > 1
                                                    && !m.message_id.is_empty()
                                                {
                                                    let caret = if is_collapsed { "▸" } else { "▾" };
                                                    if ui.small_button(caret).clicked() {
                                                        if is_collapsed {
                                                            self.collapsed_threads
                                                                .remove(&m.message_id);
                                                        } else {
                                                            self.collapsed_threads
                                                                .insert(m.message_id.clone());
                                                        }
                                                    }
                                                }
                                                let label = format!(
                                                    "{unread_mark}{star}{} — {} ({}){badge}",
                                                    m.subject, m.from, m.date
                                                );
                                                if ui
                                                    .selectable_label(
                                                        self.sel_msg == Some(msg_idx),
                                                        label,
                                                    )
                                                    .clicked()
                                                {
                                                    self.sel_msg = Some(msg_idx);
                                                }
                                            });
                                        }
                                    }
                                } else {
                                    for row in &visible {
                                        let m = &self.store.messages[row.msg_idx];
                                        let star = if m.starred { "★ " } else { "" };
                                        let unread_mark = if !m.read { "● " } else { "" };
                                        let folder_badge = if searching {
                                            format!("[{}] ", row.folder)
                                        } else {
                                            String::new()
                                        };
                                        let thread_badge = MailStore::thread_key_for(m)
                                            .and_then(|k| thread_counts.get(k))
                                            .filter(|&&n| n > 1)
                                            .map(|n| format!(" [Thread:{n}]"))
                                            .unwrap_or_default();
                                        let label = format!(
                                            "{unread_mark}{star}{folder_badge}{} — {} ({}){thread_badge}",
                                            m.subject, m.from, m.date
                                        );
                                        if ui
                                            .selectable_label(
                                                self.sel_msg == Some(row.msg_idx),
                                                label,
                                            )
                                            .clicked()
                                        {
                                            self.sel_msg = Some(row.msg_idx);
                                        }
                                        if searching && !row.snippet.is_empty() {
                                            ui.weak(format!("    {}", row.snippet));
                                        }
                                    }
                                }
                            });

                        // Selected message detail + actions
                        if let Some(sel_idx) = self.sel_msg
                            && sel_idx < self.store.messages.len()
                        {
                            ui.separator();
                            let (
                                msg_subject,
                                msg_from,
                                msg_to,
                                msg_date,
                                msg_folder,
                                msg_body,
                                msg_atts,
                                msg_read,
                                msg_starred,
                                thread_key,
                            ) = {
                                let m = &self.store.messages[sel_idx];
                                (
                                    m.subject.clone(),
                                    m.from.clone(),
                                    m.to.clone(),
                                    m.date.clone(),
                                    m.folder.clone(),
                                    m.body.clone(),
                                    m.attachments.clone(),
                                    m.read,
                                    m.starred,
                                    MailStore::thread_key_for(m).map(str::to_string),
                                )
                            };

                            ui.horizontal_wrapped(|ui| {
                                ui.strong(&msg_subject);
                                ui.weak(format!("[{msg_folder}]"));
                            });
                            ui.small(format!(
                                "From: {msg_from}   To: {msg_to}   Date: {msg_date}"
                            ));
                            ui.horizontal_wrapped(|ui| {
                                if ui.small_button("Reply").clicked()
                                    && let Some((to, subj, body, reply_to)) =
                                        self.store.create_reply(sel_idx)
                                {
                                    self.editing_draft_idx = None;
                                    self.compose_to = to;
                                    self.compose_subject = subj;
                                    self.compose_body = body;
                                    self.compose_in_reply_to = reply_to;
                                    self.compose_attachments.clear();
                                    self.autosave_compose_snapshot();
                                    self.set_status("Reply pre-filled in Compose", false);
                                }
                                if ui.small_button("Forward").clicked()
                                    && let Some((subj, body, atts)) =
                                        self.store.create_forward(sel_idx)
                                {
                                    self.editing_draft_idx = None;
                                    self.compose_to.clear();
                                    self.compose_subject = subj;
                                    self.compose_body = body;
                                    self.compose_in_reply_to.clear();
                                    self.compose_attachments = atts;
                                    self.autosave_compose_snapshot();
                                    self.set_status("Forward pre-filled in Compose", false);
                                }
                                if msg_folder == "Drafts"
                                    && ui.small_button("Edit Draft").clicked()
                                {
                                    let d = self.store.messages[sel_idx].clone();
                                    self.editing_draft_idx = Some(sel_idx);
                                    self.compose_to = d.to;
                                    self.compose_subject = d.subject;
                                    self.compose_body = d.body;
                                    self.compose_in_reply_to = d.in_reply_to;
                                    self.compose_attachments = d.attachments;
                                    self.set_status("Loaded draft for editing", false);
                                }
                                if ui
                                    .small_button(if msg_read {
                                        "Mark Unread"
                                    } else {
                                        "Mark Read"
                                    })
                                    .clicked()
                                {
                                    self.record_undo();
                                    self.store.messages[sel_idx].read = !msg_read;
                                }
                                if ui
                                    .small_button(if msg_starred { "Unstar" } else { "Star" })
                                    .clicked()
                                {
                                    self.record_undo();
                                    self.store.messages[sel_idx].starred = !msg_starred;
                                }
                                egui::ComboBox::from_id_salt("move_folder_combo")
                                    .selected_text("Move to...")
                                    .show_ui(ui, |ui| {
                                        for &dest in FOLDERS {
                                            if dest == msg_folder {
                                                continue;
                                            }
                                            if ui.selectable_label(false, dest).clicked() {
                                                self.record_undo();
                                                self.store.messages[sel_idx].folder = dest.into();
                                                self.validate_sel_msg();
                                                self.set_status(format!("Moved to {dest}"), false);
                                            }
                                        }
                                    });
                                if ui.small_button("Delete").clicked() {
                                    self.record_undo();
                                    self.store.messages.remove(sel_idx);
                                    if self.editing_draft_idx == Some(sel_idx) {
                                        self.editing_draft_idx = None;
                                    }
                                    self.validate_sel_msg();
                                    self.set_status("Deleted message", false);
                                }
                            });
                            ui.add(
                                egui::Label::new(&msg_body)
                                    .wrap(),
                            );
                            if !msg_atts.is_empty() {
                                ui.small(format!("Attachments: {}", msg_atts.join(", ")));
                            }
                            if let Some(tk) = thread_key {
                                let related: Vec<(String, String, String)> = self
                                    .store
                                    .messages
                                    .iter()
                                    .enumerate()
                                    .filter(|(i, m)| {
                                        *i != sel_idx
                                            && MailStore::thread_key_for(m) == Some(tk.as_str())
                                    })
                                    .map(|(_, m)| {
                                        (m.subject.clone(), m.from.clone(), m.date.clone())
                                    })
                                    .collect();
                                if !related.is_empty() {
                                    ui.separator();
                                    ui.small(format!(
                                        "Related messages in thread ({}):",
                                        related.len()
                                    ));
                                    for (s, f, d) in related {
                                        ui.weak(format!("  ↩ {s} — {f} ({d})"));
                                    }
                                }
                            }
                        }

                        // Compose panel
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.heading(if self.editing_draft_idx.is_some() {
                                "Edit Draft"
                            } else {
                                "Compose (Local Draft / Outbox Queue)"
                            });
                            if let Some(ts) = &self.draft_autosaved_at {
                                ui.weak(format!("Draft autosaved locally at {ts}"));
                            }
                        });
                        if !self.compose_in_reply_to.is_empty() {
                            ui.small(format!("In-Reply-To: {}", self.compose_in_reply_to));
                        }
                        let mut compose_changed = false;
                        ui.horizontal(|ui| {
                            ui.label("To:");
                            compose_changed |= ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.compose_to)
                                        .hint_text("recipient@local")
                                        .desired_width(320.0),
                                )
                                .changed();
                        });
                        ui.horizontal(|ui| {
                            ui.label("Subject:");
                            compose_changed |= ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.compose_subject)
                                        .hint_text("Message subject")
                                        .desired_width(380.0),
                                )
                                .changed();
                        });
                        compose_changed |= ui
                            .add(
                                egui::TextEdit::multiline(&mut self.compose_body)
                                    .desired_rows(4)
                                    .desired_width(f32::INFINITY),
                            )
                            .changed();
                        if !self.compose_attachments.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                ui.small("Attachments:");
                                let mut remove_att = None;
                                for (ai, att) in self.compose_attachments.iter().enumerate() {
                                    if ui.small_button(format!("{att} ✕")).clicked() {
                                        remove_att = Some(ai);
                                    }
                                }
                                if let Some(ai) = remove_att {
                                    self.compose_attachments.remove(ai);
                                    compose_changed = true;
                                }
                            });
                        }
                        if compose_changed {
                            self.autosave_compose_snapshot();
                        }
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Save Draft").clicked() {
                                self.save_draft();
                            }
                            if ui.button("Queue in Outbox (Offline)").clicked() {
                                self.queue_outbox();
                            }
                            if ui.button("Attach File...").clicked()
                                && let Some(p) = pick_open_file(
                                    "Attachment",
                                    &[
                                        "pdf", "txt", "csv", "png", "jpg", "jpeg", "docx", "xlsx",
                                        "pptx", "zip",
                                    ],
                                )
                            {
                                let name = p
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| p.display().to_string());
                                self.compose_attachments.push(name);
                                self.autosave_compose_snapshot();
                                self.set_status(
                                    format!("Attached metadata for {}", p.display()),
                                    false,
                                );
                            }
                            if ui.small_button("Clear Compose").clicked() {
                                self.clear_compose();
                            }
                        });
                    });
            }
            1 => {
                egui::ScrollArea::vertical()
                    .id_salt("mail_cal_scroll")
                    .show(ui, |ui| {
                        let (ty, tm, td) = parse_ymd(&today).unwrap_or((2026, 12, 31));
                        let first_dow = (days_from_civil(ty, tm, 1) + 3).rem_euclid(7) as u32;
                        let dim = days_in_month(ty, tm);
                        let event_days: HashSet<u32> = self
                            .store
                            .events
                            .iter()
                            .filter_map(|ev| {
                                let (ey, em, ed) = parse_ymd(&ev.date)?;
                                (ey == ty && em == tm).then_some(ed)
                            })
                            .collect();
                        let upcoming = self
                            .store
                            .events
                            .iter()
                            .filter(|ev| ev.date.as_str() >= today.as_str())
                            .count();

                        ui.horizontal_wrapped(|ui| {
                            ui.heading(format!("Calendar — {} {ty}", month_name(tm)));
                            ui.weak(format!("{upcoming} upcoming event(s)"));
                            ui.separator();
                            if ui.small_button("Import .ics...").clicked() {
                                self.import_events_ics_dialog();
                            }
                            if ui.small_button("Export .ics...").clicked() {
                                self.export_events_ics_dialog();
                            }
                        });
                        // Mini month grid
                        egui::Grid::new("mail_mini_cal")
                            .spacing([8.0, 4.0])
                            .show(ui, |ui| {
                                for h in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] {
                                    ui.strong(h);
                                }
                                ui.end_row();
                                for _ in 0..first_dow {
                                    ui.label("");
                                }
                                let mut col = first_dow;
                                for day in 1..=dim {
                                    let mark = if event_days.contains(&day) { "•" } else { "" };
                                    let lbl = format!("{day:2}{mark}");
                                    if day == td {
                                        ui.colored_label(
                                            egui::Color32::from_rgb(14, 116, 144),
                                            lbl,
                                        );
                                    } else if event_days.contains(&day) {
                                        ui.strong(lbl);
                                    } else {
                                        ui.label(lbl);
                                    }
                                    col += 1;
                                    if col == 7 {
                                        ui.end_row();
                                        col = 0;
                                    }
                                }
                                if col != 0 {
                                    ui.end_row();
                                }
                            });
                        ui.separator();

                        ui.strong("Events");
                        let mut edit_ev = None;
                        let mut del_ev = None;
                        for (i, ev) in self.store.events.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(format!(
                                    "{} {} ({}m) — {}",
                                    ev.date, ev.time, ev.duration_mins, ev.title
                                ));
                                if ui.small_button("Edit").clicked() {
                                    edit_ev = Some(i);
                                }
                                if ui.small_button("Delete").clicked() {
                                    del_ev = Some(i);
                                }
                            });
                        }
                        if let Some(i) = edit_ev {
                            let ev = &self.store.events[i];
                            self.cal_edit_idx = Some(i);
                            self.cal_title = ev.title.clone();
                            self.cal_date = ev.date.clone();
                            self.cal_time = ev.time.clone();
                            self.cal_duration = ev.duration_mins;
                        }
                        if let Some(i) = del_ev {
                            self.record_undo();
                            self.store.events.remove(i);
                            if self.cal_edit_idx == Some(i) {
                                self.cal_edit_idx = None;
                            }
                            self.set_status("Deleted event", false);
                        }

                        ui.separator();
                        ui.strong(if self.cal_edit_idx.is_some() {
                            "Edit Event"
                        } else {
                            "Add Event"
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.cal_title)
                                    .hint_text("Event title")
                                    .desired_width(180.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.cal_date)
                                    .hint_text("YYYY-MM-DD")
                                    .desired_width(92.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.cal_time)
                                    .hint_text("HH:MM")
                                    .desired_width(60.0),
                            );
                            ui.add(
                                egui::DragValue::new(&mut self.cal_duration)
                                    .range(5..=720)
                                    .suffix("m"),
                            );
                            if ui
                                .button(if self.cal_edit_idx.is_some() {
                                    "Save Event"
                                } else {
                                    "+ Add Event"
                                })
                                .clicked()
                            {
                                if self.cal_title.trim().is_empty() {
                                    self.set_status("Event title is required", true);
                                } else if parse_ymd(&self.cal_date).is_none() {
                                    self.set_status("Event date must be YYYY-MM-DD", true);
                                } else {
                                    self.record_undo();
                                    let ev = CalEvent {
                                        date: self.cal_date.trim().to_string(),
                                        time: self.cal_time.trim().to_string(),
                                        title: self.cal_title.trim().to_string(),
                                        duration_mins: self.cal_duration,
                                    };
                                    if let Some(ei) = self.cal_edit_idx
                                        && ei < self.store.events.len()
                                    {
                                        self.store.events[ei] = ev;
                                        self.set_status("Updated event", false);
                                    } else {
                                        self.store.events.push(ev);
                                        self.set_status("Added event", false);
                                    }
                                    self.cal_edit_idx = None;
                                    self.cal_title.clear();
                                }
                            }
                            if self.cal_edit_idx.is_some() && ui.small_button("Cancel").clicked() {
                                self.cal_edit_idx = None;
                                self.cal_title.clear();
                            }
                        });
                    });
            }
            2 => {
                egui::ScrollArea::vertical()
                    .id_salt("mail_contacts_scroll")
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.heading("Contacts");
                            ui.separator();
                            if ui.small_button("Import .vcf...").clicked() {
                                self.import_contacts_vcf_dialog();
                            }
                            if ui.small_button("Export .vcf...").clicked() {
                                self.export_contacts_vcf_dialog();
                            }
                        });
                        let mut edit_c = None;
                        let mut del_c = None;
                        for (i, c) in self.store.contacts.iter().enumerate() {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(format!(
                                    "{}  <{}>  {}  ({})",
                                    c.name, c.email, c.phone, c.org
                                ));
                                if ui.small_button("Edit").clicked() {
                                    edit_c = Some(i);
                                }
                                if ui.small_button("Delete").clicked() {
                                    del_c = Some(i);
                                }
                            });
                        }
                        if let Some(i) = edit_c {
                            let c = &self.store.contacts[i];
                            self.contact_edit_idx = Some(i);
                            self.contact_name = c.name.clone();
                            self.contact_email = c.email.clone();
                            self.contact_phone = c.phone.clone();
                            self.contact_org = c.org.clone();
                        }
                        if let Some(i) = del_c {
                            self.record_undo();
                            self.store.contacts.remove(i);
                            if self.contact_edit_idx == Some(i) {
                                self.contact_edit_idx = None;
                            }
                            self.set_status("Deleted contact", false);
                        }

                        ui.separator();
                        ui.strong(if self.contact_edit_idx.is_some() {
                            "Edit Contact"
                        } else {
                            "Add Contact"
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.contact_name)
                                    .hint_text("Name")
                                    .desired_width(140.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.contact_email)
                                    .hint_text("Email")
                                    .desired_width(170.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.contact_phone)
                                    .hint_text("Phone")
                                    .desired_width(120.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.contact_org)
                                    .hint_text("Organization")
                                    .desired_width(140.0),
                            );
                            if ui
                                .button(if self.contact_edit_idx.is_some() {
                                    "Save Contact"
                                } else {
                                    "+ Add Contact"
                                })
                                .clicked()
                            {
                                if self.contact_name.trim().is_empty() {
                                    self.set_status("Contact name is required", true);
                                } else {
                                    self.record_undo();
                                    let email = if self.contact_email.trim().is_empty() {
                                        format!(
                                            "{}@example.local",
                                            self.contact_name
                                                .trim()
                                                .to_lowercase()
                                                .replace(' ', ".")
                                        )
                                    } else {
                                        self.contact_email.trim().to_string()
                                    };
                                    let c = Contact {
                                        name: self.contact_name.trim().to_string(),
                                        email,
                                        phone: self.contact_phone.trim().to_string(),
                                        org: self.contact_org.trim().to_string(),
                                    };
                                    if let Some(ei) = self.contact_edit_idx
                                        && ei < self.store.contacts.len()
                                    {
                                        self.store.contacts[ei] = c;
                                        self.set_status("Updated contact", false);
                                    } else {
                                        self.store.contacts.push(c);
                                        self.set_status("Added contact", false);
                                    }
                                    self.contact_edit_idx = None;
                                    self.contact_name.clear();
                                    self.contact_email.clear();
                                    self.contact_phone.clear();
                                    self.contact_org.clear();
                                }
                            }
                            if self.contact_edit_idx.is_some()
                                && ui.small_button("Cancel").clicked()
                            {
                                self.contact_edit_idx = None;
                                self.contact_name.clear();
                                self.contact_email.clear();
                                self.contact_phone.clear();
                                self.contact_org.clear();
                            }
                        });
                    });
            }
            _ => {
                egui::ScrollArea::vertical()
                    .id_salt("mail_tasks_scroll")
                    .show(ui, |ui| {
                        let (open, overdue) = self.store.task_counts(&today);
                        ui.horizontal(|ui| {
                            ui.heading("Tasks & Reminders");
                            if overdue > 0 {
                                ui.colored_label(
                                    egui::Color32::from_rgb(225, 29, 72),
                                    format!("{overdue} overdue"),
                                );
                            }
                            ui.weak(format!("{open} open"));
                        });
                        let mut edit_t = None;
                        let mut del_t = None;
                        let mut toggled = false;
                        for (i, t) in self.store.tasks.iter_mut().enumerate() {
                            let is_overdue =
                                !t.done && parse_ymd(&t.due).is_some() && t.due.as_str() < today.as_str();
                            ui.horizontal(|ui| {
                                if ui
                                    .checkbox(&mut t.done, format!("{} (due {})", t.title, t.due))
                                    .changed()
                                {
                                    toggled = true;
                                }
                                if is_overdue {
                                    ui.colored_label(
                                        egui::Color32::from_rgb(225, 29, 72),
                                        "OVERDUE",
                                    );
                                }
                                if ui.small_button("Edit").clicked() {
                                    edit_t = Some(i);
                                }
                                if ui.small_button("Delete").clicked() {
                                    del_t = Some(i);
                                }
                            });
                        }
                        if toggled {
                            self.dirty = true;
                        }
                        if let Some(i) = edit_t {
                            let t = &self.store.tasks[i];
                            self.task_edit_idx = Some(i);
                            self.task_title = t.title.clone();
                            self.task_due = t.due.clone();
                        }
                        if let Some(i) = del_t {
                            self.record_undo();
                            self.store.tasks.remove(i);
                            if self.task_edit_idx == Some(i) {
                                self.task_edit_idx = None;
                            }
                            self.set_status("Deleted task", false);
                        }

                        ui.separator();
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.task_title)
                                    .hint_text("Task description...")
                                    .desired_width(220.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.task_due)
                                    .hint_text("YYYY-MM-DD")
                                    .desired_width(92.0),
                            );
                            if ui
                                .button(if self.task_edit_idx.is_some() {
                                    "Save Task"
                                } else {
                                    "+ Add Task"
                                })
                                .clicked()
                            {
                                if self.task_title.trim().is_empty() {
                                    self.set_status("Task title is required", true);
                                } else if parse_ymd(&self.task_due).is_none() {
                                    self.set_status("Due date must be YYYY-MM-DD", true);
                                } else {
                                    self.record_undo();
                                    let item = TaskItem {
                                        done: self
                                            .task_edit_idx
                                            .and_then(|ei| self.store.tasks.get(ei))
                                            .is_some_and(|t| t.done),
                                        due: self.task_due.trim().to_string(),
                                        title: self.task_title.trim().to_string(),
                                    };
                                    if let Some(ei) = self.task_edit_idx
                                        && ei < self.store.tasks.len()
                                    {
                                        self.store.tasks[ei] = item;
                                        self.set_status("Updated task", false);
                                    } else {
                                        self.store.tasks.push(item);
                                        self.set_status("Added task", false);
                                    }
                                    self.task_edit_idx = None;
                                    self.task_title.clear();
                                }
                            }
                            if self.task_edit_idx.is_some() && ui.small_button("Cancel").clicked() {
                                self.task_edit_idx = None;
                                self.task_title.clear();
                            }
                        });
                    });
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Mail — Offline Mail, Calendar & Tasks",
        [1140.0, 740.0],
        |cc| Box::new(MailApp::new(cc)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_and_reply_threading_preserves_in_reply_to() {
        let mut store = MailStore::sample();
        let (to, subj, body, reply_to) = store.create_reply(0).unwrap();
        assert_eq!(to, "team@local");
        assert!(subj.starts_with("Re: "));
        assert!(body.contains("> "));
        assert_eq!(reply_to, "<welcome-1@local>");

        store.messages.push(MailMessage {
            folder: "Outbox (Queued)".into(),
            from: "you@local".into(),
            to,
            subject: subj,
            body,
            date: today_ymd(),
            attachments: vec![],
            message_id: "<reply-1@local>".into(),
            in_reply_to: reply_to.clone(),
            read: true,
            starred: false,
        });
        let counts = store.thread_counts();
        assert_eq!(counts.get(&reply_to), Some(&2));
    }

    #[test]
    fn search_across_folders_includes_folder_badge_and_snippet() {
        let mut store = MailStore::sample();
        store.messages.push(MailMessage {
            folder: "Archive".into(),
            from: "ops@local".into(),
            to: "you@local".into(),
            subject: "Quarterly Report".into(),
            body: "Detailed offline budget reconciliation for Q4 milestone review.".into(),
            date: today_ymd(),
            attachments: vec![],
            message_id: "<arch-1@local>".into(),
            in_reply_to: String::new(),
            read: true,
            starred: false,
        });
        let idx = store.build_search_index();
        let hits = store.search_messages(&idx, "reconciliation");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].folder, "Archive");
        assert!(hits[0].snippet.contains("reconciliation"));
    }

    #[test]
    fn compose_validation_rejects_empty_fields() {
        assert!(validate_compose("", "Hello").is_err());
        assert!(validate_compose("   ", "Hello").is_err());
        assert!(validate_compose("a@local", "").is_err());
        assert!(validate_compose("a@local", "   ").is_err());
        assert!(validate_compose("a@local", "Hello").is_ok());
    }

    #[test]
    fn eml_and_mbox_roundtrip_via_vellum_formats() {
        let mut store = MailStore::sample();
        store.messages.push(MailMessage {
            folder: "Archive".into(),
            from: "alice@local".into(),
            to: "bob@local".into(),
            subject: "MBOXRD Test".into(),
            body: "Line 1\nFrom quoted line in body\nLine 3".into(),
            date: "2026-12-31".into(),
            attachments: vec![],
            message_id: "<m2@local>".into(),
            in_reply_to: String::new(),
            read: false,
            starred: true,
        });
        let mbox = export_mbox(&store.to_email_records());
        let parsed = import_mbox(&mbox);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1].subject, "MBOXRD Test");
        assert!(parsed[1].body.contains("From quoted line in body"));

        let eml = export_eml(&store.messages[1].to_email_record());
        let back = import_eml(&eml);
        assert_eq!(back.from, "alice@local");
        assert_eq!(back.subject, "MBOXRD Test");
    }

    #[test]
    fn overdue_and_open_task_counts_are_accurate() {
        let store = MailStore {
            messages: vec![],
            contacts: vec![],
            events: vec![],
            tasks: vec![
                TaskItem {
                    done: false,
                    due: "2026-01-01".into(),
                    title: "Past".into(),
                },
                TaskItem {
                    done: true,
                    due: "2026-01-01".into(),
                    title: "Done past".into(),
                },
                TaskItem {
                    done: false,
                    due: "2099-01-01".into(),
                    title: "Future".into(),
                },
            ],
        };
        assert_eq!(store.task_counts("2026-12-31"), (2, 1));
    }
}
