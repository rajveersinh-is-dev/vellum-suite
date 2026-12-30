//! Vellum Press — Offline Desktop Publishing with draggable frames, rulers,
//! bleed/crop marks, CMYK-aware print-ready PDF export, and templates.

use eframe::egui;
use serde::{Deserialize, Serialize};
use vellum_core::{ColorRgba, PageSize, SuitePreferences};
use vellum_pdf::{PdfDocument, PdfFont, PdfPage};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_status_bar, pick_open_file, pick_save_file,
    run_vellum_app, to_egui_color,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum FrameKind {
    Text,
    Banner,
    ImagePlaceholder,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LayoutFrame {
    id: u64,
    kind: FrameKind,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    content: String,
    fill: ColorRgba,
    font_size: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Publication {
    title: String,
    page_size: PageSize,
    #[serde(default)]
    bleed_pt: f32,
    #[serde(default)]
    use_cmyk: bool,
    pages: Vec<Vec<LayoutFrame>>,
}

impl Publication {
    fn template(name: &str) -> Self {
        match name {
            "card" => Self {
                title: "Business Card".into(),
                page_size: PageSize::BusinessCard,
                bleed_pt: 9.0,
                use_cmyk: true,
                pages: vec![vec![
                    LayoutFrame { id: 1, kind: FrameKind::Banner, x: 0.0, y: 0.0, w: 252.0, h: 36.0, content: "VELLUM STUDIO".into(), fill: ColorRgba::rgb(13, 148, 136), font_size: 13.0 },
                    LayoutFrame { id: 2, kind: FrameKind::Text, x: 18.0, y: 54.0, w: 216.0, h: 64.0, content: "Your Name\nPrincipal Engineer\nhello@example.local".into(), fill: ColorRgba::WHITE, font_size: 11.0 },
                ]],
            },
            "brochure" => Self {
                title: "Tri-Fold Brochure".into(),
                page_size: PageSize::Letter,
                bleed_pt: 9.0,
                use_cmyk: true,
                pages: vec![vec![
                    LayoutFrame { id: 1, kind: FrameKind::Banner, x: 36.0, y: 36.0, w: 540.0, h: 72.0, content: "Product Brochure".into(), fill: ColorRgba::rgb(13, 148, 136), font_size: 24.0 },
                    LayoutFrame { id: 2, kind: FrameKind::Text, x: 36.0, y: 128.0, w: 258.0, h: 200.0, content: "Column 1: Overview of features and offline guarantees.".into(), fill: ColorRgba::rgb(248, 250, 252), font_size: 12.0 },
                    LayoutFrame { id: 3, kind: FrameKind::Text, x: 318.0, y: 128.0, w: 258.0, h: 200.0, content: "Column 2: Benchmarks, specs, and local licensing.".into(), fill: ColorRgba::rgb(248, 250, 252), font_size: 12.0 },
                ]],
            },
            _ => Self {
                title: "Event Flyer".into(),
                page_size: PageSize::Letter,
                bleed_pt: 9.0,
                use_cmyk: false,
                pages: vec![vec![
                    LayoutFrame { id: 1, kind: FrameKind::Banner, x: 48.0, y: 48.0, w: 516.0, h: 88.0, content: "COMMUNITY SUMMIT 2027".into(), fill: ColorRgba::rgb(13, 148, 136), font_size: 26.0 },
                    LayoutFrame { id: 2, kind: FrameKind::ImagePlaceholder, x: 48.0, y: 160.0, w: 516.0, h: 200.0, content: "Hero Artwork Frame".into(), fill: ColorRgba::rgb(241, 245, 249), font_size: 14.0 },
                    LayoutFrame { id: 3, kind: FrameKind::Text, x: 48.0, y: 384.0, w: 516.0, h: 120.0, content: "Join us offline for fast software craft.\nLocation: Local Hall  |  Entry: Free".into(), fill: ColorRgba::WHITE, font_size: 15.0 },
                ]],
            },
        }
    }

    fn to_pdf(&self) -> PdfDocument {
        let (pw, ph) = self.page_size.dimensions_pt();
        let bleed = self.bleed_pt.max(0.0);
        let mut doc = PdfDocument::new(&self.title);
        for frames in &self.pages {
            let mut page = PdfPage::new(pw + bleed * 2.0, ph + bleed * 2.0);
            for f in frames {
                if self.use_cmyk {
                    page.fill_rect_cmyk(f.x + bleed, f.y + bleed, f.w, f.h, f.fill);
                } else {
                    page.fill_rect(f.x + bleed, f.y + bleed, f.w, f.h, f.fill);
                }
                page.stroke_rect(
                    f.x + bleed,
                    f.y + bleed,
                    f.w,
                    f.h,
                    ColorRgba::rgb(203, 213, 225),
                    0.75,
                );
                let fg = if f.kind == FrameKind::Banner {
                    ColorRgba::WHITE
                } else {
                    ColorRgba::BLACK
                };
                let font = if f.kind == FrameKind::Banner {
                    PdfFont::HelveticaBold
                } else {
                    PdfFont::Helvetica
                };
                page.draw_wrapped_text(
                    &f.content,
                    f.x + bleed + 12.0,
                    f.y + bleed + 14.0,
                    (f.w - 24.0).max(40.0),
                    font,
                    f.font_size,
                    1.35,
                    fg,
                );
            }
            if bleed > 0.0 {
                page.draw_crop_marks(bleed);
            }
            doc.add_page(page);
        }
        doc
    }
}

struct PressApp {
    pub_: Publication,
    active_page: usize,
    sel_frame: usize,
    show_guides: bool,
    status: String,
    prefs: SuitePreferences,
}

impl PressApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, ColorRgba::rgb(13, 148, 136));
        Self {
            pub_: Publication::template("flyer"),
            active_page: 0,
            sel_frame: 0,
            show_guides: true,
            status: "Ready (offline) — Drag frames on canvas".into(),
            prefs,
        }
    }
}

impl eframe::App for PressApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(13, 148, 136);
        let ctx = ui.ctx().clone();

        egui::Panel::top("press_top").show_inside(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Press",
                &self.pub_.title,
                false,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vprs...").clicked() {
                        if let Some(p) = pick_open_file("Vellum Press", &["vprs", "json"]) {
                            if let Ok(pb) = read_json::<Publication>(&p) {
                                self.pub_ = pb;
                                self.active_page = 0;
                            }
                        }
                        ui.close();
                    }
                    if ui.button("Save .vprs...").clicked() {
                        if let Some(p) = pick_save_file("Vellum Press", &["vprs"], "layout.vprs") {
                            let _ = atomic_write_json(&p, &self.pub_, self.prefs.max_backups);
                            self.status = "Saved".into();
                        }
                        ui.close();
                    }
                    if ui.button("Export Print PDF...").clicked() {
                        if let Some(p) = pick_save_file("PDF", &["pdf"], "print.pdf") {
                            let _ = self.pub_.to_pdf().save(&p);
                            self.status = format!("Exported {}", p.display());
                        }
                        ui.close();
                    }
                });
                ui.menu_button("Templates", |ui| {
                    if ui.button("Flyer").clicked() {
                        self.pub_ = Publication::template("flyer");
                        self.active_page = 0;
                        ui.close();
                    }
                    if ui.button("Brochure").clicked() {
                        self.pub_ = Publication::template("brochure");
                        self.active_page = 0;
                        ui.close();
                    }
                    if ui.button("Business Card").clicked() {
                        self.pub_ = Publication::template("card");
                        self.active_page = 0;
                        ui.close();
                    }
                });
                if ui.button("+ Text Frame").clicked() {
                    self.pub_.pages[self.active_page].push(LayoutFrame {
                        id: vellum_core::next_id(),
                        kind: FrameKind::Text,
                        x: 48.0,
                        y: 120.0,
                        w: 220.0,
                        h: 90.0,
                        content: "New text frame".into(),
                        fill: ColorRgba::WHITE,
                        font_size: 12.0,
                    });
                }
                if ui.button("+ Page").clicked() {
                    self.pub_.pages.push(Vec::new());
                    self.active_page = self.pub_.pages.len() - 1;
                }
                ui.checkbox(&mut self.show_guides, "Guides");
                ui.checkbox(&mut self.pub_.use_cmyk, "CMYK PDF");
                ui.add(
                    egui::DragValue::new(&mut self.pub_.bleed_pt)
                        .range(0.0..=36.0)
                        .prefix("Bleed "),
                );
            });
        });

        egui::Panel::bottom("press_bottom").show_inside(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "Page {} / {} | {} | Bleed: {:.0}pt",
                    self.active_page + 1,
                    self.pub_.pages.len(),
                    self.pub_.page_size.label(),
                    self.pub_.bleed_pt
                ),
            );
        });

        egui::Panel::right("press_props")
            .default_width(250.0)
            .show_inside(ui, |ui| {
                ui.heading("Frame Inspector");
                if let Some(frame) = self.pub_.pages[self.active_page].get_mut(self.sel_frame) {
                    ui.label("Content:");
                    ui.add(
                        egui::TextEdit::multiline(&mut frame.content)
                            .desired_rows(4)
                            .desired_width(f32::INFINITY),
                    );
                    ui.horizontal(|ui| {
                        ui.label("X");
                        ui.add(egui::DragValue::new(&mut frame.x));
                        ui.label("Y");
                        ui.add(egui::DragValue::new(&mut frame.y));
                    });
                    ui.horizontal(|ui| {
                        ui.label("W");
                        ui.add(egui::DragValue::new(&mut frame.w).range(20.0..=1000.0));
                        ui.label("H");
                        ui.add(egui::DragValue::new(&mut frame.h).range(20.0..=1000.0));
                    });
                    ui.add(
                        egui::DragValue::new(&mut frame.font_size)
                            .range(8.0..=48.0)
                            .prefix("Font "),
                    );
                }
            });

        egui::CentralPanel::default().show_inside(ui, |ui| {
            let (pw, ph) = self.pub_.page_size.dimensions_pt();
            let scale = 0.72f32;
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(pw * scale, ph * scale), egui::Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 2.0, egui::Color32::WHITE);
            painter.rect_stroke(
                rect,
                2.0,
                egui::Stroke::new(1.0, egui::Color32::GRAY),
                egui::StrokeKind::Outside,
            );
            if self.show_guides {
                let m = 36.0 * scale;
                let inner = rect.shrink(m);
                painter.rect_stroke(
                    inner,
                    0.0,
                    egui::Stroke::new(
                        0.75,
                        egui::Color32::from_rgba_unmultiplied(13, 148, 136, 90),
                    ),
                    egui::StrokeKind::Inside,
                );
            }
            for (i, f) in self.pub_.pages[self.active_page].iter_mut().enumerate() {
                let fr = egui::Rect::from_min_size(
                    egui::pos2(rect.left() + f.x * scale, rect.top() + f.y * scale),
                    egui::vec2(f.w * scale, f.h * scale),
                );
                let resp = ui.interact(
                    fr,
                    egui::Id::new(("press_f", f.id)),
                    egui::Sense::click_and_drag(),
                );
                if resp.clicked() {
                    self.sel_frame = i;
                }
                if resp.dragged() {
                    f.x = (f.x + resp.drag_delta().x / scale).max(0.0);
                    f.y = (f.y + resp.drag_delta().y / scale).max(0.0);
                }
                painter.rect_filled(fr, 2.0, to_egui_color(f.fill));
                let border = if i == self.sel_frame {
                    to_egui_color(accent)
                } else {
                    egui::Color32::from_gray(190)
                };
                painter.rect_stroke(
                    fr,
                    2.0,
                    egui::Stroke::new(1.5, border),
                    egui::StrokeKind::Inside,
                );
                let fg = if f.kind == FrameKind::Banner {
                    egui::Color32::WHITE
                } else {
                    egui::Color32::BLACK
                };
                painter.text(
                    fr.left_top() + egui::vec2(8.0, 8.0),
                    egui::Align2::LEFT_TOP,
                    &f.content,
                    egui::FontId::proportional((f.font_size * scale).max(8.0)),
                    fg,
                );
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Press — Offline Publishing",
        [1120.0, 720.0],
        |cc| Box::new(PressApp::new(cc)),
    )
}
