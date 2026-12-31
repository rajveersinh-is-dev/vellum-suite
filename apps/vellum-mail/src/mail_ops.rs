//! Offline desktop domain operations for Vellum Mail:
//! - Conversation threading tree (In-Reply-To / References + normalized subject fallback, cycle-guarded)
//! - Automated mail rules & filters engine
//! - Recurring calendar events (Daily / Weekly / Monthly / Yearly) & upcoming reminders
//! - Wave 2 `vellum_formats` bridge (MIME, vCard 3.0/4.0, iCalendar `.ics`)
//! - Disabled-by-default optional SMTP/IMAP sync configuration (zero telemetry, never auto-connects)

#![allow(dead_code)]

use std::collections::{BTreeSet, HashMap, HashSet};
use vellum_formats::{
    IcalEvent, ParsedMimeMessage, VCard, export_ical, export_vcards, parse_ical,
    parse_mime_message, parse_vcards,
};

use super::{Contact, civil_from_days, days_from_civil, days_in_month, parse_ymd};

// ============================================================================
// 1. Conversation Threading Tree
// ============================================================================

/// Lightweight message metadata for conversation threading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadMessage {
    pub id: String,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub date: String,
    pub in_reply_to: String,
    pub references: Vec<String>,
    pub read: bool,
    pub folder: String,
}

/// Node in a hierarchical conversation thread tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadNode {
    pub message_index: usize,
    pub message_id: String,
    pub depth: usize,
    pub collapsed: bool,
    pub children: Vec<ThreadNode>,
}

/// Grouped conversation thread with summary counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationThread {
    pub root_subject: String,
    pub total_messages: usize,
    pub unread_count: usize,
    pub root_nodes: Vec<ThreadNode>,
}

/// Normalizes a subject line for fallback threading by stripping repeated
/// reply/forward prefixes (`Re:`, `Fwd:`, `Fw:`) case-insensitively.
pub fn normalize_subject_for_threading(subject: &str) -> String {
    let mut s = subject.trim();
    loop {
        let lower = s.to_ascii_lowercase();
        let stripped = if let Some(rest) = lower.strip_prefix("re:") {
            Some(&s[s.len() - rest.len()..])
        } else if let Some(rest) = lower.strip_prefix("fwd:") {
            Some(&s[s.len() - rest.len()..])
        } else if let Some(rest) = lower.strip_prefix("fw:") {
            Some(&s[s.len() - rest.len()..])
        } else {
            None
        };
        match stripped {
            Some(next) => s = next.trim(),
            None => break,
        }
    }
    s.to_ascii_lowercase()
}

/// Builds cycle-guarded conversation thread trees from a slice of messages.
///
/// Parent resolution order:
/// 1. `in_reply_to` matching an existing message ID
/// 2. `references` (searched newest-to-oldest) matching an existing message ID
/// 3. Normalized subject fallback grouping messages with the same non-empty subject
///
/// Any cyclic parent chain is safely broken so every message appears exactly once.
pub fn build_conversation_threads(
    messages: &[ThreadMessage],
    collapsed_ids: &HashSet<String>,
) -> Vec<ConversationThread> {
    if messages.is_empty() {
        return Vec::new();
    }

    let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(messages.len());
    for (i, msg) in messages.iter().enumerate() {
        let id = msg.id.trim();
        if !id.is_empty() {
            id_to_idx.entry(id).or_insert(i);
        }
    }

    let mut parent_of: Vec<Option<usize>> = vec![None; messages.len()];
    let mut subject_anchor: HashMap<String, usize> = HashMap::new();

    for (i, msg) in messages.iter().enumerate() {
        let mut found_parent = None;
        let reply_id = msg.in_reply_to.trim();
        if !reply_id.is_empty()
            && let Some(&p) = id_to_idx.get(reply_id)
            && p != i
        {
            found_parent = Some(p);
        }

        if found_parent.is_none() {
            for ref_id in msg.references.iter().rev() {
                let trimmed = ref_id.trim();
                if !trimmed.is_empty()
                    && let Some(&p) = id_to_idx.get(trimmed)
                    && p != i
                {
                    found_parent = Some(p);
                    break;
                }
            }
        }

        let norm_subj = normalize_subject_for_threading(&msg.subject);
        if found_parent.is_none() && !norm_subj.is_empty() {
            if let Some(&anchor) = subject_anchor.get(&norm_subj) {
                if anchor != i {
                    found_parent = Some(anchor);
                }
            } else {
                subject_anchor.insert(norm_subj, i);
            }
        } else if !norm_subj.is_empty() {
            subject_anchor.entry(norm_subj).or_insert(i);
        }

        parent_of[i] = found_parent;
    }

    // Break any cycles in `parent_of` deterministically.
    for i in 0..messages.len() {
        let mut seen = HashSet::new();
        seen.insert(i);
        let mut cur = parent_of[i];
        while let Some(p) = cur {
            if !seen.insert(p) {
                // Cycle detected — break the link at `i` so this node becomes a root.
                parent_of[i] = None;
                break;
            }
            cur = parent_of[p];
        }
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); messages.len()];
    let mut roots: Vec<usize> = Vec::new();
    for (i, parent) in parent_of.iter().enumerate() {
        match parent {
            Some(p) => children[*p].push(i),
            None => roots.push(i),
        }
    }

    fn build_node(
        idx: usize,
        depth: usize,
        messages: &[ThreadMessage],
        children: &[Vec<usize>],
        collapsed_ids: &HashSet<String>,
        visited: &mut HashSet<usize>,
    ) -> (ThreadNode, usize, usize) {
        visited.insert(idx);
        let msg = &messages[idx];
        let mut child_nodes = Vec::new();
        let mut total = 1usize;
        let mut unread = usize::from(!msg.read);

        for &child_idx in &children[idx] {
            if visited.contains(&child_idx) {
                continue;
            }
            let (node, c_total, c_unread) = build_node(
                child_idx,
                depth + 1,
                messages,
                children,
                collapsed_ids,
                visited,
            );
            total += c_total;
            unread += c_unread;
            child_nodes.push(node);
        }

        let node = ThreadNode {
            message_index: idx,
            message_id: msg.id.clone(),
            depth,
            collapsed: !msg.id.is_empty() && collapsed_ids.contains(&msg.id),
            children: child_nodes,
        };
        (node, total, unread)
    }

    let mut visited = HashSet::with_capacity(messages.len());
    let mut threads = Vec::with_capacity(roots.len());
    for root_idx in roots {
        if visited.contains(&root_idx) {
            continue;
        }
        let (node, total, unread) = build_node(
            root_idx,
            0,
            messages,
            &children,
            collapsed_ids,
            &mut visited,
        );
        threads.push(ConversationThread {
            root_subject: messages[root_idx].subject.clone(),
            total_messages: total,
            unread_count: unread,
            root_nodes: vec![node],
        });
    }

    // Safety net: any disconnected node still unvisited (should not happen after cycle break).
    for idx in 0..messages.len() {
        if !visited.contains(&idx) {
            let (node, total, unread) =
                build_node(idx, 0, messages, &children, collapsed_ids, &mut visited);
            threads.push(ConversationThread {
                root_subject: messages[idx].subject.clone(),
                total_messages: total,
                unread_count: unread,
                root_nodes: vec![node],
            });
        }
    }

    threads
}

/// Flattens a conversation thread into visible `(message_index, depth, collapsed)` rows,
/// skipping descendants under collapsed nodes.
pub fn flatten_visible_thread_nodes(thread: &ConversationThread) -> Vec<(usize, usize, bool)> {
    fn walk(node: &ThreadNode, out: &mut Vec<(usize, usize, bool)>) {
        out.push((node.message_index, node.depth, node.collapsed));
        if !node.collapsed {
            for child in &node.children {
                walk(child, out);
            }
        }
    }
    let mut out = Vec::with_capacity(thread.total_messages);
    for root in &thread.root_nodes {
        walk(root, &mut out);
    }
    out
}

// ============================================================================
// 2. Automated Mail Rules / Filters Engine
// ============================================================================

/// Read-only view of a message evaluated against mail rules.
#[derive(Debug, Clone, Copy)]
pub struct RuleMessageView<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub subject: &'a str,
    pub body: &'a str,
    pub has_attachment: bool,
}

/// Condition predicate for automated mail rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleCondition {
    FromContains(String),
    ToContains(String),
    SubjectContains(String),
    BodyContains(String),
    HasAttachment(bool),
    All(Vec<RuleCondition>),
    Any(Vec<RuleCondition>),
    Not(Box<RuleCondition>),
}

impl RuleCondition {
    pub fn matches(&self, msg: &RuleMessageView<'_>) -> bool {
        match self {
            Self::FromContains(needle) => contains_ci(msg.from, needle),
            Self::ToContains(needle) => contains_ci(msg.to, needle),
            Self::SubjectContains(needle) => contains_ci(msg.subject, needle),
            Self::BodyContains(needle) => contains_ci(msg.body, needle),
            Self::HasAttachment(expected) => msg.has_attachment == *expected,
            Self::All(conds) => conds.iter().all(|c| c.matches(msg)),
            Self::Any(conds) => conds.iter().any(|c| c.matches(msg)),
            Self::Not(inner) => !inner.matches(msg),
        }
    }
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    let n = needle.trim();
    if n.is_empty() {
        return true;
    }
    haystack
        .to_ascii_lowercase()
        .contains(&n.to_ascii_lowercase())
}

/// Action executed when a mail rule matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleAction {
    MoveToFolder(String),
    MarkRead,
    Flag,
    AddTag(String),
    Delete,
}

/// User-defined automated filter rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailRule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub stop_processing: bool,
    pub condition: RuleCondition,
    pub actions: Vec<RuleAction>,
}

/// Aggregated result of evaluating all rules against a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleOutcome {
    pub matched_rule_ids: Vec<String>,
    pub move_to_folder: Option<String>,
    pub mark_read: bool,
    pub flag: bool,
    pub added_tags: Vec<String>,
    pub delete: bool,
}

/// Evaluates enabled mail rules in order and collects dispatched actions.
pub fn evaluate_rules(rules: &[MailRule], msg: &RuleMessageView<'_>) -> RuleOutcome {
    let mut outcome = RuleOutcome::default();
    let mut tag_set: BTreeSet<String> = BTreeSet::new();

    for rule in rules {
        if !rule.enabled || !rule.condition.matches(msg) {
            continue;
        }
        outcome.matched_rule_ids.push(rule.id.clone());
        for action in &rule.actions {
            match action {
                RuleAction::MoveToFolder(folder) => {
                    if !folder.trim().is_empty() {
                        outcome.move_to_folder = Some(folder.trim().to_string());
                    }
                }
                RuleAction::MarkRead => outcome.mark_read = true,
                RuleAction::Flag => outcome.flag = true,
                RuleAction::AddTag(tag) => {
                    let t = tag.trim();
                    if !t.is_empty() && tag_set.insert(t.to_string()) {
                        outcome.added_tags.push(t.to_string());
                    }
                }
                RuleAction::Delete => outcome.delete = true,
            }
        }
        if rule.stop_processing {
            break;
        }
    }

    outcome
}

// ============================================================================
// 3. Recurring Calendar Events & Reminders
// ============================================================================

/// Recurrence frequency supported for offline calendar events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecurrenceFreq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

/// Recurrence rule with bounded interval, count, and optional until date (`YYYY-MM-DD`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecurrenceRule {
    pub freq: RecurrenceFreq,
    pub interval: u32,
    pub count: Option<u32>,
    pub until: Option<String>,
}

/// Calendar event with optional recurrence and reminder lead time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecurringEvent {
    pub id: String,
    pub title: String,
    pub start_date: String,
    pub time: String,
    pub duration_mins: u32,
    pub reminder_minutes_before: u32,
    pub recurrence: Option<RecurrenceRule>,
}

/// Expanded concrete occurrence of a calendar event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarOccurrence {
    pub event_id: String,
    pub title: String,
    pub date: String,
    pub time: String,
    pub reminder_minutes_before: u32,
}

fn parse_hm(s: &str) -> Option<(u32, u32)> {
    let (h_str, m_str) = s.trim().split_once(':')?;
    let h: u32 = h_str.parse().ok()?;
    let m: u32 = m_str.parse().ok()?;
    if h >= 24 || m >= 60 {
        return None;
    }
    Some((h, m))
}

fn abs_minutes(date_ymd: &str, time_hm: &str) -> Option<i64> {
    let (y, m, d) = parse_ymd(date_ymd)?;
    let (h, min) = parse_hm(time_hm).unwrap_or((0, 0));
    Some(days_from_civil(y, m, d) * 1440 + (h as i64) * 60 + (min as i64))
}

fn advance_date(
    start_ymd: (i32, u32, u32),
    freq: RecurrenceFreq,
    step_index: u32,
    interval: u32,
) -> (i32, u32, u32) {
    let (sy, sm, sd) = start_ymd;
    let delta = (step_index as i64).saturating_mul(interval.max(1) as i64);
    match freq {
        RecurrenceFreq::Daily => civil_from_days(days_from_civil(sy, sm, sd) + delta),
        RecurrenceFreq::Weekly => civil_from_days(days_from_civil(sy, sm, sd) + delta * 7),
        RecurrenceFreq::Monthly => {
            let total_months = (sy as i64) * 12 + (sm as i64 - 1) + delta;
            let ny = total_months.div_euclid(12) as i32;
            let nm = (total_months.rem_euclid(12) + 1) as u32;
            let max_d = days_in_month(ny, nm);
            (ny, nm, sd.min(max_d))
        }
        RecurrenceFreq::Yearly => {
            let ny = sy.saturating_add(delta.min(i32::MAX as i64) as i32);
            let max_d = days_in_month(ny, sm);
            (ny, sm, sd.min(max_d))
        }
    }
}

fn format_ymd(y: i32, m: u32, d: u32) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

/// Expands a recurring (or one-off) calendar event within `[range_start, range_end]`,
/// respecting `interval`, `count`, `until`, and `max_occurrences`.
pub fn expand_recurrences(
    event: &RecurringEvent,
    range_start: &str,
    range_end: &str,
    max_occurrences: usize,
) -> Vec<CalendarOccurrence> {
    if max_occurrences == 0 {
        return Vec::new();
    }
    let Some(start_tuple) = parse_ymd(&event.start_date) else {
        return Vec::new();
    };
    let Some((rs_y, rs_m, rs_d)) = parse_ymd(range_start) else {
        return Vec::new();
    };
    let Some((re_y, re_m, re_d)) = parse_ymd(range_end) else {
        return Vec::new();
    };
    let range_start_day = days_from_civil(rs_y, rs_m, rs_d);
    let range_end_day = days_from_civil(re_y, re_m, re_d);
    if range_end_day < range_start_day {
        return Vec::new();
    }

    let Some(rule) = &event.recurrence else {
        let day = days_from_civil(start_tuple.0, start_tuple.1, start_tuple.2);
        if day >= range_start_day && day <= range_end_day {
            return vec![CalendarOccurrence {
                event_id: event.id.clone(),
                title: event.title.clone(),
                date: format_ymd(start_tuple.0, start_tuple.1, start_tuple.2),
                time: event.time.clone(),
                reminder_minutes_before: event.reminder_minutes_before,
            }];
        }
        return Vec::new();
    };

    let until_day = rule
        .until
        .as_deref()
        .and_then(parse_ymd)
        .map(|(y, m, d)| days_from_civil(y, m, d));
    let interval = rule.interval.max(1);
    let mut out = Vec::new();
    let max_iterations = rule.count.map(|c| c as usize).unwrap_or(10_000).min(10_000);

    for step in 0..max_iterations {
        let (y, m, d) = advance_date(start_tuple, rule.freq, step as u32, interval);
        let cur_day = days_from_civil(y, m, d);
        if let Some(u_day) = until_day
            && cur_day > u_day
        {
            break;
        }
        if cur_day > range_end_day {
            break;
        }
        if cur_day >= range_start_day {
            out.push(CalendarOccurrence {
                event_id: event.id.clone(),
                title: event.title.clone(),
                date: format_ymd(y, m, d),
                time: event.time.clone(),
                reminder_minutes_before: event.reminder_minutes_before,
            });
            if out.len() >= max_occurrences {
                break;
            }
        }
    }

    out
}

/// Returns upcoming event reminders whose trigger window intersects
/// `[now, now + horizon_minutes]`, sorted chronologically.
pub fn upcoming_reminders(
    events: &[RecurringEvent],
    now_date: &str,
    now_time: &str,
    horizon_minutes: u32,
) -> Vec<CalendarOccurrence> {
    let Some(now_abs) = abs_minutes(now_date, now_time) else {
        return Vec::new();
    };
    let max_lead = events
        .iter()
        .map(|e| e.reminder_minutes_before)
        .max()
        .unwrap_or(0);
    let span_days = ((horizon_minutes as i64 + max_lead as i64) / 1440) + 2;
    let Some((ny, nm, nd)) = parse_ymd(now_date) else {
        return Vec::new();
    };
    let (ey, em, ed) = civil_from_days(days_from_civil(ny, nm, nd) + span_days);
    let end_date = format_ymd(ey, em, ed);
    let horizon_end = now_abs + horizon_minutes as i64;

    let mut matched: Vec<(i64, CalendarOccurrence)> = Vec::new();
    for event in events {
        let occs = expand_recurrences(event, now_date, &end_date, 256);
        for occ in occs {
            let Some(ev_abs) = abs_minutes(&occ.date, &occ.time) else {
                continue;
            };
            let remind_abs = ev_abs - occ.reminder_minutes_before as i64;
            let trigger_in_horizon = remind_abs >= now_abs && remind_abs <= horizon_end;
            let currently_active = remind_abs <= now_abs && ev_abs >= now_abs;
            if trigger_in_horizon || currently_active {
                matched.push((ev_abs, occ));
            }
        }
    }

    matched.sort_by_key(|(ev_abs, _)| *ev_abs);
    matched.into_iter().map(|(_, occ)| occ).collect()
}

// ============================================================================
// 4. Wave 2 `vellum_formats` Bridge (MIME, vCard, iCal)
// ============================================================================

/// Converts app contacts to `vellum_formats::VCard` records.
pub fn contacts_to_vcards(contacts: &[Contact]) -> Vec<VCard> {
    contacts
        .iter()
        .map(|c| VCard {
            version: "4.0".into(),
            fn_name: c.name.clone(),
            n: format!("{};;;;", c.name),
            emails: if c.email.trim().is_empty() {
                Vec::new()
            } else {
                vec![c.email.clone()]
            },
            tels: if c.phone.trim().is_empty() {
                Vec::new()
            } else {
                vec![c.phone.clone()]
            },
            org: c.org.clone(),
            title: String::new(),
            note: String::new(),
        })
        .collect()
}

/// Converts parsed `vellum_formats::VCard` records back into app contacts.
pub fn vcards_to_contacts(cards: &[VCard]) -> Vec<Contact> {
    cards
        .iter()
        .map(|vc| Contact {
            name: if !vc.fn_name.trim().is_empty() {
                vc.fn_name.clone()
            } else {
                vc.n.replace(';', " ").trim().to_string()
            },
            email: vc.emails.first().cloned().unwrap_or_default(),
            phone: vc.tels.first().cloned().unwrap_or_default(),
            org: vc.org.clone(),
        })
        .collect()
}

/// Exports contacts as vCard 4.0 text via `vellum_formats::export_vcards`.
pub fn export_contacts_vcard(contacts: &[Contact]) -> String {
    export_vcards(&contacts_to_vcards(contacts))
}

/// Imports contacts from vCard 3.0/4.0 text via `vellum_formats::parse_vcards`.
pub fn import_contacts_vcard(raw: &str) -> Vec<Contact> {
    vcards_to_contacts(&parse_vcards(raw))
}

/// Formats a `RecurrenceRule` into an RFC 5545 `RRULE` value.
pub fn format_rrule_string(rule: &RecurrenceRule) -> String {
    let freq = match rule.freq {
        RecurrenceFreq::Daily => "DAILY",
        RecurrenceFreq::Weekly => "WEEKLY",
        RecurrenceFreq::Monthly => "MONTHLY",
        RecurrenceFreq::Yearly => "YEARLY",
    };
    let mut parts = vec![format!("FREQ={freq}")];
    if rule.interval > 1 {
        parts.push(format!("INTERVAL={}", rule.interval));
    }
    if let Some(count) = rule.count {
        parts.push(format!("COUNT={count}"));
    }
    if let Some(until) = &rule.until
        && let Some((y, m, d)) = parse_ymd(until)
    {
        parts.push(format!("UNTIL={y:04}{m:02}{d:02}"));
    }
    parts.join(";")
}

/// Parses an RFC 5545 `RRULE` value into a `RecurrenceRule`.
pub fn parse_rrule_string(raw: &str) -> Option<RecurrenceRule> {
    let mut freq = None;
    let mut interval = 1u32;
    let mut count = None;
    let mut until = None;

    for part in raw.trim().split(';') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        match k.trim().to_ascii_uppercase().as_str() {
            "FREQ" => {
                freq = match v.trim().to_ascii_uppercase().as_str() {
                    "DAILY" => Some(RecurrenceFreq::Daily),
                    "WEEKLY" => Some(RecurrenceFreq::Weekly),
                    "MONTHLY" => Some(RecurrenceFreq::Monthly),
                    "YEARLY" => Some(RecurrenceFreq::Yearly),
                    _ => None,
                };
            }
            "INTERVAL" => {
                if let Ok(n) = v.trim().parse::<u32>() {
                    interval = n.max(1);
                }
            }
            "COUNT" => {
                if let Ok(n) = v.trim().parse::<u32>() {
                    count = Some(n);
                }
            }
            "UNTIL" => {
                let compact = v.trim();
                if compact.len() >= 8 && compact.bytes().take(8).all(|b| b.is_ascii_digit()) {
                    let ymd = format!("{}-{}-{}", &compact[0..4], &compact[4..6], &compact[6..8]);
                    if parse_ymd(&ymd).is_some() {
                        until = Some(ymd);
                    }
                } else if parse_ymd(compact).is_some() {
                    until = Some(compact.to_string());
                }
            }
            _ => {}
        }
    }

    freq.map(|freq| RecurrenceRule {
        freq,
        interval,
        count,
        until,
    })
}

fn format_ical_dt(date_ymd: &str, time_hm: &str) -> String {
    let (y, m, d) = parse_ymd(date_ymd).unwrap_or((2026, 12, 31));
    let (h, min) = parse_hm(time_hm).unwrap_or((0, 0));
    format!("{y:04}{m:02}{d:02}T{h:02}{min:02}00")
}

fn parse_ical_dt(raw: &str) -> (String, String) {
    let s = raw.trim();
    if s.len() >= 8 && s.bytes().take(8).all(|b| b.is_ascii_digit()) {
        let date = format!("{}-{}-{}", &s[0..4], &s[4..6], &s[6..8]);
        let time = if s.len() >= 13 && s.as_bytes()[8] == b'T' {
            format!("{}:{}", &s[9..11], &s[11..13])
        } else {
            "00:00".into()
        };
        (date, time)
    } else if parse_ymd(s).is_some() {
        (s.to_string(), "00:00".into())
    } else {
        ("2026-12-31".into(), "00:00".into())
    }
}

/// Converts recurring events into `vellum_formats::IcalEvent` items.
pub fn events_to_ical(events: &[RecurringEvent]) -> Vec<IcalEvent> {
    events
        .iter()
        .map(|ev| {
            let start_abs = abs_minutes(&ev.start_date, &ev.time).unwrap_or(0);
            let end_abs = start_abs + ev.duration_mins as i64;
            let (ey, em, ed) = civil_from_days(end_abs.div_euclid(1440));
            let end_rem = end_abs.rem_euclid(1440);
            let end_date = format_ymd(ey, em, ed);
            let end_time = format!("{:02}:{:02}", end_rem / 60, end_rem % 60);
            IcalEvent {
                uid: ev.id.clone(),
                summary: ev.title.clone(),
                description: String::new(),
                location: String::new(),
                dtstart: format_ical_dt(&ev.start_date, &ev.time),
                dtend: format_ical_dt(&end_date, &end_time),
                rrule: ev
                    .recurrence
                    .as_ref()
                    .map(format_rrule_string)
                    .unwrap_or_default(),
                status: "CONFIRMED".into(),
            }
        })
        .collect()
}

/// Converts parsed `vellum_formats::IcalEvent` entries into `RecurringEvent` values.
pub fn ical_to_events(ical_events: &[IcalEvent]) -> Vec<RecurringEvent> {
    ical_events
        .iter()
        .map(|ie| {
            let (start_date, start_time) = parse_ical_dt(&ie.dtstart);
            let (end_date, end_time) = parse_ical_dt(&ie.dtend);
            let duration_mins = match (
                abs_minutes(&start_date, &start_time),
                abs_minutes(&end_date, &end_time),
            ) {
                (Some(s), Some(e)) if e > s => (e - s).min(u32::MAX as i64) as u32,
                _ => 30,
            };
            RecurringEvent {
                id: ie.uid.clone(),
                title: ie.summary.clone(),
                start_date,
                time: start_time,
                duration_mins,
                reminder_minutes_before: 15,
                recurrence: if ie.rrule.trim().is_empty() {
                    None
                } else {
                    parse_rrule_string(&ie.rrule)
                },
            }
        })
        .collect()
}

/// Exports events to an RFC 5545 `.ics` string via `vellum_formats::export_ical`.
pub fn export_events_ics(events: &[RecurringEvent]) -> String {
    export_ical(&events_to_ical(events))
}

/// Imports events from an RFC 5545 `.ics` string via `vellum_formats::parse_ical`.
pub fn import_events_ics(raw: &str) -> Vec<RecurringEvent> {
    ical_to_events(&parse_ical(raw))
}

/// Parses an RFC 2045 multipart MIME message via `vellum_formats::parse_mime_message`.
pub fn import_mime_summary(raw: &str) -> Result<ParsedMimeMessage, String> {
    parse_mime_message(raw).map_err(|e| e.to_string())
}

// ============================================================================
// 5. Optional Disabled-by-Default SMTP/IMAP Sync Config
// ============================================================================

/// Transport security requirement for optional mail sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityMode {
    TlsRequired,
    StartTls,
}

/// Disabled-by-default SMTP/IMAP sync configuration.
///
/// Strictly zero telemetry and never connects automatically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConfig {
    pub enabled: bool,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub username: String,
    pub security_mode: SecurityMode,
    pub telemetry_enabled: bool,
    pub auto_connect: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            imap_host: String::new(),
            imap_port: 993,
            smtp_host: String::new(),
            smtp_port: 465,
            username: String::new(),
            security_mode: SecurityMode::TlsRequired,
            telemetry_enabled: false,
            auto_connect: false,
        }
    }
}

/// Validates an optional SMTP/IMAP sync configuration.
///
/// Returns `Err(reasons)` if telemetry or auto-connect is enabled, or if
/// an enabled configuration contains empty/invalid/insecure fields.
pub fn validate_sync_config(cfg: &SyncConfig) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    if cfg.telemetry_enabled {
        errors.push("Telemetry must remain disabled (zero-telemetry policy).".into());
    }
    if cfg.auto_connect {
        errors.push("Automatic background connections are forbidden.".into());
    }
    if !cfg.enabled {
        return if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        };
    }

    let check_host = |host: &str, label: &str, errs: &mut Vec<String>| {
        let trimmed = host.trim();
        if trimmed.is_empty() {
            errs.push(format!("{label} host is required when sync is enabled."));
        } else if trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '/' || c == '\\')
        {
            errs.push(format!("{label} host contains invalid characters."));
        }
    };

    check_host(&cfg.imap_host, "IMAP", &mut errors);
    check_host(&cfg.smtp_host, "SMTP", &mut errors);

    if cfg.username.trim().is_empty() {
        errors.push("Username is required when sync is enabled.".into());
    } else if cfg.username.chars().any(|c| c.is_control()) {
        errors.push("Username contains control characters.".into());
    }

    if cfg.imap_port == 0 {
        errors.push("IMAP port must be greater than 0.".into());
    } else if cfg.imap_port == 143 && cfg.security_mode == SecurityMode::TlsRequired {
        errors.push(
            "Insecure IMAP port 143 rejected under TlsRequired mode (use 993 or StartTls).".into(),
        );
    }

    if cfg.smtp_port == 0 {
        errors.push("SMTP port must be greater than 0.".into());
    } else if matches!(cfg.smtp_port, 25 | 110) && cfg.security_mode == SecurityMode::TlsRequired {
        errors.push(format!(
            "Insecure SMTP port {} rejected under TlsRequired mode (use 465 or 587 with StartTls).",
            cfg.smtp_port
        ));
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use vellum_formats::encode_base64;

    fn mk_msg(
        id: &str,
        subject: &str,
        in_reply_to: &str,
        refs: &[&str],
        read: bool,
    ) -> ThreadMessage {
        ThreadMessage {
            id: id.into(),
            from: "alice@local".into(),
            to: "bob@local".into(),
            subject: subject.into(),
            date: "2026-12-31".into(),
            in_reply_to: in_reply_to.into(),
            references: refs.iter().map(|s| (*s).to_string()).collect(),
            read,
            folder: "Inbox".into(),
        }
    }

    #[test]
    fn threading_groups_reply_chains_by_in_reply_to_and_references() {
        let msgs = vec![
            mk_msg("<1@local>", "Release Plan", "", &[], true),
            mk_msg("<2@local>", "Re: Release Plan", "<1@local>", &[], false),
            mk_msg(
                "<3@local>",
                "Re: Release Plan",
                "",
                &["<1@local>", "<2@local>"],
                false,
            ),
            mk_msg("<4@local>", "Unrelated Topic", "", &[], true),
        ];
        let threads = build_conversation_threads(&msgs, &HashSet::new());
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].root_subject, "Release Plan");
        assert_eq!(threads[0].total_messages, 3);
        assert_eq!(threads[0].unread_count, 2);
        let flat = flatten_visible_thread_nodes(&threads[0]);
        assert_eq!(flat, vec![(0, 0, false), (1, 1, false), (2, 2, false)]);
    }

    #[test]
    fn threading_falls_back_to_normalized_subject() {
        let msgs = vec![
            mk_msg("<a@local>", "Quarterly Budget", "", &[], true),
            mk_msg("<b@local>", "Re: Fwd: Quarterly Budget", "", &[], false),
            mk_msg("<c@local>", "FW: re: Quarterly Budget", "", &[], true),
        ];
        let threads = build_conversation_threads(&msgs, &HashSet::new());
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].total_messages, 3);
        assert_eq!(threads[0].unread_count, 1);
    }

    #[test]
    fn threading_guards_against_cycles_without_dropping_messages() {
        let msgs = vec![
            mk_msg("<x@local>", "Cycle A", "<y@local>", &[], false),
            mk_msg("<y@local>", "Cycle B", "<x@local>", &[], true),
            mk_msg("<z@local>", "Cycle C", "<x@local>", &[], false),
        ];
        let threads = build_conversation_threads(&msgs, &HashSet::new());
        let total_seen: usize = threads.iter().map(|t| t.total_messages).sum();
        assert_eq!(total_seen, 3);
    }

    #[test]
    fn threading_respects_collapse_and_expand_state() {
        let msgs = vec![
            mk_msg("<1@local>", "Spec", "", &[], true),
            mk_msg("<2@local>", "Re: Spec", "<1@local>", &[], false),
            mk_msg("<3@local>", "Re: Spec", "<2@local>", &[], false),
        ];
        let mut collapsed = HashSet::new();
        collapsed.insert("<1@local>".to_string());
        let threads = build_conversation_threads(&msgs, &collapsed);
        let visible = flatten_visible_thread_nodes(&threads[0]);
        assert_eq!(visible, vec![(0, 0, true)]);

        let expanded = build_conversation_threads(&msgs, &HashSet::new());
        assert_eq!(flatten_visible_thread_nodes(&expanded[0]).len(), 3);
    }

    #[test]
    fn mail_rules_match_all_conditions_and_dispatch_actions() {
        let rules = vec![
            MailRule {
                id: "r1".into(),
                name: "Invoices".into(),
                enabled: true,
                stop_processing: false,
                condition: RuleCondition::All(vec![
                    RuleCondition::FromContains("billing@".into()),
                    RuleCondition::SubjectContains("invoice".into()),
                    RuleCondition::HasAttachment(true),
                ]),
                actions: vec![
                    RuleAction::MoveToFolder("Finance".into()),
                    RuleAction::Flag,
                    RuleAction::AddTag("billing".into()),
                ],
            },
            MailRule {
                id: "r2".into(),
                name: "Mark Automated".into(),
                enabled: true,
                stop_processing: false,
                condition: RuleCondition::Any(vec![
                    RuleCondition::BodyContains("do not reply".into()),
                    RuleCondition::ToContains("aliases@".into()),
                ]),
                actions: vec![
                    RuleAction::MarkRead,
                    RuleAction::AddTag("billing".into()),
                    RuleAction::AddTag("auto".into()),
                ],
            },
        ];

        let view = RuleMessageView {
            from: "billing@vendor.local",
            to: "you@local",
            subject: "Invoice #404",
            body: "Please do not reply to this email.",
            has_attachment: true,
        };
        let outcome = evaluate_rules(&rules, &view);
        assert_eq!(outcome.matched_rule_ids, vec!["r1", "r2"]);
        assert_eq!(outcome.move_to_folder.as_deref(), Some("Finance"));
        assert!(outcome.flag);
        assert!(outcome.mark_read);
        assert_eq!(outcome.added_tags, vec!["billing", "auto"]);
        assert!(!outcome.delete);
    }

    #[test]
    fn mail_rules_respect_disabled_and_stop_processing() {
        let rules = vec![
            MailRule {
                id: "disabled".into(),
                name: "Disabled".into(),
                enabled: false,
                stop_processing: true,
                condition: RuleCondition::SubjectContains("urgent".into()),
                actions: vec![RuleAction::Delete],
            },
            MailRule {
                id: "stop".into(),
                name: "Stop Here".into(),
                enabled: true,
                stop_processing: true,
                condition: RuleCondition::Not(Box::new(RuleCondition::HasAttachment(true))),
                actions: vec![RuleAction::Flag],
            },
            MailRule {
                id: "after".into(),
                name: "Never Reached".into(),
                enabled: true,
                stop_processing: false,
                condition: RuleCondition::SubjectContains("urgent".into()),
                actions: vec![RuleAction::Delete],
            },
        ];
        let view = RuleMessageView {
            from: "boss@local",
            to: "you@local",
            subject: "Urgent review",
            body: "Quick question",
            has_attachment: false,
        };
        let outcome = evaluate_rules(&rules, &view);
        assert_eq!(outcome.matched_rule_ids, vec!["stop"]);
        assert!(outcome.flag);
        assert!(!outcome.delete);
    }

    #[test]
    fn recurrence_expands_daily_weekly_monthly_and_yearly() {
        let make = |freq| RecurringEvent {
            id: "e1".into(),
            title: "Standup".into(),
            start_date: "2026-01-01".into(),
            time: "09:00".into(),
            duration_mins: 30,
            reminder_minutes_before: 10,
            recurrence: Some(RecurrenceRule {
                freq,
                interval: 1,
                count: Some(3),
                until: None,
            }),
        };

        let daily: Vec<_> =
            expand_recurrences(&make(RecurrenceFreq::Daily), "2026-01-01", "2026-12-31", 10)
                .into_iter()
                .map(|o| o.date)
                .collect();
        assert_eq!(daily, vec!["2026-01-01", "2026-01-02", "2026-01-03"]);

        let weekly: Vec<_> = expand_recurrences(
            &make(RecurrenceFreq::Weekly),
            "2026-01-01",
            "2026-12-31",
            10,
        )
        .into_iter()
        .map(|o| o.date)
        .collect();
        assert_eq!(weekly, vec!["2026-01-01", "2026-01-08", "2026-01-15"]);

        let monthly: Vec<_> = expand_recurrences(
            &make(RecurrenceFreq::Monthly),
            "2026-01-01",
            "2026-12-31",
            10,
        )
        .into_iter()
        .map(|o| o.date)
        .collect();
        assert_eq!(monthly, vec!["2026-01-01", "2026-02-01", "2026-03-01"]);

        let yearly: Vec<_> = expand_recurrences(
            &make(RecurrenceFreq::Yearly),
            "2026-01-01",
            "2030-12-31",
            10,
        )
        .into_iter()
        .map(|o| o.date)
        .collect();
        assert_eq!(yearly, vec!["2026-01-01", "2027-01-01", "2028-01-01"]);
    }

    #[test]
    fn recurrence_respects_interval_count_until_and_leap_clamping() {
        let month_end = RecurringEvent {
            id: "me".into(),
            title: "Month End Close".into(),
            start_date: "2024-01-31".into(),
            time: "17:00".into(),
            duration_mins: 60,
            reminder_minutes_before: 30,
            recurrence: Some(RecurrenceRule {
                freq: RecurrenceFreq::Monthly,
                interval: 1,
                count: None,
                until: Some("2024-04-30".into()),
            }),
        };
        let dates: Vec<_> = expand_recurrences(&month_end, "2024-01-01", "2024-12-31", 20)
            .into_iter()
            .map(|o| o.date)
            .collect();
        assert_eq!(
            dates,
            vec!["2024-01-31", "2024-02-29", "2024-03-31", "2024-04-30"]
        );
    }

    #[test]
    fn upcoming_reminders_filters_by_horizon_window() {
        let events = vec![
            RecurringEvent {
                id: "soon".into(),
                title: "Design Review".into(),
                start_date: "2026-12-31".into(),
                time: "10:30".into(),
                duration_mins: 30,
                reminder_minutes_before: 15,
                recurrence: None,
            },
            RecurringEvent {
                id: "later".into(),
                title: "Evening Sync".into(),
                start_date: "2026-12-31".into(),
                time: "18:00".into(),
                duration_mins: 30,
                reminder_minutes_before: 15,
                recurrence: None,
            },
        ];
        // At 10:00 with 30m horizon, reminder at 10:15 for 10:30 event is included; 17:45 is not.
        let due = upcoming_reminders(&events, "2026-12-31", "10:00", 30);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].event_id, "soon");
    }

    #[test]
    fn vellum_formats_mime_vcard_and_ical_bridge_roundtrips() {
        let contacts = vec![Contact {
            name: "Asha Rao".into(),
            email: "asha@example.local".into(),
            phone: "+91 12345".into(),
            org: "Vellum Studio".into(),
        }];
        let vcf = export_contacts_vcard(&contacts);
        let back_contacts = import_contacts_vcard(&vcf);
        assert_eq!(back_contacts, contacts);

        let events = vec![RecurringEvent {
            id: "ev-42".into(),
            title: "Weekly Planning".into(),
            start_date: "2026-12-01".into(),
            time: "09:30".into(),
            duration_mins: 45,
            reminder_minutes_before: 15,
            recurrence: Some(RecurrenceRule {
                freq: RecurrenceFreq::Weekly,
                interval: 2,
                count: Some(5),
                until: None,
            }),
        }];
        let ics = export_events_ics(&events);
        let back_events = import_events_ics(&ics);
        assert_eq!(back_events.len(), 1);
        assert_eq!(back_events[0].title, "Weekly Planning");
        assert_eq!(back_events[0].start_date, "2026-12-01");
        assert_eq!(back_events[0].time, "09:30");
        assert_eq!(back_events[0].duration_mins, 45);
        assert_eq!(back_events[0].recurrence, events[0].recurrence);

        let att_b64 = encode_base64(b"hello-attachment");
        let raw_mime = format!(
            "From: sender@local\r\n\
             To: you@local\r\n\
             Subject: MIME Bridge\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=\"BND\"\r\n\
             \r\n\
             --BND\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             \r\n\
             Offline body text\r\n\
             --BND\r\n\
             Content-Type: application/octet-stream\r\n\
             Content-Disposition: attachment; filename=\"../notes.txt\"\r\n\
             Content-Transfer-Encoding: base64\r\n\
             \r\n\
             {att_b64}\r\n\
             --BND--\r\n"
        );
        let parsed = import_mime_summary(&raw_mime).expect("MIME parse should succeed");
        assert_eq!(parsed.subject, "MIME Bridge");
        assert!(
            parsed
                .text_body
                .unwrap_or_default()
                .contains("Offline body text")
        );
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].filename, "notes.txt");
        assert_eq!(parsed.attachments[0].data, b"hello-attachment");
    }

    #[test]
    fn sync_config_defaults_disabled_and_rejects_empty_or_insecure_settings() {
        let default_cfg = SyncConfig::default();
        assert!(!default_cfg.enabled);
        assert!(!default_cfg.telemetry_enabled);
        assert!(!default_cfg.auto_connect);
        assert!(validate_sync_config(&default_cfg).is_ok());

        let mut bad_telemetry = default_cfg.clone();
        bad_telemetry.telemetry_enabled = true;
        bad_telemetry.auto_connect = true;
        assert!(validate_sync_config(&bad_telemetry).is_err());

        let mut enabled_empty = default_cfg.clone();
        enabled_empty.enabled = true;
        let errs = validate_sync_config(&enabled_empty).unwrap_err();
        assert!(errs.len() >= 3);

        let mut insecure = SyncConfig {
            enabled: true,
            imap_host: "imap.example.local".into(),
            imap_port: 143,
            smtp_host: "smtp.example.local".into(),
            smtp_port: 25,
            username: "user@example.local".into(),
            security_mode: SecurityMode::TlsRequired,
            telemetry_enabled: false,
            auto_connect: false,
        };
        assert!(validate_sync_config(&insecure).is_err());

        insecure.imap_port = 993;
        insecure.smtp_port = 465;
        assert!(validate_sync_config(&insecure).is_ok());
    }

    #[test]
    fn large_mailbox_stress_1500_messages_threading_and_rules() {
        let mut msgs = Vec::with_capacity(1500);
        for i in 0..1500 {
            let group = i / 5;
            let in_reply_to = if i % 5 == 0 {
                String::new()
            } else {
                format!("<msg-{}@local>", i - 1)
            };
            msgs.push(ThreadMessage {
                id: format!("<msg-{i}@local>"),
                from: if i % 3 == 0 {
                    "newsletter@local".into()
                } else {
                    "team@local".into()
                },
                to: "you@local".into(),
                subject: format!("Thread {group}"),
                date: "2026-12-31".into(),
                in_reply_to,
                references: Vec::new(),
                read: i % 2 == 0,
                folder: "Inbox".into(),
            });
        }
        let threads = build_conversation_threads(&msgs, &HashSet::new());
        assert_eq!(threads.len(), 300);
        let total: usize = threads.iter().map(|t| t.total_messages).sum();
        assert_eq!(total, 1500);

        let rules = vec![MailRule {
            id: "news".into(),
            name: "Archive Newsletters".into(),
            enabled: true,
            stop_processing: true,
            condition: RuleCondition::FromContains("newsletter@".into()),
            actions: vec![
                RuleAction::MoveToFolder("Archive".into()),
                RuleAction::MarkRead,
            ],
        }];
        let mut archived = 0usize;
        for m in &msgs {
            let view = RuleMessageView {
                from: &m.from,
                to: &m.to,
                subject: &m.subject,
                body: "",
                has_attachment: false,
            };
            if evaluate_rules(&rules, &view).move_to_folder.as_deref() == Some("Archive") {
                archived += 1;
            }
        }
        assert_eq!(archived, 500);
    }
}
