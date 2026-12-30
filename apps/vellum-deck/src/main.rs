//! Vellum Deck — Offline Presentation Editor with draggable slide elements,
//! z-order layers, embedded charts/tables from Vellum interop clipboard,
//! Command Palette (Ctrl+K), presenter mode, and PPTX/ODP/SVG/PDF export.

use eframe::egui;
use std::path::PathBuf;
use vellum_core::{
    ColorRgba, HistoryStack, SuitePreferences,
    interchange::{InterchangeEnvelope, VellumPayload},
};
use vellum_deck_engine::{
    DeckTheme, Presentation, ShapeKind, SlideElement, SlideLayout, TransitionKind,
};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_chart, draw_command_palette, draw_status_bar,
    pick_open_file, pick_save_file, run_vellum_app, to_egui_color,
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
    sel_el: Option<usize>,
    palette_open: bool,
    palette_query: String,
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
            status: "Ready (offline) — Drag shapes or paste Grid charts".into(),
            prefs,
            present_mode: false,
            new_bullet: String::new(),
            sel_el: None,
            palette_open: false,
            palette_query: String::new(),
        }
    }

    fn paste_interop(&mut self) {
        match InterchangeEnvelope::load_local() {
            Ok(env) => {
                self.history.push(self.deck.clone());
                let slide = &mut self.deck.slides[self.deck.active_slide];
                match env.payload {
                    VellumPayload::Chart(spec) => {
                        slide.chart = Some(spec);
                        self.status = format!("Embedded chart from Vellum {}", env.source_app);
                    }
                    VellumPayload::Table(tbl) => {
                        let mut rows = vec![tbl.headers];
                        rows.extend(tbl.rows);
                        slide.table = Some(rows);
                        self.status = format!("Embedded table from Vellum {}", env.source_app);
                    }
                    _ => self.status = "Clipboard does not hold a Chart or Table".into(),
                }
                self.dirty = true;
            }
            Err(e) => self.status = format!("Interop paste: {e}"),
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
        if let Some(p) = pick_open_file("Presentations", &["vdck", "json", "pptx", "odp"]) {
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
            let res = match ext.as_str() {
                "pptx" => std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Presentation::import_pptx_bytes(&stem, &b)),
                "odp" => std::fs::read(&p)
                    .map_err(Into::into)
                    .and_then(|b| Presentation::import_odp_bytes(&stem, &b)),
                _ => read_json::<Presentation>(&p),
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

        let cmds = [
            ("Start Presentation", "F5"),
            ("Paste Chart/Table from Vellum Clipboard", ""),
            ("Export PPTX", ""),
            ("Export ODP", ""),
            ("Export SVG", ""),
            ("Export PDF", ""),
        ];
        if let Some(i) =
            draw_command_palette(&ctx, &mut self.palette_open, &mut self.palette_query, &cmds)
        {
            match i {
                0 => self.present_mode = true,
                1 => self.paste_interop(),
                2 => {
                    if let Some(p) = pick_save_file("PPTX", &["pptx"], "deck.pptx") {
                        let _ = self
                            .deck
                            .export_pptx_bytes()
                            .and_then(|b| std::fs::write(&p, b).map_err(Into::into));
                    }
                }
                3 => {
                    if let Some(p) = pick_save_file("ODP", &["odp"], "deck.odp") {
                        let _ = self
                            .deck
                            .export_odp_bytes()
                            .and_then(|b| std::fs::write(&p, b).map_err(Into::into));
                    }
                }
                4 => {
                    if let Some(p) = pick_save_file("SVG", &["svg"], "slide.svg") {
                        let svg = self.deck.slides[self.deck.active_slide].to_svg(&self.deck.theme);
                        let _ = std::fs::write(&p, svg);
                    }
                }
                5 => {
                    if let Some(p) = pick_save_file("PDF", &["pdf"], "deck.pdf") {
                        let _ = self.deck.to_pdf().save(&p);
                    }
                }
                _ => {}
            }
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
                        }
                        ui.close();
                    }
                    if ui.button("Export ODP...").clicked() {
                        if let Some(p) = pick_save_file("ODP", &["odp"], "deck.odp") {
                            let _ = self
                                .deck
                                .export_odp_bytes()
                                .and_then(|b| std::fs::write(&p, b).map_err(Into::into));
                        }
                        ui.close();
                    }
                    if ui.button("Export Slide SVG...").clicked() {
                        if let Some(p) = pick_save_file("SVG", &["svg"], "slide.svg") {
                            let svg =
                                self.deck.slides[self.deck.active_slide].to_svg(&self.deck.theme);
                            let _ = std::fs::write(&p, svg);
                        }
                        ui.close();
                    }
                    if ui.button("Export PDF...").clicked() {
                        if let Some(p) = pick_save_file("PDF", &["pdf"], "deck.pdf") {
                            let _ = self.deck.to_pdf().save(&p);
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
                    let sx = self.deck.snap(60.0);
                    let sy = self.deck.snap(160.0);
                    let s = &mut self.deck.slides[self.deck.active_slide];
                    s.elements.push(SlideElement {
                        id: vellum_core::next_id(),
                        x: sx,
                        y: sy,
                        w: 170.0,
                        h: 56.0,
                        text: "Draggable Shape".into(),
                        shape: ShapeKind::RoundedRect,
                        fill: ColorRgba::rgb(254, 243, 199),
                        stroke: accent,
                        text_color: ColorRgba::BLACK,
                        font_size: 13.0,
                        group_id: None,
                    });
                    self.sel_el = Some(s.elements.len() - 1);
                    self.dirty = true;
                }
                if ui.button("Paste Interop").clicked() {
                    self.paste_interop();
                }
                if let Some(si) = self.sel_el {
                    if ui.small_button("Front").clicked() {
                        self.deck.slides[self.deck.active_slide].bring_to_front(si);
                    }
                    if ui.small_button("Back").clicked() {
                        self.deck.slides[self.deck.active_slide].send_to_back(si);
                    }
                }
                if ui.button("Align L").clicked() {
                    self.deck.slides[self.deck.active_slide].align_elements_left(48.0);
                }
                if ui.button("Clean").clicked() {
                    self.deck.theme = DeckTheme::vellum_light();
                }
                if ui.button("Midnight").clicked() {
                    self.deck.theme = DeckTheme::midnight();
                }
                if ui.button("Amber").clicked() {
                    self.deck.theme = DeckTheme::amber_studio();
                }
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

        egui::Panel::left("deck_slides")
            .default_size(180.0)
            .show_inside(ui, |ui| {
                ui.heading("Slides");
                for i in 0..self.deck.slides.len() {
                    if ui
                        .selectable_label(
                            i == self.deck.active_slide,
                            format!("{}. {}", i + 1, self.deck.slides[i].title),
                        )
                        .clicked()
                    {
                        self.deck.active_slide = i;
                        self.sel_el = None;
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

            let bg = to_egui_color(
                slide
                    .background_override
                    .unwrap_or(self.deck.theme.background),
            );
            egui::Frame::new()
                .fill(bg)
                .corner_radius(6)
                .inner_margin(20.0)
                .show(ui, |ui| {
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
                                .desired_width(260.0),
                        );
                        if ui.small_button("+ Add").clicked() && !self.new_bullet.trim().is_empty()
                        {
                            slide.bullets.push(std::mem::take(&mut self.new_bullet));
                            self.dirty = true;
                        }
                    });
                    if let Some(chart) = &slide.chart {
                        ui.add_space(6.0);
                        draw_chart(ui, chart, 130.0);
                    }
                    if !slide.elements.is_empty() {
                        let (canvas, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 160.0),
                            egui::Sense::hover(),
                        );
                        let painter = ui.painter_at(canvas);
                        for (ei, el) in slide.elements.iter_mut().enumerate() {
                            let er = egui::Rect::from_min_size(
                                canvas.min + egui::vec2(el.x, el.y - 120.0),
                                egui::vec2(el.w, el.h),
                            );
                            let resp = ui.interact(
                                er,
                                egui::Id::new(("deck_el", el.id)),
                                egui::Sense::click_and_drag(),
                            );
                            if resp.clicked() {
                                self.sel_el = Some(ei);
                            }
                            if resp.dragged() {
                                el.x += resp.drag_delta().x;
                                el.y += resp.drag_delta().y;
                                self.dirty = true;
                            }
                            painter.rect_filled(er, 6.0, to_egui_color(el.fill));
                            painter.rect_stroke(
                                er,
                                6.0,
                                egui::Stroke::new(
                                    if self.sel_el == Some(ei) { 2.5 } else { 1.2 },
                                    to_egui_color(el.stroke),
                                ),
                                egui::StrokeKind::Inside,
                            );
                            painter.text(
                                er.center(),
                                egui::Align2::CENTER_CENTER,
                                &el.text,
                                egui::FontId::proportional(el.font_size),
                                to_egui_color(el.text_color),
                            );
                        }
                    }
                });

            ui.add_space(8.0);
            ui.label("Speaker Notes:");
            ui.add(
                egui::TextEdit::multiline(&mut slide.notes)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Deck — Offline Presentations",
        [1140.0, 740.0],
        |cc| Box::new(DeckApp::new(cc)),
    )
}
