//! Vellum Mail — Offline-first email queue/archive, calendar, contacts, and tasks.
//! Note: External SMTP/IMAP delivery requires network connectivity; all drafts,
//! queues, archives, calendar events, contacts, and tasks work 100% offline.

use eframe::egui;
use serde::{Deserialize, Serialize};
use vellum_core::{ColorRgba, SuitePreferences};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_status_bar, pick_open_file, pick_save_file,
    run_vellum_app,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MailMessage {
    folder: String,
    from: String,
    to: String,
    subject: String,
    body: String,
    date: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Contact {
    name: String,
    email: String,
    phone: String,
    org: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CalEvent {
    date: String,
    time: String,
    title: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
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

impl MailStore {
    fn sample() -> Self {
        Self {
            messages: vec![
                MailMessage { folder: "Inbox".into(), from: "team@local".into(), to: "you@local".into(), subject: "Welcome to Vellum Mail (Offline)".into(), body: "Your local inbox, drafts, outbox queue, calendar, contacts, and tasks are stored on disk. Configure SMTP/IMAP later if you wish to sync online.".into(), date: "2026-12-30".into() },
            ],
            contacts: vec![
                Contact { name: "Asha Rao".into(), email: "asha@example.local".into(), phone: "+91 00000 00000".into(), org: "Vellum Studio".into() },
            ],
            events: vec![
                CalEvent { date: "2026-12-31".into(), time: "10:00".into(), title: "Release Retrospective".into() },
            ],
            tasks: vec![
                TaskItem { done: false, due: "2027-01-02".into(), title: "Review offline backup rotation".into() },
            ],
        }
    }
}

struct MailApp {
    store: MailStore,
    tab: u8, // 0=Mail, 1=Calendar, 2=Contacts, 3=Tasks
    folder: String,
    sel_msg: usize,
    compose_to: String,
    compose_subject: String,
    compose_body: String,
    new_event_title: String,
    new_contact_name: String,
    new_task: String,
    status: String,
    prefs: SuitePreferences,
}

impl MailApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, ColorRgba::rgb(14, 116, 144));
        Self {
            store: MailStore::sample(),
            tab: 0,
            folder: "Inbox".into(),
            sel_msg: 0,
            compose_to: String::new(),
            compose_subject: String::new(),
            compose_body: String::new(),
            new_event_title: String::new(),
            new_contact_name: String::new(),
            new_task: String::new(),
            status: "Offline mode — queued mail awaits connection".into(),
            prefs,
        }
    }
}

impl eframe::App for MailApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(14, 116, 144);
        let ctx = ui.ctx().clone();

        egui::Panel::top("mail_top").show_inside(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Mail",
                "Local Mailbox",
                false,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vmal...").clicked() {
                        if let Some(p) = pick_open_file("Vellum Mail", &["vmal", "json"]) {
                            if let Ok(st) = read_json::<MailStore>(&p) {
                                self.store = st;
                            }
                        }
                        ui.close();
                    }
                    if ui.button("Save .vmal...").clicked() {
                        if let Some(p) = pick_save_file("Vellum Mail", &["vmal"], "mailbox.vmal") {
                            let _ = atomic_write_json(&p, &self.store, self.prefs.max_backups);
                            self.status = "Saved locally".into();
                        }
                        ui.close();
                    }
                });
                ui.selectable_value(&mut self.tab, 0, "Mail");
                ui.selectable_value(&mut self.tab, 1, "Calendar");
                ui.selectable_value(&mut self.tab, 2, "Contacts");
                ui.selectable_value(&mut self.tab, 3, "Tasks");
            });
        });

        egui::Panel::bottom("mail_bottom").show_inside(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} msgs | {} events | {} contacts",
                    self.store.messages.len(),
                    self.store.events.len(),
                    self.store.contacts.len()
                ),
            );
        });

        egui::CentralPanel::default().show_inside(ui, |ui| match self.tab {
            0 => {
                ui.horizontal(|ui| {
                    for f in ["Inbox", "Drafts", "Outbox (Queued)", "Archive"] {
                        if ui.selectable_label(self.folder == f, f).clicked() {
                            self.folder = f.into();
                        }
                    }
                });
                ui.separator();
                let list: Vec<_> = self
                    .store
                    .messages
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.folder == self.folder)
                    .collect();
                for (idx, m) in &list {
                    if ui
                        .selectable_label(
                            *idx == self.sel_msg,
                            format!("{} — {} ({})", m.subject, m.from, m.date),
                        )
                        .clicked()
                    {
                        self.sel_msg = *idx;
                    }
                }
                if let Some(msg) = self.store.messages.get(self.sel_msg) {
                    ui.separator();
                    ui.strong(&msg.subject);
                    ui.small(format!(
                        "From: {}  To: {}  Date: {}",
                        msg.from, msg.to, msg.date
                    ));
                    ui.label(&msg.body);
                }
                ui.separator();
                ui.heading("Compose (Local Draft / Outbox Queue)");
                ui.horizontal(|ui| {
                    ui.label("To:");
                    ui.text_edit_singleline(&mut self.compose_to);
                });
                ui.horizontal(|ui| {
                    ui.label("Subject:");
                    ui.text_edit_singleline(&mut self.compose_subject);
                });
                ui.add(
                    egui::TextEdit::multiline(&mut self.compose_body)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    if ui.button("Save Draft").clicked() {
                        self.store.messages.push(MailMessage {
                            folder: "Drafts".into(),
                            from: "you@local".into(),
                            to: std::mem::take(&mut self.compose_to),
                            subject: std::mem::take(&mut self.compose_subject),
                            body: std::mem::take(&mut self.compose_body),
                            date: "2026-12-30".into(),
                        });
                        self.status = "Saved to local Drafts".into();
                    }
                    if ui.button("Queue in Outbox (Offline)").clicked() {
                        self.store.messages.push(MailMessage {
                            folder: "Outbox (Queued)".into(),
                            from: "you@local".into(),
                            to: std::mem::take(&mut self.compose_to),
                            subject: std::mem::take(&mut self.compose_subject),
                            body: std::mem::take(&mut self.compose_body),
                            date: "2026-12-30".into(),
                        });
                        self.status = "Queued locally (no network sent)".into();
                    }
                });
            }
            1 => {
                ui.heading("Calendar");
                for ev in &self.store.events {
                    ui.label(format!("{} {} — {}", ev.date, ev.time, ev.title));
                }
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_event_title)
                            .hint_text("Event title"),
                    );
                    if ui.button("+ Add Event").clicked() && !self.new_event_title.trim().is_empty()
                    {
                        self.store.events.push(CalEvent {
                            date: "2027-01-05".into(),
                            time: "14:00".into(),
                            title: std::mem::take(&mut self.new_event_title),
                        });
                    }
                });
            }
            2 => {
                ui.heading("Contacts");
                for c in &self.store.contacts {
                    ui.label(format!(
                        "{}  <{}>  {}  ({})",
                        c.name, c.email, c.phone, c.org
                    ));
                }
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_contact_name)
                            .hint_text("Contact name"),
                    );
                    if ui.button("+ Add Contact").clicked()
                        && !self.new_contact_name.trim().is_empty()
                    {
                        let n = std::mem::take(&mut self.new_contact_name);
                        self.store.contacts.push(Contact {
                            email: format!("{}@example.local", n.to_lowercase().replace(' ', ".")),
                            name: n,
                            phone: String::new(),
                            org: String::new(),
                        });
                    }
                });
            }
            _ => {
                ui.heading("Tasks & Reminders");
                for t in &mut self.store.tasks {
                    ui.checkbox(&mut t.done, format!("{} (due {})", t.title, t.due));
                }
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.new_task).hint_text("New task..."));
                    if ui.button("+ Add").clicked() && !self.new_task.trim().is_empty() {
                        self.store.tasks.push(TaskItem {
                            done: false,
                            due: "2027-01-10".into(),
                            title: std::mem::take(&mut self.new_task),
                        });
                    }
                });
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Mail — Offline Mail, Calendar & Tasks",
        [1100.0, 700.0],
        |cc| Box::new(MailApp::new(cc)),
    )
}
