//! Vellum Deck — Ultra-lightweight, fully offline Presentation application.

use eframe::egui;
use std::path::PathBuf;
use vellum_core::{ColorRgba, HistoryStack, SuitePreferences};
use vellum_deck_engine::{
    DeckTheme, Presentation, ShapeKind, SlideElement, SlideLayout, TransitionKind,
};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_status_bar, pick_open_file, pick_save_file,
    run_vellum_app, to_egui_color,
};

struct DeckApp {
    deck: Presentation,
    history: HistoryStack<Presentation>,
    path: Option<PathBuf>,
    dirty: bool,
    status: String,
    prefs: SuitePreferences,
    present_mode: bool,
    new_bullet: String,
}

impl DeckApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        let accent = ColorRgba::rgb(217, 119, 6);
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, accent);
        Self {
            deck: Presentation::new("Vellum Suite Overview"),
            history: HistoryStack::new(64),
            path: None,
            dirty: false,
            status: "Ready (offline)".into(),
            prefs,
            present_mode: false,
            new_bullet: String::new(),
        }
    }

    fn save_native(&mut self, save_as: bool) {
        let target = if save_as || self.path.is_none() {
            pick_save_file("Vellum Deck", &["vdck", "json"], "presentation.vdck")
        } else {
            self.path.clone()
        };
        if let Some(p) = target {
            match atomic_write_json(&p, &self.deck, self.prefs.max_backups) {
                Ok(()) => {
                    self.path = Some(p.clone());
                    self.dirty = false;
                    self.status = format!("Saved {}", p.display());
                }
                Err(e) => self.status = format!("Save failed: {e}"),
            }
        }
    }

    fn open_any(&mut self) {
        if let Some(p) = pick_open_file("Presentations", &["vdck", "json", "pptx"]) {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Deck")
                .to_string();
            let res = if ext == "pptx" {
                std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Presentation::import_pptx_bytes(&stem, &b))
            } else {
                read_json::<Presentation>(&p)
            };
            match res {
                Ok(d) => {
                    self.history.push(self.deck.clone());
                    self.deck = d;
                    self.dirty = false;
                    self.status = format!("Opened {}", p.display());
                }
                Err(e) => self.status = format!("Open failed: {e}"),
            }
        }
    }
}

impl eframe::App for DeckApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(217, 119, 6);
        let ctx = ui.ctx().clone();

        // Keyboard navigation in presentation mode
        if self.present_mode {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.present_mode = false;
            }
            if ctx
                .input(|i| i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::Space))
            {
                if self.deck.active_slide + 1 < self.deck.slides.len() {
                    self.deck.active_slide += 1;
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) && self.deck.active_slide > 0 {
                self.deck.active_slide -= 1;
            }
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let slide = &self.deck.slides[self.deck.active_slide];
                let bg = to_egui_color(
                    slide
                        .background_override
                        .unwrap_or(self.deck.theme.background),
                );
                let rect = ui.available_rect_before_wrap();
                ui.painter().rect_filled(rect, 0.0, bg);
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 12.0)),
                    0.0,
                    to_egui_color(self.deck.theme.accent),
                );
                ui.painter().text(
                    egui::pos2(rect.left() + 64.0, rect.top() + 80.0),
                    egui::Align2::LEFT_TOP,
                    &slide.title,
                    egui::FontId::proportional(40.0),
                    to_egui_color(self.deck.theme.title_color),
                );
                let mut y = rect.top() + 160.0;
                if !slide.subtitle.is_empty() {
                    ui.painter().text(
                        egui::pos2(rect.left() + 64.0, y),
                        egui::Align2::LEFT_TOP,
                        &slide.subtitle,
                        egui::FontId::proportional(24.0),
                        to_egui_color(self.deck.theme.body_color),
                    );
                    y += 44.0;
                }
                for b in &slide.bullets {
                    ui.painter().text(
                        egui::pos2(rect.left() + 80.0, y),
                        egui::Align2::LEFT_TOP,
                        format!("•  {b}"),
                        egui::FontId::proportional(24.0),
                        to_egui_color(self.deck.theme.body_color),
                    );
                    y += 40.0;
                }
                ui.painter().text(
                    egui::pos2(rect.right() - 24.0, rect.bottom() - 20.0),
                    egui::Align2::RIGHT_BOTTOM,
                    format!(
                        "{} / {}  (Esc to exit)",
                        self.deck.active_slide + 1,
                        self.deck.slides.len()
                    ),
                    egui::FontId::proportional(13.0),
                    to_egui_color(self.deck.theme.body_color),
                );
            });
            return;
        }

        egui::Panel::top("deck_top").show_inside(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Deck",
                &self.deck.title,
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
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
                    if ui.button("Export PPTX...").clicked() {
                        if let Some(p) = pick_save_file("PPTX", &["pptx"], "deck.pptx") {
                            let _ = self
                                .deck
                                .export_pptx_bytes()
                                .and_then(|b| std::fs::write(&p, b).map_err(Into::into));
                            self.status = format!("Exported {}", p.display());
                        }
                        ui.close();
                    }
                    if ui.button("Export PDF...").clicked() {
                        if let Some(p) = pick_save_file("PDF", &["pdf"], "deck.pdf") {
                            let _ = self.deck.to_pdf().save(&p);
                            self.status = format!("Exported {}", p.display());
                        }
                        ui.close();
                    }
                });
                if ui.button("+ Slide").clicked() {
                    self.history.push(self.deck.clone());
                    self.deck.add_slide(SlideLayout::TitleAndContent);
                    self.dirty = true;
                }
                if ui.button("+ Shape").clicked() {
                    let s = &mut self.deck.slides[self.deck.active_slide];
                    s.elements.push(SlideElement {
                        id: vellum_core::next_id(),
                        x: self.deck.snap(120.0),
                        y: self.deck.snap(280.0),
                        w: 180.0,
                        h: 64.0,
                        text: "Callout Box".into(),
                        shape: ShapeKind::RoundedRect,
                        fill: ColorRgba::rgb(254, 243, 199),
                        stroke: accent,
                        text_color: ColorRgba::BLACK,
                        font_size: 14.0,
                    });
                    self.dirty = true;
                }
                ui.separator();
                if ui.button("Clean Theme").clicked() {
                    self.deck.theme = DeckTheme::vellum_light();
                }
                if ui.button("Midnight").clicked() {
                    self.deck.theme = DeckTheme::midnight();
                }
                if ui.button("Amber").clicked() {
                    self.deck.theme = DeckTheme::amber_studio();
                }
                ui.separator();
                ui.checkbox(&mut self.deck.grid_snap, "Snap");
                if ui.button("▶ Present").clicked() {
                    self.present_mode = true;
                }
            });
        });

        egui::Panel::bottom("deck_bottom").show_inside(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "Slide {} / {} | Theme: {}",
                    self.deck.active_slide + 1,
                    self.deck.slides.len(),
                    self.deck.theme.name
                ),
            );
        });

        // Slide sorter left panel
        egui::Panel::left("deck_slides")
            .default_width(180.0)
            .show_inside(ui, |ui| {
                ui.heading("Slides");
                for i in 0..self.deck.slides.len() {
                    let title = self.deck.slides[i].title.clone();
                    let selected = i == self.deck.active_slide;
                    if ui
                        .selectable_label(selected, format!("{}. {}", i + 1, title))
                        .clicked()
                    {
                        self.deck.active_slide = i;
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.small_button("Up").clicked() && self.deck.active_slide > 0 {
                        let i = self.deck.active_slide;
                        self.deck.move_slide(i, i - 1);
                    }
                    if ui.small_button("Down").clicked()
                        && self.deck.active_slide + 1 < self.deck.slides.len()
                    {
                        let i = self.deck.active_slide;
                        self.deck.move_slide(i, i + 1);
                    }
                    if ui.small_button("Del").clicked() && self.deck.slides.len() > 1 {
                        self.deck.slides.remove(self.deck.active_slide);
                        self.deck.active_slide =
                            self.deck.active_slide.min(self.deck.slides.len() - 1);
                    }
                });
            });

        // Slide editor center panel
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let slide = &mut self.deck.slides[self.deck.active_slide];
            ui.horizontal(|ui| {
                ui.label("Layout:");
                egui::ComboBox::from_id_salt("slide_layout")
                    .selected_text(slide.layout.label())
                    .show_ui(ui, |ui| {
                        for l in [
                            SlideLayout::Title,
                            SlideLayout::TitleAndContent,
                            SlideLayout::TwoColumn,
                            SlideLayout::SectionHeader,
                            SlideLayout::Blank,
                        ] {
                            ui.selectable_value(&mut slide.layout, l, l.label());
                        }
                    });
                ui.label("Transition:");
                egui::ComboBox::from_id_salt("slide_trans")
                    .selected_text(slide.transition.label())
                    .show_ui(ui, |ui| {
                        for t in [
                            TransitionKind::None,
                            TransitionKind::Fade,
                            TransitionKind::SlideLeft,
                            TransitionKind::SlideUp,
                            TransitionKind::Zoom,
                        ] {
                            ui.selectable_value(&mut slide.transition, t, t.label());
                        }
                    });
            });
            ui.separator();

            // Live slide preview frame
            let bg = to_egui_color(
                slide
                    .background_override
                    .unwrap_or(self.deck.theme.background),
            );
            egui::Frame::new()
                .fill(bg)
                .corner_radius(6)
                .inner_margin(24.0)
                .show(ui, |ui| {
                    ui.set_min_height(260.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut slide.title)
                            .font(egui::FontId::proportional(24.0))
                            .desired_width(f32::INFINITY),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut slide.subtitle)
                            .hint_text("Subtitle")
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(8.0);
                    let mut remove_b = None;
                    for (bi, b) in slide.bullets.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label("•");
                            ui.add(
                                egui::TextEdit::singleline(b)
                                    .desired_width(ui.available_width() - 32.0),
                            );
                            if ui.small_button("×").clicked() {
                                remove_b = Some(bi);
                            }
                        });
                    }
                    if let Some(i) = remove_b {
                        slide.bullets.remove(i);
                    }
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_bullet)
                                .hint_text("Add bullet point...")
                                .desired_width(280.0),
                        );
                        if ui.small_button("+ Add").clicked() && !self.new_bullet.trim().is_empty()
                        {
                            slide.bullets.push(std::mem::take(&mut self.new_bullet));
                            self.dirty = true;
                        }
                    });
                });

            ui.add_space(10.0);
            ui.label("Speaker Notes:");
            ui.add(
                egui::TextEdit::multiline(&mut slide.notes)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Deck — Offline Presentations",
        [1120.0, 720.0],
        |cc| Box::new(DeckApp::new(cc)),
    )
}
