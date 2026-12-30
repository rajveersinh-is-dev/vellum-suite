//! Vellum Flow — Offline Diagramming & Flowchart app with orthogonal/straight
//! connectors, arrowheads, stencils, SVG import & export, and PDF export.

use eframe::egui;
use serde::{Deserialize, Serialize};
use vellum_core::{ColorRgba, SuitePreferences};
use vellum_formats::{SvgElement, parse_svg_elements, svg_document, xml_escape};
use vellum_pdf::{PdfDocument, PdfFont, PdfPage};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_status_bar, pick_open_file, pick_save_file,
    run_vellum_app, to_egui_color,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum NodeKind {
    Process,
    Decision,
    StartEnd,
    Database,
    Actor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum RouteMode {
    Straight,
    Orthogonal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FlowNode {
    id: u64,
    kind: NodeKind,
    label: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: ColorRgba,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Edge {
    from: u64,
    to: u64,
    label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Diagram {
    title: String,
    #[serde(default = "default_route")]
    route: RouteMode,
    nodes: Vec<FlowNode>,
    edges: Vec<Edge>,
}

fn default_route() -> RouteMode {
    RouteMode::Orthogonal
}

impl Diagram {
    fn sample() -> Self {
        Self {
            title: "Offline Workflow".into(),
            route: RouteMode::Orthogonal,
            nodes: vec![
                FlowNode {
                    id: 1,
                    kind: NodeKind::StartEnd,
                    label: "Start".into(),
                    x: 60.0,
                    y: 80.0,
                    w: 120.0,
                    h: 48.0,
                    color: ColorRgba::rgb(224, 242, 254),
                },
                FlowNode {
                    id: 2,
                    kind: NodeKind::Process,
                    label: "Edit Locally".into(),
                    x: 240.0,
                    y: 80.0,
                    w: 140.0,
                    h: 52.0,
                    color: ColorRgba::WHITE,
                },
                FlowNode {
                    id: 3,
                    kind: NodeKind::Decision,
                    label: "Valid?".into(),
                    x: 440.0,
                    y: 80.0,
                    w: 120.0,
                    h: 52.0,
                    color: ColorRgba::rgb(254, 243, 199),
                },
                FlowNode {
                    id: 4,
                    kind: NodeKind::Database,
                    label: "Atomic Save".into(),
                    x: 620.0,
                    y: 80.0,
                    w: 140.0,
                    h: 52.0,
                    color: ColorRgba::rgb(220, 252, 231),
                },
            ],
            edges: vec![
                Edge {
                    from: 1,
                    to: 2,
                    label: "".into(),
                },
                Edge {
                    from: 2,
                    to: 3,
                    label: "check".into(),
                },
                Edge {
                    from: 3,
                    to: 4,
                    label: "yes".into(),
                },
            ],
        }
    }

    fn from_svg(svg: &str) -> Self {
        let mut nodes = Vec::new();
        for el in parse_svg_elements(svg) {
            if let SvgElement::Rect {
                x, y, w, h, fill, ..
            } = el
            {
                let col = fill
                    .as_deref()
                    .and_then(ColorRgba::from_hex)
                    .unwrap_or(ColorRgba::WHITE);
                nodes.push(FlowNode {
                    id: vellum_core::next_id(),
                    kind: NodeKind::Process,
                    label: format!("Node {}", nodes.len() + 1),
                    x,
                    y,
                    w,
                    h,
                    color: col,
                });
            }
        }
        Self {
            title: "Imported SVG".into(),
            route: RouteMode::Orthogonal,
            nodes,
            edges: Vec::new(),
        }
    }

    fn to_svg(&self) -> String {
        let mut body = String::from(
            "<defs><marker id=\"arrow\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"6\" markerHeight=\"6\" orient=\"auto-start-reverse\"><path d=\"M 0 0 L 10 5 L 0 10 z\" fill=\"#475569\"/></marker></defs>\n",
        );
        for e in &self.edges {
            if let (Some(a), Some(b)) = (
                self.nodes.iter().find(|n| n.id == e.from),
                self.nodes.iter().find(|n| n.id == e.to),
            ) {
                let (x1, y1, x2, y2) = (
                    a.x + a.w * 0.5,
                    a.y + a.h * 0.5,
                    b.x + b.w * 0.5,
                    b.y + b.h * 0.5,
                );
                if self.route == RouteMode::Orthogonal {
                    let mid = (x1 + x2) * 0.5;
                    body.push_str(&format!("<polyline points=\"{x1},{y1} {mid},{y1} {mid},{y2} {x2},{y2}\" fill=\"none\" stroke=\"#475569\" stroke-width=\"2\" marker-end=\"url(#arrow)\"/>\n"));
                } else {
                    body.push_str(&format!("<line x1=\"{x1}\" y1=\"{y1}\" x2=\"{x2}\" y2=\"{y2}\" stroke=\"#475569\" stroke-width=\"2\" marker-end=\"url(#arrow)\"/>\n"));
                }
            }
        }
        for n in &self.nodes {
            let rx = if n.kind == NodeKind::StartEnd { 24 } else { 6 };
            body.push_str(&format!(
                "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{rx}\" fill=\"{}\" stroke=\"#0284C7\" stroke-width=\"1.5\"/>\n<text x=\"{}\" y=\"{}\" font-family=\"sans-serif\" font-size=\"13\" text-anchor=\"middle\">{}</text>\n",
                n.x, n.y, n.w, n.h, n.color.to_hash_hex(), n.x + n.w * 0.5, n.y + n.h * 0.5 + 4.0, xml_escape(&n.label)
            ));
        }
        svg_document(860.0, 500.0, &body)
    }

    fn to_pdf(&self) -> PdfDocument {
        let mut doc = PdfDocument::new(&self.title);
        let mut page = PdfPage::new(792.0, 612.0);
        page.draw_text(
            &self.title,
            40.0,
            32.0,
            PdfFont::HelveticaBold,
            16.0,
            ColorRgba::rgb(2, 132, 199),
        );
        for e in &self.edges {
            if let (Some(a), Some(b)) = (
                self.nodes.iter().find(|n| n.id == e.from),
                self.nodes.iter().find(|n| n.id == e.to),
            ) {
                page.draw_arrow(
                    a.x + a.w,
                    a.y + a.h * 0.5 + 40.0,
                    b.x,
                    b.y + b.h * 0.5 + 40.0,
                    ColorRgba::rgb(71, 85, 105),
                    1.5,
                );
            }
        }
        for n in &self.nodes {
            let rad = if n.kind == NodeKind::StartEnd {
                18.0
            } else {
                5.0
            };
            page.fill_rounded_rect(n.x, n.y + 40.0, n.w, n.h, rad, n.color);
            page.stroke_rect(n.x, n.y + 40.0, n.w, n.h, ColorRgba::rgb(2, 132, 199), 1.25);
            page.draw_text(
                &n.label,
                n.x + 12.0,
                n.y + 58.0,
                PdfFont::Helvetica,
                11.0,
                ColorRgba::BLACK,
            );
        }
        doc.add_page(page);
        doc
    }
}

struct FlowApp {
    diag: Diagram,
    sel_node: usize,
    snap_grid: bool,
    status: String,
    prefs: SuitePreferences,
}

impl FlowApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, ColorRgba::rgb(2, 132, 199));
        Self {
            diag: Diagram::sample(),
            sel_node: 0,
            snap_grid: true,
            status: "Ready (offline) — Drag nodes, switch routing, import/export SVG".into(),
            prefs,
        }
    }
}

impl eframe::App for FlowApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(2, 132, 199);
        let ctx = ui.ctx().clone();

        egui::Panel::top("flow_top").show_inside(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Flow",
                &self.diag.title,
                false,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vflw...").clicked() {
                        if let Some(p) = pick_open_file("Vellum Flow", &["vflw", "json"]) {
                            if let Ok(d) = read_json::<Diagram>(&p) {
                                self.diag = d;
                            }
                        }
                        ui.close();
                    }
                    if ui.button("Import SVG...").clicked() {
                        if let Some(p) = pick_open_file("SVG", &["svg"]) {
                            if let Ok(s) = std::fs::read_to_string(&p) {
                                self.diag = Diagram::from_svg(&s);
                                self.status = "Imported SVG shapes".into();
                            }
                        }
                        ui.close();
                    }
                    if ui.button("Save .vflw...").clicked() {
                        if let Some(p) = pick_save_file("Vellum Flow", &["vflw"], "diagram.vflw") {
                            let _ = atomic_write_json(&p, &self.diag, self.prefs.max_backups);
                        }
                        ui.close();
                    }
                    if ui.button("Export SVG...").clicked() {
                        if let Some(p) = pick_save_file("SVG", &["svg"], "diagram.svg") {
                            let _ = std::fs::write(&p, self.diag.to_svg());
                            self.status = "Exported SVG".into();
                        }
                        ui.close();
                    }
                    if ui.button("Export PDF...").clicked() {
                        if let Some(p) = pick_save_file("PDF", &["pdf"], "diagram.pdf") {
                            let _ = self.diag.to_pdf().save(&p);
                            self.status = "Exported PDF".into();
                        }
                        ui.close();
                    }
                });
                if ui.button("+ Process").clicked() {
                    self.diag.nodes.push(FlowNode {
                        id: vellum_core::next_id(),
                        kind: NodeKind::Process,
                        label: "Step".into(),
                        x: 80.0 + self.diag.nodes.len() as f32 * 24.0,
                        y: 200.0,
                        w: 130.0,
                        h: 50.0,
                        color: ColorRgba::WHITE,
                    });
                }
                if ui.button("+ Decision").clicked() {
                    self.diag.nodes.push(FlowNode {
                        id: vellum_core::next_id(),
                        kind: NodeKind::Decision,
                        label: "Check?".into(),
                        x: 100.0 + self.diag.nodes.len() as f32 * 24.0,
                        y: 200.0,
                        w: 120.0,
                        h: 52.0,
                        color: ColorRgba::rgb(254, 243, 199),
                    });
                }
                if ui.button("+ Database").clicked() {
                    self.diag.nodes.push(FlowNode {
                        id: vellum_core::next_id(),
                        kind: NodeKind::Database,
                        label: "Store".into(),
                        x: 120.0 + self.diag.nodes.len() as f32 * 24.0,
                        y: 200.0,
                        w: 120.0,
                        h: 52.0,
                        color: ColorRgba::rgb(220, 252, 231),
                    });
                }
                if ui.button("Connect -> Next").clicked()
                    && self.sel_node + 1 < self.diag.nodes.len()
                {
                    let a = self.diag.nodes[self.sel_node].id;
                    let b = self.diag.nodes[self.sel_node + 1].id;
                    self.diag.edges.push(Edge {
                        from: a,
                        to: b,
                        label: String::new(),
                    });
                }
                ui.selectable_value(&mut self.diag.route, RouteMode::Orthogonal, "Orthogonal");
                ui.selectable_value(&mut self.diag.route, RouteMode::Straight, "Straight");
                ui.checkbox(&mut self.snap_grid, "Snap");
            });
        });

        egui::Panel::bottom("flow_bottom").show_inside(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} node(s) | {} connector(s)",
                    self.diag.nodes.len(),
                    self.diag.edges.len()
                ),
            );
        });

        egui::Panel::right("flow_props")
            .default_width(220.0)
            .show_inside(ui, |ui| {
                ui.heading("Node Properties");
                if let Some(n) = self.diag.nodes.get_mut(self.sel_node) {
                    ui.text_edit_singleline(&mut n.label);
                    ui.horizontal(|ui| {
                        ui.label("X");
                        ui.add(egui::DragValue::new(&mut n.x));
                        ui.label("Y");
                        ui.add(egui::DragValue::new(&mut n.y));
                    });
                }
            });

        egui::CentralPanel::default().show_inside(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            let painter = ui.painter_at(rect);
            let stroke = egui::Stroke::new(2.0, egui::Color32::from_rgb(71, 85, 105));
            for e in &self.diag.edges {
                if let (Some(a), Some(b)) = (
                    self.diag.nodes.iter().find(|n| n.id == e.from),
                    self.diag.nodes.iter().find(|n| n.id == e.to),
                ) {
                    let p1 = rect.min + egui::vec2(a.x + a.w, a.y + a.h * 0.5);
                    let p2 = rect.min + egui::vec2(b.x, b.y + b.h * 0.5);
                    if self.diag.route == RouteMode::Orthogonal {
                        let mid_x = (p1.x + p2.x) * 0.5;
                        painter.line_segment([p1, egui::pos2(mid_x, p1.y)], stroke);
                        painter.line_segment(
                            [egui::pos2(mid_x, p1.y), egui::pos2(mid_x, p2.y)],
                            stroke,
                        );
                        painter.line_segment([egui::pos2(mid_x, p2.y), p2], stroke);
                    } else {
                        painter.line_segment([p1, p2], stroke);
                    }
                    // Arrowhead
                    let tip = p2;
                    painter.add(egui::Shape::convex_polygon(
                        vec![
                            tip,
                            tip + egui::vec2(-8.0, -4.5),
                            tip + egui::vec2(-8.0, 4.5),
                        ],
                        egui::Color32::from_rgb(71, 85, 105),
                        egui::Stroke::NONE,
                    ));
                }
            }
            for (i, n) in self.diag.nodes.iter_mut().enumerate() {
                let nr = egui::Rect::from_min_size(
                    rect.min + egui::vec2(n.x, n.y),
                    egui::vec2(n.w, n.h),
                );
                let resp = ui.interact(
                    nr,
                    egui::Id::new(("flow_node", n.id)),
                    egui::Sense::click_and_drag(),
                );
                if resp.clicked() {
                    self.sel_node = i;
                }
                if resp.dragged() {
                    n.x += resp.drag_delta().x;
                    n.y += resp.drag_delta().y;
                    if self.snap_grid {
                        n.x = (n.x / 10.0).round() * 10.0;
                        n.y = (n.y / 10.0).round() * 10.0;
                    }
                }
                let rounding = if n.kind == NodeKind::StartEnd {
                    20.0
                } else {
                    6.0
                };
                painter.rect_filled(nr, rounding, to_egui_color(n.color));
                painter.rect_stroke(
                    nr,
                    rounding,
                    egui::Stroke::new(
                        if i == self.sel_node { 2.5 } else { 1.2 },
                        to_egui_color(accent),
                    ),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    nr.center(),
                    egui::Align2::CENTER_CENTER,
                    &n.label,
                    egui::FontId::proportional(13.0),
                    egui::Color32::BLACK,
                );
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Flow — Offline Diagramming",
        [1120.0, 700.0],
        |cc| Box::new(FlowApp::new(cc)),
    )
}
