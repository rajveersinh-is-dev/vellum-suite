//! Vellum Flow — Offline Diagramming & Flowchart app with all 5 stencil shapes
//! (Process, Decision diamond, Start/End pill, Database cylinder, Actor stick
//! figure), Straight/Orthogonal/Curved connectors with rotated arrowheads and
//! pill labels, layered auto-layout, layers, UML/ER packs, SVG & PDF export.

use eframe::egui;

#[allow(dead_code)]
mod flow_ops;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use vellum_core::{ColorRgba, HistoryStack, SuitePreferences};
use vellum_formats::{SvgElement, parse_svg_elements, svg_document, xml_escape};
use vellum_pdf::{PdfDocument, PdfFont, PdfPage, estimate_text_width};
use vellum_storage::{atomic_write_json, read_json};
use vellum_ui::{
    apply_vellum_theme, draw_app_header, draw_command_palette, draw_status_bar, pick_open_file,
    pick_save_file, run_vellum_app, to_egui_color,
};

const MIN_NODE_W: f32 = 48.0;
const MIN_NODE_H: f32 = 36.0;
const GRID_STEP: f32 = 10.0;
const ZOOM_LEVELS: &[f32] = &[0.5, 0.75, 1.0, 1.25, 1.5];

const NODE_COLOR_PRESETS: &[(&str, ColorRgba)] = &[
    ("White", ColorRgba::WHITE),
    ("Sky", ColorRgba::rgb(224, 242, 254)),
    ("Mint", ColorRgba::rgb(220, 252, 231)),
    ("Amber", ColorRgba::rgb(254, 243, 199)),
    ("Rose", ColorRgba::rgb(255, 228, 230)),
    ("Lavender", ColorRgba::rgb(237, 233, 254)),
    ("Slate", ColorRgba::rgb(241, 245, 249)),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum NodeKind {
    Process,
    Decision,
    StartEnd,
    Database,
    Actor,
}

impl NodeKind {
    fn label(self) -> &'static str {
        match self {
            Self::Process => "Process",
            Self::Decision => "Decision",
            Self::StartEnd => "Start/End",
            Self::Database => "Database",
            Self::Actor => "Actor",
        }
    }

    fn all() -> [Self; 5] {
        [
            Self::Process,
            Self::Decision,
            Self::StartEnd,
            Self::Database,
            Self::Actor,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum RouteMode {
    Straight,
    Orthogonal,
    Curved,
}

impl RouteMode {
    fn label(self) -> &'static str {
        match self {
            Self::Straight => "Straight",
            Self::Orthogonal => "Orthogonal",
            Self::Curved => "Curved",
        }
    }
}

fn default_route() -> RouteMode {
    RouteMode::Orthogonal
}

fn default_layer() -> String {
    "Main".into()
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
    #[serde(default = "default_layer")]
    layer: String,
}

impl FlowNode {
    fn cx(&self) -> f32 {
        self.x + self.w * 0.5
    }

    fn cy(&self) -> f32 {
        self.y + self.h * 0.5
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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
    #[serde(default)]
    hidden_layers: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct SvgImportReport {
    nodes_imported: usize,
    edges_imported: usize,
    labels_matched: usize,
    warnings: Vec<String>,
}

fn make_node(
    id: u64,
    kind: NodeKind,
    label: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: ColorRgba,
    layer: &str,
) -> FlowNode {
    FlowNode {
        id,
        kind,
        label: label.into(),
        x,
        y,
        w,
        h,
        color,
        layer: layer.into(),
    }
}

/// Computes clean exit/entry attachment ports between two nodes based on
/// their relative center positions.
fn edge_ports(a: &FlowNode, b: &FlowNode) -> ((f32, f32), (f32, f32)) {
    let dx = b.cx() - a.cx();
    let dy = b.cy() - a.cy();
    if dx.abs() >= dy.abs() {
        if dx >= 0.0 {
            ((a.x + a.w, a.cy()), (b.x, b.cy()))
        } else {
            ((a.x, a.cy()), (b.x + b.w, b.cy()))
        }
    } else if dy >= 0.0 {
        ((a.cx(), a.y + a.h), (b.cx(), b.y))
    } else {
        ((a.cx(), a.y), (b.cx(), b.y + b.h))
    }
}

/// Computes cubic Bezier control points for smooth curved connectors between `p1` and `p2`.
fn curved_control_points(p1: (f32, f32), p2: (f32, f32)) -> ((f32, f32), (f32, f32)) {
    let dx = p2.0 - p1.0;
    let dy = p2.1 - p1.1;
    if dx.abs() >= dy.abs() {
        let sign = if dx >= 0.0 { 1.0 } else { -1.0 };
        let o = (dx.abs() * 0.5).max(32.0) * sign;
        ((p1.0 + o, p1.1), (p2.0 - o, p2.1))
    } else {
        let sign = if dy >= 0.0 { 1.0 } else { -1.0 };
        let o = (dy.abs() * 0.5).max(32.0) * sign;
        ((p1.0, p1.1 + o), (p2.0, p2.1 - o))
    }
}

/// Builds connector polyline points for Straight, Orthogonal, or Curved routing.
fn edge_polyline(p1: (f32, f32), p2: (f32, f32), route: RouteMode) -> Vec<(f32, f32)> {
    match route {
        RouteMode::Straight => vec![p1, p2],
        RouteMode::Orthogonal => {
            let dx = p2.0 - p1.0;
            let dy = p2.1 - p1.1;
            if dx.abs() >= dy.abs() {
                let mid_x = (p1.0 + p2.0) * 0.5;
                vec![p1, (mid_x, p1.1), (mid_x, p2.1), p2]
            } else {
                let mid_y = (p1.1 + p2.1) * 0.5;
                vec![p1, (p1.0, mid_y), (p2.0, mid_y), p2]
            }
        }
        RouteMode::Curved => {
            let (c1, c2) = curved_control_points(p1, p2);
            let steps = 20usize;
            let mut pts = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let mt = 1.0 - t;
                let x = mt * mt * mt * p1.0
                    + 3.0 * mt * mt * t * c1.0
                    + 3.0 * mt * t * t * c2.0
                    + t * t * t * p2.0;
                let y = mt * mt * mt * p1.1
                    + 3.0 * mt * mt * t * c1.1
                    + 3.0 * mt * t * t * c2.1
                    + t * t * t * p2.1;
                pts.push((x, y));
            }
            pts
        }
    }
}

/// Finds the last non-degenerate point before the tip so arrowheads orient accurately.
fn incoming_segment_start(pts: &[(f32, f32)]) -> (f32, f32) {
    let Some(&tip) = pts.last() else {
        return (0.0, 0.0);
    };
    for &p in pts.iter().rev().skip(1) {
        let dx = tip.0 - p.0;
        let dy = tip.1 - p.1;
        if dx * dx + dy * dy > 0.0001 {
            return p;
        }
    }
    (tip.0 - 1.0, tip.1)
}

/// Computes a rotated triangle arrowhead pointing from `from` to `tip`.
fn arrowhead_triangle(tip: (f32, f32), from: (f32, f32), size: f32) -> [(f32, f32); 3] {
    let dx = tip.0 - from.0;
    let dy = tip.1 - from.1;
    let angle = dy.atan2(dx);
    let spread = 0.45f32;
    let w1 = (
        tip.0 - size * (angle - spread).cos(),
        tip.1 - size * (angle - spread).sin(),
    );
    let w2 = (
        tip.0 - size * (angle + spread).cos(),
        tip.1 - size * (angle + spread).sin(),
    );
    [tip, w1, w2]
}

/// Returns the arc-length midpoint of a polyline for crisp edge label placement.
fn polyline_midpoint(pts: &[(f32, f32)]) -> (f32, f32) {
    if pts.is_empty() {
        return (0.0, 0.0);
    }
    if pts.len() == 1 {
        return pts[0];
    }
    let mut total = 0.0f32;
    for w in pts.windows(2) {
        total += (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
    }
    let half = total * 0.5;
    let mut acc = 0.0f32;
    for w in pts.windows(2) {
        let seg = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        if acc + seg >= half && seg > 0.0001 {
            let t = (half - acc) / seg;
            return (
                w[0].0 + (w[1].0 - w[0].0) * t,
                w[0].1 + (w[1].1 - w[0].1) * t,
            );
        }
        acc += seg;
    }
    pts[pts.len() / 2]
}

fn diamond_points(x: f32, y: f32, w: f32, h: f32) -> [(f32, f32); 4] {
    [
        (x + w * 0.5, y),
        (x + w, y + h * 0.5),
        (x + w * 0.5, y + h),
        (x, y + h * 0.5),
    ]
}

fn cylinder_ry(h: f32) -> f32 {
    (h * 0.16).clamp(6.0, 14.0)
}

fn snap_coord(val: f32, snap: bool) -> f32 {
    let v = if snap {
        (val / GRID_STEP).round() * GRID_STEP
    } else {
        val
    };
    v.max(0.0)
}

impl Diagram {
    fn sample() -> Self {
        Self::template("flowchart")
    }

    fn template(name: &str) -> Self {
        match name {
            "uml" => Self {
                title: "UML Class Diagram".into(),
                route: RouteMode::Orthogonal,
                hidden_layers: Vec::new(),
                nodes: vec![
                    make_node(
                        1,
                        NodeKind::Actor,
                        "User",
                        40.0,
                        120.0,
                        84.0,
                        92.0,
                        ColorRgba::rgb(224, 242, 254),
                        "Actors",
                    ),
                    make_node(
                        2,
                        NodeKind::Process,
                        "Controller\n+ handle()\n+ route()",
                        190.0,
                        130.0,
                        150.0,
                        72.0,
                        ColorRgba::rgb(237, 233, 254),
                        "Domain",
                    ),
                    make_node(
                        3,
                        NodeKind::Process,
                        "Service\n+ validate()\n+ execute()",
                        410.0,
                        70.0,
                        150.0,
                        72.0,
                        ColorRgba::WHITE,
                        "Domain",
                    ),
                    make_node(
                        4,
                        NodeKind::Process,
                        "Repository\n+ save()\n+ find()",
                        410.0,
                        200.0,
                        150.0,
                        72.0,
                        ColorRgba::rgb(254, 243, 199),
                        "Data",
                    ),
                    make_node(
                        5,
                        NodeKind::Database,
                        "Local DB",
                        630.0,
                        206.0,
                        130.0,
                        60.0,
                        ColorRgba::rgb(220, 252, 231),
                        "Data",
                    ),
                ],
                edges: vec![
                    Edge {
                        from: 1,
                        to: 2,
                        label: "requests".into(),
                    },
                    Edge {
                        from: 2,
                        to: 3,
                        label: "calls".into(),
                    },
                    Edge {
                        from: 2,
                        to: 4,
                        label: "persists".into(),
                    },
                    Edge {
                        from: 4,
                        to: 5,
                        label: "SQL".into(),
                    },
                ],
            },
            "er" => Self {
                title: "ER Diagram".into(),
                route: RouteMode::Curved,
                hidden_layers: Vec::new(),
                nodes: vec![
                    make_node(
                        1,
                        NodeKind::Process,
                        "Customers\nPK id | name",
                        50.0,
                        120.0,
                        148.0,
                        62.0,
                        ColorRgba::rgb(224, 242, 254),
                        "Entities",
                    ),
                    make_node(
                        2,
                        NodeKind::Process,
                        "Orders\nPK id | FK cust",
                        280.0,
                        120.0,
                        148.0,
                        62.0,
                        ColorRgba::rgb(254, 243, 199),
                        "Entities",
                    ),
                    make_node(
                        3,
                        NodeKind::Process,
                        "OrderItems\nFK order | qty",
                        510.0,
                        60.0,
                        152.0,
                        62.0,
                        ColorRgba::WHITE,
                        "Entities",
                    ),
                    make_node(
                        4,
                        NodeKind::Process,
                        "Products\nPK id | sku",
                        510.0,
                        190.0,
                        152.0,
                        62.0,
                        ColorRgba::rgb(237, 233, 254),
                        "Entities",
                    ),
                    make_node(
                        5,
                        NodeKind::Database,
                        "SQLite / RDB",
                        284.0,
                        250.0,
                        140.0,
                        60.0,
                        ColorRgba::rgb(220, 252, 231),
                        "Storage",
                    ),
                ],
                edges: vec![
                    Edge {
                        from: 1,
                        to: 2,
                        label: "1 : N".into(),
                    },
                    Edge {
                        from: 2,
                        to: 3,
                        label: "1 : N".into(),
                    },
                    Edge {
                        from: 3,
                        to: 4,
                        label: "N : 1".into(),
                    },
                    Edge {
                        from: 2,
                        to: 5,
                        label: "stored".into(),
                    },
                ],
            },
            _ => Self {
                title: "Offline Workflow".into(),
                route: RouteMode::Orthogonal,
                hidden_layers: Vec::new(),
                nodes: vec![
                    make_node(
                        1,
                        NodeKind::Actor,
                        "Author",
                        30.0,
                        84.0,
                        72.0,
                        84.0,
                        ColorRgba::rgb(224, 242, 254),
                        "Main",
                    ),
                    make_node(
                        2,
                        NodeKind::StartEnd,
                        "Start",
                        150.0,
                        102.0,
                        112.0,
                        48.0,
                        ColorRgba::rgb(224, 242, 254),
                        "Main",
                    ),
                    make_node(
                        3,
                        NodeKind::Process,
                        "Edit Locally",
                        316.0,
                        98.0,
                        136.0,
                        56.0,
                        ColorRgba::WHITE,
                        "Main",
                    ),
                    make_node(
                        4,
                        NodeKind::Decision,
                        "Valid?",
                        510.0,
                        88.0,
                        118.0,
                        76.0,
                        ColorRgba::rgb(254, 243, 199),
                        "Main",
                    ),
                    make_node(
                        5,
                        NodeKind::Database,
                        "Atomic Save",
                        684.0,
                        94.0,
                        134.0,
                        64.0,
                        ColorRgba::rgb(220, 252, 231),
                        "Storage",
                    ),
                ],
                edges: vec![
                    Edge {
                        from: 1,
                        to: 2,
                        label: "open".into(),
                    },
                    Edge {
                        from: 2,
                        to: 3,
                        label: "".into(),
                    },
                    Edge {
                        from: 3,
                        to: 4,
                        label: "check".into(),
                    },
                    Edge {
                        from: 4,
                        to: 5,
                        label: "yes".into(),
                    },
                ],
            },
        }
    }

    fn all_layers(&self) -> Vec<String> {
        let mut set = BTreeSet::new();
        for n in &self.nodes {
            let l = if n.layer.trim().is_empty() {
                "Main"
            } else {
                n.layer.trim()
            };
            set.insert(l.to_string());
        }
        set.into_iter().collect()
    }

    fn is_layer_visible(&self, layer: &str) -> bool {
        let key = if layer.trim().is_empty() {
            "Main"
        } else {
            layer.trim()
        };
        !self.hidden_layers.iter().any(|h| h == key)
    }

    fn visible_nodes(&self) -> Vec<&FlowNode> {
        self.nodes
            .iter()
            .filter(|n| self.is_layer_visible(&n.layer))
            .collect()
    }

    /// Adds an edge if both nodes exist, `from != to`, and the directed edge
    /// does not already exist. Returns `true` when inserted.
    fn add_edge(&mut self, from: u64, to: u64, label: String) -> bool {
        if from == to {
            return false;
        }
        let has_from = self.nodes.iter().any(|n| n.id == from);
        let has_to = self.nodes.iter().any(|n| n.id == to);
        if !has_from || !has_to {
            return false;
        }
        if self.edges.iter().any(|e| e.from == from && e.to == to) {
            return false;
        }
        self.edges.push(Edge { from, to, label });
        true
    }

    /// Deletes node at index `idx` and cleans up every edge attached to it.
    fn delete_node(&mut self, idx: usize) -> Option<FlowNode> {
        if idx >= self.nodes.len() {
            return None;
        }
        let removed = self.nodes.remove(idx);
        self.edges
            .retain(|e| e.from != removed.id && e.to != removed.id);
        Some(removed)
    }

    /// Layered left-to-right topological BFS auto-layout that organizes messy
    /// diagrams into non-overlapping columns and rows.
    fn auto_layout(&mut self) {
        if self.nodes.is_empty() {
            return;
        }
        let id_to_idx: HashMap<u64, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        let n = self.nodes.len();
        let mut adj = vec![Vec::<usize>::new(); n];
        let mut indeg = vec![0usize; n];
        for e in &self.edges {
            if let (Some(&u), Some(&v)) = (id_to_idx.get(&e.from), id_to_idx.get(&e.to))
                && u != v
            {
                adj[u].push(v);
                indeg[v] += 1;
            }
        }

        let mut layer = vec![None::<usize>; n];
        let mut q = VecDeque::new();
        for (i, &deg) in indeg.iter().enumerate() {
            if deg == 0 {
                layer[i] = Some(0);
                q.push_back(i);
            }
        }
        if q.is_empty() {
            layer[0] = Some(0);
            q.push_back(0);
        }

        let max_layer = n.saturating_sub(1);
        let mut visits = vec![0usize; n];
        while let Some(u) = q.pop_front() {
            let lu = layer[u].unwrap_or(0);
            for &v in &adj[u] {
                let next_l = (lu + 1).min(max_layer);
                if layer[v].is_none() || (layer[v].unwrap_or(0) < next_l && visits[v] < n) {
                    layer[v] = Some(next_l);
                    visits[v] += 1;
                    q.push_back(v);
                }
            }
        }

        // Catch any disconnected cyclic components.
        let mut fallback = layer.iter().flatten().copied().max().map_or(0, |m| m + 1);
        for l in &mut layer {
            if l.is_none() {
                *l = Some(fallback);
                fallback += 1;
            }
        }

        let max_l = layer.iter().flatten().copied().max().unwrap_or(0);
        let mut cols = vec![Vec::<usize>::new(); max_l + 1];
        for (i, l) in layer.iter().enumerate() {
            cols[l.unwrap_or(0)].push(i);
        }

        let h_gap = 64.0f32;
        let v_gap = 40.0f32;
        let mut cur_x = 48.0f32;
        for col in cols {
            if col.is_empty() {
                continue;
            }
            let max_w = col
                .iter()
                .map(|&i| self.nodes[i].w)
                .fold(MIN_NODE_W, f32::max);
            let mut cur_y = 60.0f32;
            for idx in col {
                let node = &mut self.nodes[idx];
                node.x = cur_x + (max_w - node.w) * 0.5;
                node.y = cur_y;
                cur_y += node.h + v_gap;
            }
            cur_x += max_w + h_gap;
        }
    }

    fn bounds(&self) -> (f32, f32, f32, f32) {
        let vis = self.visible_nodes();
        if vis.is_empty() {
            return (0.0, 0.0, 860.0, 500.0);
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for n in vis {
            min_x = min_x.min(n.x);
            min_y = min_y.min(n.y);
            max_x = max_x.max(n.x + n.w);
            let label_pad = if n.kind == NodeKind::Actor { 18.0 } else { 0.0 };
            max_y = max_y.max(n.y + n.h + label_pad);
        }
        (min_x, min_y, max_x, max_y)
    }

    /// Parses SVG `<rect>`, `<line>`, and `<text>` elements, matches text labels
    /// to nearest nodes, reconstructs edges from `<line>` endpoints, and reports
    /// counts plus any warnings.
    fn from_svg_with_report(svg: &str) -> (Self, SvgImportReport) {
        let elements = parse_svg_elements(svg);
        let mut report = SvgImportReport::default();
        if elements.is_empty() {
            report
                .warnings
                .push("No supported SVG <rect>, <line>, or <text> elements found.".into());
        }

        let mut nodes = Vec::new();
        let mut lines = Vec::new();
        let mut texts = Vec::new();

        for el in elements {
            match el {
                SvgElement::Rect {
                    x,
                    y,
                    w,
                    h,
                    fill,
                    stroke,
                } => {
                    // Skip tiny edge-label pill rectangles generated by Vellum Flow.
                    if h <= 20.0
                        && fill.as_deref() == Some("#FFFFFF")
                        && stroke.as_deref() == Some("#CBD5E1")
                    {
                        continue;
                    }
                    let col = fill
                        .as_deref()
                        .and_then(ColorRgba::from_hex)
                        .unwrap_or(ColorRgba::WHITE);
                    nodes.push(make_node(
                        vellum_core::next_id(),
                        NodeKind::Process,
                        &format!("Node {}", nodes.len() + 1),
                        x.max(0.0),
                        y.max(0.0),
                        w.max(MIN_NODE_W),
                        h.max(MIN_NODE_H),
                        col,
                        "Imported",
                    ));
                }
                SvgElement::Line { x1, y1, x2, y2, .. } => {
                    lines.push((x1, y1, x2, y2));
                }
                SvgElement::Text { x, y, text } => {
                    texts.push((x, y, text));
                }
            }
        }
        report.nodes_imported = nodes.len();

        // Match each <text> element to the nearest containing or nearby node.
        let mut unmatched_texts = 0usize;
        for (tx, ty, text) in texts {
            let mut best: Option<(usize, f32)> = None;
            for (i, n) in nodes.iter().enumerate() {
                let inside = tx >= n.x - 16.0
                    && tx <= n.x + n.w + 16.0
                    && ty >= n.y - 16.0
                    && ty <= n.y + n.h + 24.0;
                let dist = (tx - n.cx()).hypot(ty - n.cy());
                if (inside || dist <= 80.0) && best.is_none_or(|(_, bd)| dist < bd) {
                    best = Some((i, dist));
                }
            }
            if let Some((idx, _)) = best {
                nodes[idx].label = text;
                report.labels_matched += 1;
            } else {
                unmatched_texts += 1;
            }
        }
        if unmatched_texts > 0 {
            report.warnings.push(format!(
                "{unmatched_texts} <text> label(s) had no matching nearby node."
            ));
        }

        let mut diag = Self {
            title: "Imported SVG".into(),
            route: RouteMode::Straight,
            nodes,
            edges: Vec::new(),
            hidden_layers: Vec::new(),
        };

        // Reconstruct edges from <line> elements whose endpoints touch distinct nodes.
        let mut unmatched_lines = 0usize;
        for (x1, y1, x2, y2) in lines {
            let find_nearest = |px: f32, py: f32| -> Option<u64> {
                diag.nodes
                    .iter()
                    .filter_map(|n| {
                        let clamped_x = px.clamp(n.x, n.x + n.w);
                        let clamped_y = py.clamp(n.y, n.y + n.h);
                        let d = (px - clamped_x).hypot(py - clamped_y);
                        (d <= 42.0).then_some((n.id, d))
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(id, _)| id)
            };
            if let (Some(from), Some(to)) = (find_nearest(x1, y1), find_nearest(x2, y2))
                && from != to
            {
                if diag.add_edge(from, to, String::new()) {
                    report.edges_imported += 1;
                }
            } else {
                unmatched_lines += 1;
            }
        }
        if unmatched_lines > 0 {
            report.warnings.push(format!(
                "{unmatched_lines} <line> element(s) did not connect two distinct nodes."
            ));
        }

        (diag, report)
    }

    fn to_svg(&self) -> String {
        let (_, _, max_x, max_y) = self.bounds();
        let canvas_w = (max_x + 48.0).max(860.0);
        let canvas_h = (max_y + 48.0).max(500.0);
        let mut body = String::new();
        let visible_ids: Vec<u64> = self.visible_nodes().iter().map(|n| n.id).collect();

        for e in &self.edges {
            if !visible_ids.contains(&e.from) || !visible_ids.contains(&e.to) {
                continue;
            }
            if let (Some(a), Some(b)) = (
                self.nodes.iter().find(|n| n.id == e.from),
                self.nodes.iter().find(|n| n.id == e.to),
            ) {
                let (p1, p2) = edge_ports(a, b);
                let pts = edge_polyline(p1, p2, self.route);
                match self.route {
                    RouteMode::Straight => {
                        body.push_str(&format!(
                            "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#475569\" stroke-width=\"2\"/>\n",
                            p1.0, p1.1, p2.0, p2.1
                        ));
                    }
                    RouteMode::Orthogonal => {
                        let pstr = pts
                            .iter()
                            .map(|(x, y)| format!("{x:.1},{y:.1}"))
                            .collect::<Vec<_>>()
                            .join(" ");
                        body.push_str(&format!(
                            "<polyline points=\"{pstr}\" fill=\"none\" stroke=\"#475569\" stroke-width=\"2\"/>\n"
                        ));
                    }
                    RouteMode::Curved => {
                        let (c1, c2) = curved_control_points(p1, p2);
                        body.push_str(&format!(
                            "<path d=\"M {:.1} {:.1} C {:.1} {:.1}, {:.1} {:.1}, {:.1} {:.1}\" fill=\"none\" stroke=\"#475569\" stroke-width=\"2\"/>\n",
                            p1.0, p1.1, c1.0, c1.1, c2.0, c2.1, p2.0, p2.1
                        ));
                    }
                }
                let prev = incoming_segment_start(&pts);
                let tri = arrowhead_triangle(p2, prev, 10.0);
                body.push_str(&format!(
                    "<polygon points=\"{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"#475569\"/>\n",
                    tri[0].0, tri[0].1, tri[1].0, tri[1].1, tri[2].0, tri[2].1
                ));
                if !e.label.trim().is_empty() {
                    let mid = polyline_midpoint(&pts);
                    let pw = (e.label.chars().count() as f32 * 6.8 + 14.0).max(28.0);
                    let ph = 18.0f32;
                    body.push_str(&format!(
                        "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{pw:.1}\" height=\"{ph:.1}\" rx=\"4\" fill=\"#FFFFFF\" stroke=\"#CBD5E1\" stroke-width=\"1\"/>\n",
                        mid.0 - pw * 0.5,
                        mid.1 - ph * 0.5
                    ));
                    body.push_str(&format!(
                        "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"11\" fill=\"#334155\" text-anchor=\"middle\">{}</text>\n",
                        mid.0,
                        mid.1 + 3.5,
                        xml_escape(&e.label)
                    ));
                }
            }
        }

        for n in self.visible_nodes() {
            let fill = n.color.to_hash_hex();
            let stroke = "#0284C7";
            match n.kind {
                NodeKind::Process => {
                    body.push_str(&format!(
                        "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"6\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n",
                        n.x, n.y, n.w, n.h
                    ));
                }
                NodeKind::StartEnd => {
                    let rx = n.w.min(n.h) * 0.5;
                    body.push_str(&format!(
                        "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"{rx:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n",
                        n.x, n.y, n.w, n.h
                    ));
                }
                NodeKind::Decision => {
                    let dp = diamond_points(n.x, n.y, n.w, n.h);
                    body.push_str(&format!(
                        "<polygon points=\"{:.1},{:.1} {:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n",
                        dp[0].0, dp[0].1, dp[1].0, dp[1].1, dp[2].0, dp[2].1, dp[3].0, dp[3].1
                    ));
                }
                NodeKind::Database => {
                    let rx = n.w * 0.5;
                    let ry = cylinder_ry(n.h);
                    let cx = n.cx();
                    let top_cy = n.y + ry;
                    let bot_cy = n.y + n.h - ry;
                    body.push_str(&format!(
                        "<ellipse cx=\"{cx:.1}\" cy=\"{bot_cy:.1}\" rx=\"{rx:.1}\" ry=\"{ry:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n"
                    ));
                    body.push_str(&format!(
                        "<rect x=\"{:.1}\" y=\"{top_cy:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"{fill}\" stroke=\"none\"/>\n",
                        n.x,
                        n.w,
                        (bot_cy - top_cy).max(1.0)
                    ));
                    body.push_str(&format!(
                        "<line x1=\"{:.1}\" y1=\"{top_cy:.1}\" x2=\"{:.1}\" y2=\"{bot_cy:.1}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n",
                        n.x, n.x
                    ));
                    body.push_str(&format!(
                        "<line x1=\"{:.1}\" y1=\"{top_cy:.1}\" x2=\"{:.1}\" y2=\"{bot_cy:.1}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n",
                        n.x + n.w,
                        n.x + n.w
                    ));
                    body.push_str(&format!(
                        "<ellipse cx=\"{cx:.1}\" cy=\"{top_cy:.1}\" rx=\"{rx:.1}\" ry=\"{ry:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n"
                    ));
                }
                NodeKind::Actor => {
                    let cx = n.cx();
                    let head_r = (n.w.min(n.h) * 0.16).clamp(6.0, 14.0);
                    let head_cy = n.y + head_r + 3.0;
                    let neck_y = head_cy + head_r;
                    let arm_y = neck_y + n.h * 0.15;
                    let hip_y = n.y + n.h * 0.62;
                    let foot_y = n.y + n.h * 0.88;
                    let span = (n.w * 0.28).clamp(10.0, 26.0);
                    body.push_str(&format!(
                        "<circle cx=\"{cx:.1}\" cy=\"{head_cy:.1}\" r=\"{head_r:.1}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n"
                    ));
                    body.push_str(&format!(
                        "<line x1=\"{cx:.1}\" y1=\"{neck_y:.1}\" x2=\"{cx:.1}\" y2=\"{hip_y:.1}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n"
                    ));
                    body.push_str(&format!(
                        "<line x1=\"{:.1}\" y1=\"{arm_y:.1}\" x2=\"{:.1}\" y2=\"{arm_y:.1}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n",
                        cx - span,
                        cx + span
                    ));
                    body.push_str(&format!(
                        "<line x1=\"{cx:.1}\" y1=\"{hip_y:.1}\" x2=\"{:.1}\" y2=\"{foot_y:.1}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n",
                        cx - span * 0.85
                    ));
                    body.push_str(&format!(
                        "<line x1=\"{cx:.1}\" y1=\"{hip_y:.1}\" x2=\"{:.1}\" y2=\"{foot_y:.1}\" stroke=\"{stroke}\" stroke-width=\"1.5\"/>\n",
                        cx + span * 0.85
                    ));
                }
            }

            let lines: Vec<&str> = n.label.lines().collect();
            let line_h = 13.0f32;
            let text_y_start = if n.kind == NodeKind::Actor {
                n.y + n.h + 12.0
            } else {
                let top_bias = if n.kind == NodeKind::Database {
                    cylinder_ry(n.h) * 0.35
                } else {
                    0.0
                };
                n.cy() + top_bias - (lines.len().saturating_sub(1) as f32 * line_h * 0.5) + 4.0
            };
            for (li, line) in lines.iter().enumerate() {
                body.push_str(&format!(
                    "<text x=\"{:.1}\" y=\"{:.1}\" font-family=\"sans-serif\" font-size=\"12\" fill=\"#0F172A\" text-anchor=\"middle\">{}</text>\n",
                    n.cx(),
                    text_y_start + li as f32 * line_h,
                    xml_escape(line)
                ));
            }
        }
        svg_document(canvas_w, canvas_h, &body)
    }

    fn to_pdf(&self) -> PdfDocument {
        let mut doc = PdfDocument::new(&self.title);
        doc.set_creator("Vellum Flow");
        doc.set_subject(format!(
            "{} node(s), {} connector(s), {} routing",
            self.nodes.len(),
            self.edges.len(),
            self.route.label()
        ));
        let page_w = 792.0f32;
        let page_h = 612.0f32;
        let margin = 36.0f32;
        let header_h = 40.0f32;
        let mut page = PdfPage::new(page_w, page_h);
        page.draw_text(
            &self.title,
            margin,
            24.0,
            PdfFont::HelveticaBold,
            15.0,
            ColorRgba::rgb(2, 132, 199),
        );

        let (min_x, min_y, max_x, max_y) = self.bounds();
        let dw = (max_x - min_x).max(1.0);
        let dh = (max_y - min_y).max(1.0);
        let avail_w = page_w - margin * 2.0;
        let avail_h = page_h - header_h - margin * 2.0;
        let scale = (avail_w / dw).min(avail_h / dh).min(1.0);
        let ox = margin + (avail_w - dw * scale) * 0.5 - min_x * scale;
        let oy = header_h + margin + (avail_h - dh * scale) * 0.5 - min_y * scale;
        let tx = |x: f32| ox + x * scale;
        let ty = |y: f32| oy + y * scale;

        let edge_col = ColorRgba::rgb(71, 85, 105);
        let stroke_col = ColorRgba::rgb(2, 132, 199);
        let visible_ids: Vec<u64> = self.visible_nodes().iter().map(|n| n.id).collect();

        for e in &self.edges {
            if !visible_ids.contains(&e.from) || !visible_ids.contains(&e.to) {
                continue;
            }
            if let (Some(a), Some(b)) = (
                self.nodes.iter().find(|n| n.id == e.from),
                self.nodes.iter().find(|n| n.id == e.to),
            ) {
                let (p1, p2) = edge_ports(a, b);
                let pts = edge_polyline(p1, p2, self.route);
                for seg in pts.windows(2) {
                    page.draw_line(
                        tx(seg[0].0),
                        ty(seg[0].1),
                        tx(seg[1].0),
                        ty(seg[1].1),
                        edge_col,
                        (1.5 * scale).max(0.9),
                    );
                }
                let prev = incoming_segment_start(&pts);
                let tri = arrowhead_triangle(
                    (tx(p2.0), ty(p2.1)),
                    (tx(prev.0), ty(prev.1)),
                    (9.0 * scale).max(5.5),
                );
                page.fill_polygon(&tri, edge_col);

                if !e.label.trim().is_empty() {
                    let mid = polyline_midpoint(&pts);
                    let fs = (9.5 * scale).clamp(6.5, 10.0);
                    let tw = estimate_text_width(&e.label, PdfFont::Helvetica, fs);
                    let pw = tw + 10.0;
                    let ph = fs + 6.0;
                    let lx = tx(mid.0) - pw * 0.5;
                    let ly = ty(mid.1) - ph * 0.5;
                    page.fill_rounded_rect(lx, ly, pw, ph, 3.0, ColorRgba::WHITE);
                    page.stroke_rounded_rect(
                        lx,
                        ly,
                        pw,
                        ph,
                        3.0,
                        ColorRgba::rgb(203, 213, 225),
                        0.6,
                    );
                    page.draw_text(
                        &e.label,
                        lx + 5.0,
                        ly + 2.5,
                        PdfFont::Helvetica,
                        fs,
                        ColorRgba::rgb(51, 65, 85),
                    );
                }
            }
        }

        for n in self.visible_nodes() {
            let x = tx(n.x);
            let y = ty(n.y);
            let w = n.w * scale;
            let h = n.h * scale;
            let lw = (1.25 * scale).max(0.8);
            match n.kind {
                NodeKind::Process => {
                    let rad = 5.0 * scale;
                    page.fill_rounded_rect(x, y, w, h, rad, n.color);
                    page.stroke_rounded_rect(x, y, w, h, rad, stroke_col, lw);
                }
                NodeKind::StartEnd => {
                    let rad = w.min(h) * 0.5;
                    page.fill_rounded_rect(x, y, w, h, rad, n.color);
                    page.stroke_rounded_rect(x, y, w, h, rad, stroke_col, lw);
                }
                NodeKind::Decision => {
                    let dp = diamond_points(x, y, w, h);
                    page.fill_polygon(&dp, n.color);
                    page.stroke_polygon(&dp, stroke_col, lw);
                }
                NodeKind::Database => {
                    let rx = w * 0.5;
                    let ry = cylinder_ry(h);
                    let cx = x + rx;
                    let top_cy = y + ry;
                    let bot_cy = y + h - ry;
                    page.fill_ellipse(cx, bot_cy, rx, ry, n.color);
                    page.stroke_ellipse(cx, bot_cy, rx, ry, stroke_col, lw);
                    page.fill_rect(x, top_cy, w, (bot_cy - top_cy).max(1.0), n.color);
                    page.draw_line(x, top_cy, x, bot_cy, stroke_col, lw);
                    page.draw_line(x + w, top_cy, x + w, bot_cy, stroke_col, lw);
                    page.fill_ellipse(cx, top_cy, rx, ry, n.color);
                    page.stroke_ellipse(cx, top_cy, rx, ry, stroke_col, lw);
                }
                NodeKind::Actor => {
                    let cx = x + w * 0.5;
                    let head_r = (w.min(h) * 0.16).clamp(4.0, 14.0);
                    let head_cy = y + head_r + 2.0 * scale;
                    let neck_y = head_cy + head_r;
                    let arm_y = neck_y + h * 0.15;
                    let hip_y = y + h * 0.62;
                    let foot_y = y + h * 0.88;
                    let span = (w * 0.28).clamp(6.0, 26.0);
                    page.fill_circle(cx, head_cy, head_r, n.color);
                    page.stroke_circle(cx, head_cy, head_r, stroke_col, lw);
                    page.draw_line(cx, neck_y, cx, hip_y, stroke_col, lw);
                    page.draw_line(cx - span, arm_y, cx + span, arm_y, stroke_col, lw);
                    page.draw_line(cx, hip_y, cx - span * 0.85, foot_y, stroke_col, lw);
                    page.draw_line(cx, hip_y, cx + span * 0.85, foot_y, stroke_col, lw);
                }
            }

            let fs = (10.5 * scale).clamp(6.5, 11.5);
            let line_h = fs * 1.28;
            let lines: Vec<&str> = n.label.lines().collect();
            let base_y = if n.kind == NodeKind::Actor {
                y + h + 2.0 * scale
            } else {
                let top_bias = if n.kind == NodeKind::Database {
                    cylinder_ry(h) * 0.3
                } else {
                    0.0
                };
                y + h * 0.5 + top_bias - (lines.len() as f32 * line_h * 0.5)
            };
            for (li, line) in lines.iter().enumerate() {
                let lw_txt = estimate_text_width(line, PdfFont::Helvetica, fs);
                let lx = x + (w - lw_txt) * 0.5;
                page.draw_text(
                    line,
                    lx,
                    base_y + li as f32 * line_h,
                    PdfFont::Helvetica,
                    fs,
                    ColorRgba::BLACK,
                );
            }
        }

        doc.add_page(page);
        doc
    }
}

struct FlowApp {
    diag: Diagram,
    history: HistoryStack<Diagram>,
    sel_node: Option<usize>,
    connect_mode: bool,
    connect_target_id: Option<u64>,
    new_edge_label: String,
    snap_grid: bool,
    zoom: f32,
    dirty: bool,
    current_path: Option<PathBuf>,
    drag_snapshot_taken: bool,
    palette_open: bool,
    palette_query: String,
    spatial_grid: flow_ops::SpatialGrid,
    status: String,
    prefs: SuitePreferences,
}

impl FlowApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = SuitePreferences::load();
        apply_vellum_theme(&cc.egui_ctx, prefs.theme, ColorRgba::rgb(2, 132, 199));
        let mut app = Self {
            diag: Diagram::sample(),
            history: HistoryStack::new(64),
            sel_node: Some(0),
            connect_mode: false,
            connect_target_id: None,
            new_edge_label: String::new(),
            snap_grid: true,
            zoom: 1.0,
            dirty: false,
            current_path: None,
            drag_snapshot_taken: false,
            palette_open: false,
            palette_query: String::new(),
            spatial_grid: flow_ops::SpatialGrid::new(64.0),
            status: "Ready (offline) — Drag nodes, resize handle, or connect any nodes".into(),
            prefs,
        };
        app.rebuild_spatial_grid();
        app
    }

    fn rebuild_spatial_grid(&mut self) {
        self.spatial_grid.clear();
        for n in &self.diag.nodes {
            if self.diag.is_layer_visible(&n.layer) {
                self.spatial_grid
                    .insert(n.id, flow_ops::Rect2D::new(n.x, n.y, n.w, n.h));
            }
        }
    }

    fn add_stencil(&mut self, desc: &flow_ops::StencilDescriptor) {
        self.snapshot();
        let kind = match desc.shape_hint {
            "decision" => NodeKind::Decision,
            "start_end" => NodeKind::StartEnd,
            "database" => NodeKind::Database,
            "actor" => NodeKind::Actor,
            _ => NodeKind::Process,
        };
        let idx = self.diag.nodes.len();
        let x = 60.0 + ((idx % 5) as f32 * 40.0);
        let y = 120.0 + ((idx / 5) as f32 * 50.0);
        self.diag.nodes.push(make_node(
            vellum_core::next_id(),
            kind,
            desc.name,
            x,
            y,
            desc.default_w,
            desc.default_h,
            desc.fill,
            desc.layer,
        ));
        self.sel_node = Some(self.diag.nodes.len() - 1);
        self.rebuild_spatial_grid();
        self.status = format!("Inserted {} stencil: {}", desc.category, desc.name);
    }

    fn align_visible_nodes(&mut self, mode: flow_ops::FlowAlignMode) {
        let mut rects: Vec<(u64, flow_ops::Rect2D)> = self
            .diag
            .nodes
            .iter()
            .filter(|n| self.diag.is_layer_visible(&n.layer))
            .map(|n| (n.id, flow_ops::Rect2D::new(n.x, n.y, n.w, n.h)))
            .collect();
        if rects.len() < 2 {
            self.status = "Need at least 2 visible nodes to align".into();
            return;
        }
        self.snapshot();
        flow_ops::align_rects(&mut rects, mode);
        for (id, r) in rects {
            if let Some(n) = self.diag.nodes.iter_mut().find(|n| n.id == id) {
                n.x = r.x;
                n.y = r.y;
            }
        }
        self.rebuild_spatial_grid();
        self.status = format!("Aligned visible nodes ({mode:?})");
    }

    fn distribute_visible_nodes(&mut self, mode: flow_ops::FlowDistributeMode) {
        let mut rects: Vec<(u64, flow_ops::Rect2D)> = self
            .diag
            .nodes
            .iter()
            .filter(|n| self.diag.is_layer_visible(&n.layer))
            .map(|n| (n.id, flow_ops::Rect2D::new(n.x, n.y, n.w, n.h)))
            .collect();
        if rects.len() < 3 {
            self.status = "Need at least 3 visible nodes to distribute".into();
            return;
        }
        self.snapshot();
        flow_ops::distribute_rects(&mut rects, mode);
        for (id, r) in rects {
            if let Some(n) = self.diag.nodes.iter_mut().find(|n| n.id == id) {
                n.x = r.x;
                n.y = r.y;
            }
        }
        self.rebuild_spatial_grid();
        self.status = format!("Distributed visible nodes ({mode:?})");
    }

    fn clamp_sel(&mut self) {
        if let Some(i) = self.sel_node
            && i >= self.diag.nodes.len()
        {
            self.sel_node = if self.diag.nodes.is_empty() {
                None
            } else {
                Some(self.diag.nodes.len() - 1)
            };
        }
    }

    fn snapshot(&mut self) {
        self.history.push(self.diag.clone());
        self.dirty = true;
    }

    fn undo(&mut self) {
        if let Some(prev) = self.history.undo(self.diag.clone()) {
            self.diag = prev;
            self.clamp_sel();
            self.dirty = self.history.is_dirty_since_save();
            self.status = "Undid last action".into();
        } else {
            self.status = "Nothing to undo".into();
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.history.redo(self.diag.clone()) {
            self.diag = next;
            self.clamp_sel();
            self.dirty = self.history.is_dirty_since_save();
            self.status = "Redid action".into();
        } else {
            self.status = "Nothing to redo".into();
        }
    }

    fn add_node(&mut self, kind: NodeKind) {
        self.snapshot();
        let idx = self.diag.nodes.len();
        let (w, h, lbl, col) = match kind {
            NodeKind::Process => (136.0, 54.0, "Process Step", ColorRgba::WHITE),
            NodeKind::Decision => (120.0, 74.0, "Check?", ColorRgba::rgb(254, 243, 199)),
            NodeKind::StartEnd => (116.0, 48.0, "Start / End", ColorRgba::rgb(224, 242, 254)),
            NodeKind::Database => (130.0, 62.0, "Database", ColorRgba::rgb(220, 252, 231)),
            NodeKind::Actor => (80.0, 88.0, "Actor", ColorRgba::rgb(224, 242, 254)),
        };
        let x = 60.0 + ((idx % 5) as f32 * 40.0);
        let y = 200.0 + ((idx / 5) as f32 * 40.0);
        self.diag.nodes.push(make_node(
            vellum_core::next_id(),
            kind,
            lbl,
            x,
            y,
            w,
            h,
            col,
            "Main",
        ));
        self.sel_node = Some(self.diag.nodes.len() - 1);
        self.status = format!("Added {} node", kind.label());
    }

    fn delete_selected_node(&mut self) {
        let Some(idx) = self.sel_node else {
            return;
        };
        if idx < self.diag.nodes.len() {
            self.snapshot();
            if let Some(removed) = self.diag.delete_node(idx) {
                self.clamp_sel();
                self.status = format!("Deleted '{}' and cleaned attached edges", removed.label);
            }
        }
    }

    fn load_template(&mut self, name: &str) {
        self.snapshot();
        self.diag = Diagram::template(name);
        self.sel_node = (!self.diag.nodes.is_empty()).then_some(0);
        self.connect_target_id = None;
        self.connect_mode = false;
        self.current_path = None;
        self.dirty = true;
        self.status = format!("Loaded template: {}", self.diag.title);
    }

    fn open_file(&mut self) {
        let Some(p) = pick_open_file("Vellum Flow", &["vflw", "json"]) else {
            return;
        };
        match read_json::<Diagram>(&p) {
            Ok(d) => {
                self.diag = d;
                self.sel_node = (!self.diag.nodes.is_empty()).then_some(0);
                self.connect_target_id = None;
                self.connect_mode = false;
                self.history.clear();
                self.history.mark_saved();
                self.dirty = false;
                self.current_path = Some(p.clone());
                self.prefs.add_recent_file(&p);
                let pref_warn = self
                    .prefs
                    .save()
                    .err()
                    .map(|e| format!(" (prefs save failed: {e})"))
                    .unwrap_or_default();
                self.status = format!(
                    "Opened {} ({} node(s), {} edge(s)){pref_warn}",
                    p.display(),
                    self.diag.nodes.len(),
                    self.diag.edges.len()
                );
            }
            Err(e) => {
                self.status = format!("Error opening '{}': {e}", p.display());
            }
        }
    }

    fn import_svg(&mut self) {
        let Some(p) = pick_open_file("SVG", &["svg"]) else {
            return;
        };
        match std::fs::read_to_string(&p) {
            Ok(s) => {
                let (d, rep) = Diagram::from_svg_with_report(&s);
                self.snapshot();
                self.diag = d;
                self.sel_node = (!self.diag.nodes.is_empty()).then_some(0);
                self.connect_target_id = None;
                self.current_path = None;
                self.dirty = true;
                let warn = if rep.warnings.is_empty() {
                    String::new()
                } else {
                    format!(" | Warnings: {}", rep.warnings.join("; "))
                };
                self.status = format!(
                    "Imported SVG: {} node(s), {} label(s), {} edge(s){warn}",
                    rep.nodes_imported, rep.labels_matched, rep.edges_imported
                );
            }
            Err(e) => {
                self.status = format!("Error reading SVG '{}': {e}", p.display());
            }
        }
    }

    fn save_file(&mut self, save_as: bool) {
        let path = if !save_as && let Some(existing) = &self.current_path {
            Some(existing.clone())
        } else {
            pick_save_file("Vellum Flow", &["vflw"], "diagram.vflw")
        };
        let Some(p) = path else {
            return;
        };
        match atomic_write_json(&p, &self.diag, self.prefs.max_backups) {
            Ok(()) => {
                self.history.mark_saved();
                self.dirty = false;
                self.current_path = Some(p.clone());
                self.prefs.add_recent_file(&p);
                let pref_warn = self
                    .prefs
                    .save()
                    .err()
                    .map(|e| format!(" (prefs save failed: {e})"))
                    .unwrap_or_default();
                self.status = format!("Saved {}{pref_warn}", p.display());
            }
            Err(e) => {
                self.status = format!("Error saving '{}': {e}", p.display());
            }
        }
    }

    fn export_svg(&mut self) {
        let Some(p) = pick_save_file("SVG", &["svg"], "diagram.svg") else {
            return;
        };
        let svg = self.diag.to_svg();
        match std::fs::write(&p, svg.as_bytes()) {
            Ok(()) => {
                self.status = format!("Exported SVG ({} bytes) to {}", svg.len(), p.display());
            }
            Err(e) => {
                self.status = format!("Error exporting SVG '{}': {e}", p.display());
            }
        }
    }

    fn export_png(&mut self) {
        let Some(p) = pick_save_file("PNG", &["png"], "diagram.png") else {
            return;
        };
        let (_, _, max_x, max_y) = self.diag.bounds();
        let w = (max_x + 60.0).ceil().clamp(320.0, 4096.0) as u32;
        let h = (max_y + 60.0).ceil().clamp(240.0, 4096.0) as u32;
        let border = ColorRgba::rgb(2, 132, 199);
        let nodes: Vec<(flow_ops::Rect2D, ColorRgba, ColorRgba)> = self
            .diag
            .visible_nodes()
            .into_iter()
            .map(|n| (flow_ops::Rect2D::new(n.x, n.y, n.w, n.h), n.color, border))
            .collect();
        match flow_ops::export_diagram_png_bytes(w, h, ColorRgba::WHITE, &nodes) {
            Ok(bytes) => match std::fs::write(&p, &bytes) {
                Ok(()) => {
                    self.status = format!(
                        "Exported PNG ({}x{}, {} bytes) to {}",
                        w,
                        h,
                        bytes.len(),
                        p.display()
                    );
                }
                Err(e) => {
                    self.status = format!("Error writing PNG '{}': {e}", p.display());
                }
            },
            Err(e) => {
                self.status = format!("Error rasterizing PNG: {e}");
            }
        }
    }

    fn export_pdf(&mut self) {
        let Some(p) = pick_save_file("PDF", &["pdf"], "diagram.pdf") else {
            return;
        };
        match self.diag.to_pdf().save(&p) {
            Ok(()) => {
                self.status = format!(
                    "Exported PDF ({} routing, auto-fit) to {}",
                    self.diag.route.label(),
                    p.display()
                );
            }
            Err(e) => {
                self.status = format!("Error exporting PDF '{}': {e}", p.display());
            }
        }
    }

    fn copy_svg_to_clipboard(&mut self, ctx: &egui::Context) {
        let svg = self.diag.to_svg();
        let len = svg.len();
        ctx.copy_text(svg);
        self.status = format!("Copied diagram SVG ({len} bytes) to clipboard");
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let cmd = egui::Modifiers::COMMAND;
        let cmd_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        let mut do_save = false;
        let mut do_save_as = false;
        let mut do_open = false;
        let mut do_undo = false;
        let mut do_redo = false;
        let mut do_del = false;
        let typing = ctx.egui_wants_keyboard_input();

        ctx.input_mut(|i| {
            if i.consume_key(cmd_shift, egui::Key::S) {
                do_save_as = true;
            } else if i.consume_key(cmd, egui::Key::S) {
                do_save = true;
            }
            if i.consume_key(cmd, egui::Key::O) {
                do_open = true;
            }
            if i.consume_key(cmd_shift, egui::Key::Z) || i.consume_key(cmd, egui::Key::Y) {
                do_redo = true;
            } else if i.consume_key(cmd, egui::Key::Z) {
                do_undo = true;
            }
            if !typing && i.consume_key(egui::Modifiers::NONE, egui::Key::Delete) {
                do_del = true;
            }
        });

        if do_save_as {
            self.save_file(true);
        } else if do_save {
            self.save_file(false);
        }
        if do_open {
            self.open_file();
        }
        if do_redo {
            self.redo();
        } else if do_undo {
            self.undo();
        }
        if do_del {
            self.delete_selected_node();
        }
    }

    fn handle_command_palette(&mut self, ctx: &egui::Context) {
        let cmds: &[(&str, &str)] = &[
            ("File: Open .vflw...", "Ctrl+O"),
            ("File: Save .vflw", "Ctrl+S"),
            ("File: Save As...", "Ctrl+Shift+S"),
            ("File: Import SVG...", ""),
            ("File: Export SVG...", ""),
            ("File: Export PNG...", ""),
            ("File: Export PDF...", ""),
            ("Interop: Copy Diagram SVG", ""),
            ("Edit: Undo", "Ctrl+Z"),
            ("Edit: Redo", "Ctrl+Y"),
            ("Edit: Delete Selected Node", "Delete"),
            ("Node: Add Process", ""),
            ("Node: Add Decision (Diamond)", ""),
            ("Node: Add Start/End (Pill)", ""),
            ("Node: Add Database (Cylinder)", ""),
            ("Node: Add Actor (Stick Figure)", ""),
            ("Layout: Auto-Layout (BFS Layers)", ""),
            ("Route: Straight", ""),
            ("Route: Orthogonal", ""),
            ("Route: Curved (Bezier)", ""),
            ("Pack: Flowchart Starter", ""),
            ("Pack: UML Class Diagram", ""),
            ("Pack: ER Diagram", ""),
            ("View: Toggle Snap Grid", ""),
            ("Mode: Toggle Click-to-Connect", ""),
        ];
        if let Some(idx) =
            draw_command_palette(ctx, &mut self.palette_open, &mut self.palette_query, cmds)
        {
            match idx {
                0 => self.open_file(),
                1 => self.save_file(false),
                2 => self.save_file(true),
                3 => self.import_svg(),
                4 => self.export_svg(),
                5 => self.export_png(),
                6 => self.export_pdf(),
                7 => self.copy_svg_to_clipboard(ctx),
                8 => self.undo(),
                9 => self.redo(),
                10 => self.delete_selected_node(),
                11 => self.add_node(NodeKind::Process),
                12 => self.add_node(NodeKind::Decision),
                13 => self.add_node(NodeKind::StartEnd),
                14 => self.add_node(NodeKind::Database),
                15 => self.add_node(NodeKind::Actor),
                16 => {
                    self.snapshot();
                    self.diag.auto_layout();
                    self.status = "Auto-laid out diagram in topological layers".into();
                }
                17 => {
                    self.snapshot();
                    self.diag.route = RouteMode::Straight;
                }
                18 => {
                    self.snapshot();
                    self.diag.route = RouteMode::Orthogonal;
                }
                19 => {
                    self.snapshot();
                    self.diag.route = RouteMode::Curved;
                }
                20 => self.load_template("flowchart"),
                21 => self.load_template("uml"),
                22 => self.load_template("er"),
                23 => self.snap_grid = !self.snap_grid,
                24 => self.connect_mode = !self.connect_mode,
                _ => {}
            }
        }
    }
}

fn draw_canvas_node(
    painter: &egui::Painter,
    nr: egui::Rect,
    n: &FlowNode,
    is_selected: bool,
    zoom: f32,
    accent: egui::Color32,
) {
    let fill = to_egui_color(n.color);
    let border_w = if is_selected { 2.5 } else { 1.4 };
    let border = egui::Stroke::new(border_w, accent);

    match n.kind {
        NodeKind::Process => {
            let rad = 6.0 * zoom;
            painter.rect_filled(nr, rad, fill);
            painter.rect_stroke(nr, rad, border, egui::StrokeKind::Inside);
        }
        NodeKind::StartEnd => {
            let rad = nr.width().min(nr.height()) * 0.5;
            painter.rect_filled(nr, rad, fill);
            painter.rect_stroke(nr, rad, border, egui::StrokeKind::Inside);
        }
        NodeKind::Decision => {
            let dp = diamond_points(nr.left(), nr.top(), nr.width(), nr.height());
            let pts: Vec<egui::Pos2> = dp.iter().map(|&(x, y)| egui::pos2(x, y)).collect();
            painter.add(egui::Shape::convex_polygon(
                pts.clone(),
                fill,
                egui::Stroke::NONE,
            ));
            painter.add(egui::Shape::closed_line(pts, border));
        }
        NodeKind::Database => {
            let rx = nr.width() * 0.5;
            let ry = cylinder_ry(nr.height());
            let cx = nr.center().x;
            let top_cy = nr.top() + ry;
            let bot_cy = nr.bottom() - ry;
            let rad = egui::vec2(rx, ry);
            painter.add(egui::Shape::ellipse_filled(
                egui::pos2(cx, bot_cy),
                rad,
                fill,
            ));
            painter.add(egui::Shape::ellipse_stroke(
                egui::pos2(cx, bot_cy),
                rad,
                border,
            ));
            let body = egui::Rect::from_min_max(
                egui::pos2(nr.left(), top_cy),
                egui::pos2(nr.right(), bot_cy),
            );
            painter.rect_filled(body, 0.0, fill);
            painter.line_segment(
                [egui::pos2(nr.left(), top_cy), egui::pos2(nr.left(), bot_cy)],
                border,
            );
            painter.line_segment(
                [
                    egui::pos2(nr.right(), top_cy),
                    egui::pos2(nr.right(), bot_cy),
                ],
                border,
            );
            painter.add(egui::Shape::ellipse_filled(
                egui::pos2(cx, top_cy),
                rad,
                fill,
            ));
            painter.add(egui::Shape::ellipse_stroke(
                egui::pos2(cx, top_cy),
                rad,
                border,
            ));
        }
        NodeKind::Actor => {
            if is_selected {
                painter.rect_stroke(
                    nr.expand(2.0),
                    4.0,
                    egui::Stroke::new(1.0, accent.linear_multiply(0.5)),
                    egui::StrokeKind::Outside,
                );
            }
            let cx = nr.center().x;
            let head_r = (nr.width().min(nr.height()) * 0.16).clamp(5.0, 14.0 * zoom);
            let head_cy = nr.top() + head_r + 3.0 * zoom;
            let neck_y = head_cy + head_r;
            let arm_y = neck_y + nr.height() * 0.15;
            let hip_y = nr.top() + nr.height() * 0.62;
            let foot_y = nr.top() + nr.height() * 0.88;
            let span = (nr.width() * 0.28).clamp(8.0, 26.0 * zoom);
            painter.circle_filled(egui::pos2(cx, head_cy), head_r, fill);
            painter.circle_stroke(egui::pos2(cx, head_cy), head_r, border);
            painter.line_segment([egui::pos2(cx, neck_y), egui::pos2(cx, hip_y)], border);
            painter.line_segment(
                [egui::pos2(cx - span, arm_y), egui::pos2(cx + span, arm_y)],
                border,
            );
            painter.line_segment(
                [egui::pos2(cx, hip_y), egui::pos2(cx - span * 0.85, foot_y)],
                border,
            );
            painter.line_segment(
                [egui::pos2(cx, hip_y), egui::pos2(cx + span * 0.85, foot_y)],
                border,
            );
        }
    }

    let font_id = egui::FontId::proportional((12.0 * zoom).clamp(8.0, 16.0));
    if n.kind == NodeKind::Actor {
        painter.text(
            egui::pos2(nr.center().x, nr.bottom() + 9.0 * zoom),
            egui::Align2::CENTER_CENTER,
            &n.label,
            font_id,
            egui::Color32::from_rgb(15, 23, 42),
        );
    } else {
        let center_bias = if n.kind == NodeKind::Database {
            cylinder_ry(nr.height()) * 0.35
        } else {
            0.0
        };
        let galley = painter.layout(
            n.label.clone(),
            font_id,
            egui::Color32::from_rgb(15, 23, 42),
            (nr.width() - 12.0).max(20.0),
        );
        let pos = egui::pos2(
            nr.center().x - galley.size().x * 0.5,
            nr.center().y + center_bias - galley.size().y * 0.5,
        );
        painter.galley(pos, galley, egui::Color32::from_rgb(15, 23, 42));
    }
}

impl eframe::App for FlowApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let accent = ColorRgba::rgb(2, 132, 199);
        let ctx = ui.ctx().clone();
        self.clamp_sel();
        self.handle_shortcuts(&ctx);
        self.handle_command_palette(&ctx);

        egui::Panel::top("flow_top").show(ui, |ui| {
            if draw_app_header(
                ui,
                "Vellum Flow",
                &self.diag.title,
                self.dirty,
                &mut self.prefs,
                accent,
            ) {
                apply_vellum_theme(&ctx, self.prefs.theme, accent);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open .vflw... (Ctrl+O)").clicked() {
                        self.open_file();
                        ui.close();
                    }
                    if ui.button("Import SVG...").clicked() {
                        self.import_svg();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Save .vflw (Ctrl+S)").clicked() {
                        self.save_file(false);
                        ui.close();
                    }
                    if ui.button("Save As... (Ctrl+Shift+S)").clicked() {
                        self.save_file(true);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Export SVG...").clicked() {
                        self.export_svg();
                        ui.close();
                    }
                    if ui.button("Export PNG...").clicked() {
                        self.export_png();
                        ui.close();
                    }
                    if ui.button("Export PDF...").clicked() {
                        self.export_pdf();
                        ui.close();
                    }
                });
                ui.menu_button("Edit", |ui| {
                    if ui
                        .add_enabled(self.history.can_undo(), egui::Button::new("Undo (Ctrl+Z)"))
                        .clicked()
                    {
                        self.undo();
                        ui.close();
                    }
                    if ui
                        .add_enabled(self.history.can_redo(), egui::Button::new("Redo (Ctrl+Y)"))
                        .clicked()
                    {
                        self.redo();
                        ui.close();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(
                            self.sel_node.is_some(),
                            egui::Button::new("Delete Node (Del)"),
                        )
                        .clicked()
                    {
                        self.delete_selected_node();
                        ui.close();
                    }
                    if ui.button("Auto-Layout (BFS)").clicked() {
                        self.snapshot();
                        self.diag.auto_layout();
                        self.status = "Auto-laid out diagram in topological layers".into();
                        ui.close();
                    }
                });
                ui.menu_button("Packs", |ui| {
                    if ui.button("Flowchart Starter").clicked() {
                        self.load_template("flowchart");
                        ui.close();
                    }
                    if ui.button("UML Class Diagram").clicked() {
                        self.load_template("uml");
                        ui.close();
                    }
                    if ui.button("ER Diagram").clicked() {
                        self.load_template("er");
                        ui.close();
                    }
                });
                ui.separator();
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
                if ui.button("Auto-Layout").clicked() {
                    self.snapshot();
                    self.diag.auto_layout();
                    self.status = "Auto-laid out diagram in topological layers".into();
                }
                if ui.button("Copy Diagram SVG").clicked() {
                    self.copy_svg_to_clipboard(&ctx);
                }
                if ui.button("Commands").clicked() {
                    self.palette_open = true;
                    self.palette_query.clear();
                }
            });
            ui.horizontal_wrapped(|ui| {
                for k in NodeKind::all() {
                    if ui.button(format!("+ {}", k.label())).clicked() {
                        self.add_node(k);
                    }
                }
                ui.separator();
                if ui
                    .selectable_label(self.connect_mode, "Connect Mode")
                    .on_hover_text("Click a target node on canvas to link from the selected node")
                    .clicked()
                {
                    self.connect_mode = !self.connect_mode;
                    if self.connect_mode {
                        self.status = "Connect mode ON — click target node to create edge".into();
                    }
                }
                ui.separator();
                for r in [
                    RouteMode::Orthogonal,
                    RouteMode::Straight,
                    RouteMode::Curved,
                ] {
                    if ui
                        .selectable_label(self.diag.route == r, r.label())
                        .clicked()
                    {
                        self.snapshot();
                        self.diag.route = r;
                        self.status = format!("Routing set to {}", r.label());
                    }
                }
                egui::ComboBox::from_id_salt("flow_zoom")
                    .selected_text(format!("{:.0}%", self.zoom * 100.0))
                    .width(62.0)
                    .show_ui(ui, |ui| {
                        for &z in ZOOM_LEVELS {
                            if ui
                                .selectable_label(
                                    (self.zoom - z).abs() < 0.01,
                                    format!("{:.0}%", z * 100.0),
                                )
                                .clicked()
                            {
                                self.zoom = z;
                            }
                        }
                    });
                ui.checkbox(&mut self.snap_grid, "Snap");
            });
        });

        self.rebuild_spatial_grid();
        let (_, _, max_x_stat, max_y_stat) = self.diag.bounds();
        let visible_indexed = self
            .spatial_grid
            .query_rect(flow_ops::Rect2D::new(
                0.0,
                0.0,
                (max_x_stat + 260.0).max(960.0),
                (max_y_stat + 240.0).max(620.0),
            ))
            .len();

        egui::Panel::bottom("flow_bottom").show(ui, |ui| {
            draw_status_bar(
                ui,
                &self.status,
                &format!(
                    "{} node(s) ({} indexed) | {} edge(s) | {} | Zoom: {:.0}%",
                    self.diag.nodes.len(),
                    visible_indexed,
                    self.diag.edges.len(),
                    self.diag.route.label(),
                    self.zoom * 100.0
                ),
            );
        });

        egui::Panel::left("flow_stencils")
            .default_size(176.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.heading("Stencils");
                    ui.separator();
                    ui.collapsing("BPMN 2.0", |ui| {
                        for desc in flow_ops::stencil_pack_bpmn() {
                            if ui
                                .button(desc.name)
                                .on_hover_text(format!(
                                    "Insert {} ({:.0}x{:.0}, layer '{}')",
                                    desc.name, desc.default_w, desc.default_h, desc.layer
                                ))
                                .clicked()
                            {
                                self.add_stencil(&desc);
                            }
                        }
                    });
                    ui.collapsing("Network", |ui| {
                        for desc in flow_ops::stencil_pack_network() {
                            if ui
                                .button(desc.name)
                                .on_hover_text(format!(
                                    "Insert {} ({:.0}x{:.0}, layer '{}')",
                                    desc.name, desc.default_w, desc.default_h, desc.layer
                                ))
                                .clicked()
                            {
                                self.add_stencil(&desc);
                            }
                        }
                    });
                });
            });

        egui::Panel::right("flow_props")
            .default_size(268.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.heading("Diagram");
                    ui.horizontal(|ui| {
                        ui.label("Title");
                        if ui.text_edit_singleline(&mut self.diag.title).changed() {
                            self.dirty = true;
                        }
                    });

                    // Layers visibility section
                    let layers = self.diag.all_layers();
                    if !layers.is_empty() {
                        ui.separator();
                        ui.strong("Layers");
                        ui.horizontal_wrapped(|ui| {
                            for layer in layers {
                                let mut visible = self.diag.is_layer_visible(&layer);
                                if ui.checkbox(&mut visible, &layer).changed() {
                                    if visible {
                                        self.diag.hidden_layers.retain(|h| h != &layer);
                                    } else if !self.diag.hidden_layers.contains(&layer) {
                                        self.diag.hidden_layers.push(layer);
                                    }
                                    self.dirty = true;
                                }
                            }
                        });
                    }

                    ui.separator();
                    ui.strong("Align & Distribute");
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("Left").clicked() {
                            self.align_visible_nodes(flow_ops::FlowAlignMode::Left);
                        }
                        if ui.small_button("Center X").clicked() {
                            self.align_visible_nodes(flow_ops::FlowAlignMode::CenterX);
                        }
                        if ui.small_button("Right").clicked() {
                            self.align_visible_nodes(flow_ops::FlowAlignMode::Right);
                        }
                        if ui.small_button("Top").clicked() {
                            self.align_visible_nodes(flow_ops::FlowAlignMode::Top);
                        }
                        if ui.small_button("Center Y").clicked() {
                            self.align_visible_nodes(flow_ops::FlowAlignMode::CenterY);
                        }
                        if ui.small_button("Bottom").clicked() {
                            self.align_visible_nodes(flow_ops::FlowAlignMode::Bottom);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("Distribute H").clicked() {
                            self.distribute_visible_nodes(flow_ops::FlowDistributeMode::Horizontal);
                        }
                        if ui.small_button("Distribute V").clicked() {
                            self.distribute_visible_nodes(flow_ops::FlowDistributeMode::Vertical);
                        }
                    });

                    ui.separator();
                    ui.heading("Node Inspector");
                    let mut delete_node = false;
                    let mut dirty_change = false;
                    let mut add_edge_req: Option<(u64, u64, String)> = None;
                    let mut del_edge_idx: Option<usize> = None;

                    let node_choices: Vec<(u64, String)> = self
                        .diag
                        .nodes
                        .iter()
                        .map(|n| (n.id, format!("#{} {}", n.id, n.label.replace('\n', " "))))
                        .collect();

                    if let Some(sel) = self.sel_node
                        && sel < self.diag.nodes.len()
                    {
                        let sel_id = self.diag.nodes[sel].id;
                        {
                            let n = &mut self.diag.nodes[sel];
                            ui.horizontal(|ui| {
                                ui.label("Kind");
                                egui::ComboBox::from_id_salt("flow_node_kind")
                                    .selected_text(n.kind.label())
                                    .show_ui(ui, |ui| {
                                        for k in NodeKind::all() {
                                            if ui.selectable_label(n.kind == k, k.label()).clicked()
                                            {
                                                n.kind = k;
                                                dirty_change = true;
                                            }
                                        }
                                    });
                            });
                            ui.label("Label:");
                            dirty_change |= ui
                                .add(
                                    egui::TextEdit::multiline(&mut n.label)
                                        .desired_rows(2)
                                        .desired_width(f32::INFINITY),
                                )
                                .changed();
                            ui.horizontal(|ui| {
                                ui.label("Layer");
                                dirty_change |= ui.text_edit_singleline(&mut n.layer).changed();
                            });
                            ui.horizontal(|ui| {
                                ui.label("X");
                                dirty_change |= ui
                                    .add(egui::DragValue::new(&mut n.x).range(0.0..=5000.0))
                                    .changed();
                                ui.label("Y");
                                dirty_change |= ui
                                    .add(egui::DragValue::new(&mut n.y).range(0.0..=5000.0))
                                    .changed();
                            });
                            ui.horizontal(|ui| {
                                ui.label("W");
                                dirty_change |= ui
                                    .add(egui::DragValue::new(&mut n.w).range(MIN_NODE_W..=800.0))
                                    .changed();
                                ui.label("H");
                                dirty_change |= ui
                                    .add(egui::DragValue::new(&mut n.h).range(MIN_NODE_H..=800.0))
                                    .changed();
                            });
                            ui.horizontal_wrapped(|ui| {
                                for (cname, col) in NODE_COLOR_PRESETS {
                                    let (sr, resp) = ui.allocate_exact_size(
                                        egui::vec2(18.0, 18.0),
                                        egui::Sense::click(),
                                    );
                                    ui.painter().rect_filled(sr, 3.0, to_egui_color(*col));
                                    let b = if n.color == *col {
                                        egui::Stroke::new(2.0, to_egui_color(accent))
                                    } else {
                                        egui::Stroke::new(0.8, egui::Color32::from_gray(150))
                                    };
                                    ui.painter()
                                        .rect_stroke(sr, 3.0, b, egui::StrokeKind::Inside);
                                    if resp.on_hover_text(*cname).clicked() {
                                        n.color = *col;
                                        dirty_change = true;
                                    }
                                }
                            });
                            if ui.button("Delete Node (Del)").clicked() {
                                delete_node = true;
                            }
                        }

                        ui.separator();
                        ui.strong("Connect To");
                        let targets: Vec<(u64, String)> = node_choices
                            .iter()
                            .filter(|(id, _)| *id != sel_id)
                            .cloned()
                            .collect();
                        if !targets.is_empty() {
                            if self
                                .connect_target_id
                                .is_none_or(|tid| !targets.iter().any(|(id, _)| *id == tid))
                            {
                                self.connect_target_id = Some(targets[0].0);
                            }
                            let cur_label = targets
                                .iter()
                                .find(|(id, _)| Some(*id) == self.connect_target_id)
                                .map(|(_, l)| l.as_str())
                                .unwrap_or("Pick target");
                            egui::ComboBox::from_id_salt("flow_connect_target")
                                .selected_text(cur_label)
                                .width(190.0)
                                .show_ui(ui, |ui| {
                                    for (tid, lbl) in &targets {
                                        if ui
                                            .selectable_label(
                                                self.connect_target_id == Some(*tid),
                                                lbl,
                                            )
                                            .clicked()
                                        {
                                            self.connect_target_id = Some(*tid);
                                        }
                                    }
                                });
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.new_edge_label)
                                        .hint_text("edge label")
                                        .desired_width(130.0),
                                );
                                if ui.button("+ Edge").clicked()
                                    && let Some(tid) = self.connect_target_id
                                {
                                    add_edge_req =
                                        Some((sel_id, tid, self.new_edge_label.trim().to_string()));
                                }
                            });
                        } else {
                            ui.weak("Add another node to create connectors.");
                        }

                        ui.separator();
                        ui.strong("Edges for Node");
                        let mut any_edge = false;
                        for (ei, e) in self.diag.edges.iter_mut().enumerate() {
                            if e.from != sel_id && e.to != sel_id {
                                continue;
                            }
                            any_edge = true;
                            let dir = if e.from == sel_id {
                                format!("-> #{}", e.to)
                            } else {
                                format!("<- #{}", e.from)
                            };
                            ui.horizontal(|ui| {
                                ui.label(dir);
                                dirty_change |= ui
                                    .add(
                                        egui::TextEdit::singleline(&mut e.label)
                                            .desired_width(110.0),
                                    )
                                    .changed();
                                if ui.small_button("X").clicked() {
                                    del_edge_idx = Some(ei);
                                }
                            });
                        }
                        if !any_edge {
                            ui.weak("No connectors attached.");
                        }
                    } else {
                        ui.weak("Select a node on the canvas to inspect or connect it.");
                    }

                    if dirty_change {
                        self.dirty = true;
                    }
                    if let Some((from, to, lbl)) = add_edge_req {
                        self.snapshot();
                        if self.diag.add_edge(from, to, lbl) {
                            self.new_edge_label.clear();
                            self.status = format!("Connected #{from} -> #{to}");
                        } else {
                            self.status = "Edge already exists or is invalid".into();
                        }
                    }
                    if let Some(ei) = del_edge_idx
                        && ei < self.diag.edges.len()
                    {
                        self.snapshot();
                        let rem = self.diag.edges.remove(ei);
                        self.status = format!("Removed edge #{} -> #{}", rem.from, rem.to);
                    }
                    if delete_node {
                        self.delete_selected_node();
                    }
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            let zoom = self.zoom;
            let snap_grid = self.snap_grid;
            let (_, _, max_x, max_y) = self.diag.bounds();
            let canvas_w = (max_x + 260.0).max(960.0) * zoom;
            let canvas_h = (max_y + 240.0).max(620.0) * zoom;
            let accent_c = to_egui_color(accent);
            let edge_color = egui::Color32::from_rgb(71, 85, 105);
            let dark_mode = ui.visuals().dark_mode;

            let mut clicked_node: Option<(usize, u64)> = None;
            let mut drag_move: Option<(usize, egui::Vec2, bool)> = None;
            let mut drag_resize: Option<(usize, egui::Vec2, bool)> = None;
            let mut end_drag = false;

            let mut hovered_hit_ids: Vec<u64> = Vec::new();
            egui::ScrollArea::both().show(ui, |ui| {
                let (rect, canvas_resp) =
                    ui.allocate_exact_size(egui::vec2(canvas_w, canvas_h), egui::Sense::hover());
                if let Some(ptr) = canvas_resp.hover_pos() {
                    let wx = (ptr.x - rect.left()) / zoom;
                    let wy = (ptr.y - rect.top()) / zoom;
                    hovered_hit_ids = self.spatial_grid.hit_test(wx, wy);
                }
                let painter = ui.painter_at(rect);

                // Subtle canvas backdrop & grid dots
                let bg = if dark_mode {
                    egui::Color32::from_rgb(20, 26, 36)
                } else {
                    egui::Color32::from_rgb(250, 252, 255)
                };
                painter.rect_filled(rect, 0.0, bg);
                if snap_grid && zoom >= 0.5 {
                    let step = 20.0 * zoom;
                    let dot = if dark_mode {
                        egui::Color32::from_rgba_unmultiplied(100, 116, 139, 70)
                    } else {
                        egui::Color32::from_rgba_unmultiplied(148, 163, 184, 80)
                    };
                    let mut gx = rect.left() + step;
                    while gx < rect.right() {
                        let mut gy = rect.top() + step;
                        while gy < rect.bottom() {
                            painter.circle_filled(egui::pos2(gx, gy), 1.0, dot);
                            gy += step;
                        }
                        gx += step;
                    }
                }

                // Draw edges + rotated arrowheads + pill labels
                let visible_ids: Vec<u64> =
                    self.diag.visible_nodes().iter().map(|n| n.id).collect();
                let edge_stroke = egui::Stroke::new((2.0 * zoom).max(1.2), edge_color);
                for e in &self.diag.edges {
                    if !visible_ids.contains(&e.from) || !visible_ids.contains(&e.to) {
                        continue;
                    }
                    if let (Some(a), Some(b)) = (
                        self.diag.nodes.iter().find(|n| n.id == e.from),
                        self.diag.nodes.iter().find(|n| n.id == e.to),
                    ) {
                        let (p1, p2) = edge_ports(a, b);
                        let pts = edge_polyline(p1, p2, self.diag.route);
                        let screen_pts: Vec<egui::Pos2> = pts
                            .iter()
                            .map(|&(x, y)| rect.min + egui::vec2(x * zoom, y * zoom))
                            .collect();
                        painter.line(screen_pts, edge_stroke);

                        let prev = incoming_segment_start(&pts);
                        let tri = arrowhead_triangle(p2, prev, 10.0);
                        painter.add(egui::Shape::convex_polygon(
                            tri.iter()
                                .map(|&(x, y)| rect.min + egui::vec2(x * zoom, y * zoom))
                                .collect(),
                            edge_color,
                            egui::Stroke::NONE,
                        ));

                        if !e.label.trim().is_empty() {
                            let mid = polyline_midpoint(&pts);
                            let sc = rect.min + egui::vec2(mid.0 * zoom, mid.1 * zoom);
                            let galley = painter.layout_no_wrap(
                                e.label.clone(),
                                egui::FontId::proportional((10.5 * zoom).clamp(8.0, 13.0)),
                                egui::Color32::from_rgb(51, 65, 85),
                            );
                            let pill = egui::Rect::from_center_size(
                                sc,
                                galley.size() + egui::vec2(10.0, 4.0),
                            );
                            painter.rect_filled(pill, 4.0, egui::Color32::WHITE);
                            painter.rect_stroke(
                                pill,
                                4.0,
                                egui::Stroke::new(0.8, egui::Color32::from_rgb(203, 213, 225)),
                                egui::StrokeKind::Inside,
                            );
                            painter.galley(
                                pill.center() - galley.size() * 0.5,
                                galley,
                                egui::Color32::from_rgb(51, 65, 85),
                            );
                        }
                    }
                }

                // Draw visible nodes + interactions
                for (i, n) in self.diag.nodes.iter().enumerate() {
                    if !self.diag.is_layer_visible(&n.layer) {
                        continue;
                    }
                    let is_selected = self.sel_node == Some(i);
                    let nr = egui::Rect::from_min_size(
                        rect.min + egui::vec2(n.x * zoom, n.y * zoom),
                        egui::vec2(n.w * zoom, n.h * zoom),
                    );
                    let handle_rect =
                        egui::Rect::from_center_size(nr.right_bottom(), egui::vec2(10.0, 10.0));
                    let mut resizing = false;
                    if is_selected {
                        let hresp = ui
                            .interact(
                                handle_rect.expand(3.0),
                                egui::Id::unique(("flow_rsz", n.id)),
                                egui::Sense::drag(),
                            )
                            .on_hover_cursor(egui::CursorIcon::ResizeSouthEast);
                        if hresp.drag_started() || hresp.dragged() {
                            resizing = true;
                            drag_resize = Some((i, hresp.drag_delta(), hresp.drag_started()));
                        }
                        if hresp.drag_stopped() {
                            end_drag = true;
                        }
                    }

                    let resp = ui.interact(
                        nr,
                        egui::Id::unique(("flow_node", n.id)),
                        egui::Sense::click_and_drag(),
                    );
                    if resp.clicked() {
                        clicked_node = Some((i, n.id));
                    }
                    if !resizing && (resp.drag_started() || resp.dragged()) {
                        drag_move = Some((i, resp.drag_delta(), resp.drag_started()));
                    }
                    if resp.drag_stopped() {
                        end_drag = true;
                    }

                    draw_canvas_node(&painter, nr, n, is_selected, zoom, accent_c);
                    if is_selected {
                        painter.rect_filled(handle_rect, 2.0, accent_c);
                        painter.rect_stroke(
                            handle_rect,
                            2.0,
                            egui::Stroke::new(1.0, egui::Color32::WHITE),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
            });

            if let Some((i, target_id)) = clicked_node {
                if self.connect_mode
                    && let Some(src_idx) = self.sel_node
                    && let Some(src_node) = self.diag.nodes.get(src_idx)
                    && src_node.id != target_id
                {
                    let src_id = src_node.id;
                    self.snapshot();
                    if self.diag.add_edge(src_id, target_id, String::new()) {
                        self.status = format!("Connected #{src_id} -> #{target_id}");
                    } else {
                        self.status = format!("Edge #{src_id} -> #{target_id} already exists");
                    }
                    self.connect_mode = false;
                } else {
                    self.sel_node = Some(i);
                }
            }
            if let Some((i, delta, started)) = drag_move {
                if started && !self.drag_snapshot_taken {
                    self.history.push(self.diag.clone());
                    self.drag_snapshot_taken = true;
                }
                if delta.x != 0.0 || delta.y != 0.0 {
                    if let Some(n) = self.diag.nodes.get_mut(i) {
                        n.x = snap_coord(n.x + delta.x / zoom, snap_grid);
                        n.y = snap_coord(n.y + delta.y / zoom, snap_grid);
                    }
                    self.sel_node = Some(i);
                    self.dirty = true;
                }
            }
            if let Some((i, delta, started)) = drag_resize {
                if started && !self.drag_snapshot_taken {
                    self.history.push(self.diag.clone());
                    self.drag_snapshot_taken = true;
                }
                if delta.x != 0.0 || delta.y != 0.0 {
                    if let Some(n) = self.diag.nodes.get_mut(i) {
                        n.w = snap_coord((n.w + delta.x / zoom).max(MIN_NODE_W), snap_grid)
                            .max(MIN_NODE_W);
                        n.h = snap_coord((n.h + delta.y / zoom).max(MIN_NODE_H), snap_grid)
                            .max(MIN_NODE_H);
                    }
                    self.dirty = true;
                }
            }
            if let Some(&hit_id) = hovered_hit_ids.last() {
                let _ = hit_id;
            }
            if end_drag {
                self.drag_snapshot_taken = false;
                self.rebuild_spatial_grid();
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    run_vellum_app(
        "Vellum Flow — Offline Diagramming",
        [1180.0, 740.0],
        |cc| Box::new(FlowApp::new(cc)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrowhead_rotates_for_all_cardinal_and_diagonal_angles() {
        // Pointing right -> wings behind tip (x < tip.x).
        let right = arrowhead_triangle((100.0, 50.0), (0.0, 50.0), 10.0);
        assert!(right[1].0 < 100.0 && right[2].0 < 100.0);
        assert!((right[1].1 + right[2].1 - 100.0).abs() < 0.01);

        // Pointing left -> wings ahead of tip (x > tip.x).
        let left = arrowhead_triangle((0.0, 50.0), (100.0, 50.0), 10.0);
        assert!(left[1].0 > 0.0 && left[2].0 > 0.0);

        // Pointing down -> wings above tip (y < tip.y).
        let down = arrowhead_triangle((50.0, 100.0), (50.0, 0.0), 10.0);
        assert!(down[1].1 < 100.0 && down[2].1 < 100.0);

        // Pointing up -> wings below tip (y > tip.y).
        let up = arrowhead_triangle((50.0, 0.0), (50.0, 100.0), 10.0);
        assert!(up[1].1 > 0.0 && up[2].1 > 0.0);
    }

    #[test]
    fn auto_layout_places_nodes_without_overlap() {
        let mut diag = Diagram::template("uml");
        for n in &mut diag.nodes {
            n.x = 10.0;
            n.y = 10.0;
        }
        diag.auto_layout();
        for i in 0..diag.nodes.len() {
            for j in (i + 1)..diag.nodes.len() {
                let a = &diag.nodes[i];
                let b = &diag.nodes[j];
                let overlaps =
                    a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y;
                assert!(!overlaps, "nodes {} and {} overlapped", a.id, b.id);
            }
        }
    }

    #[test]
    fn duplicate_edge_prevention_and_node_deletion_cleanup() {
        let mut diag = Diagram::template("flowchart");
        let start_edges = diag.edges.len();
        // Existing edge 2 -> 3 must be rejected; self-loop rejected.
        assert!(!diag.add_edge(2, 3, "dup".into()));
        assert!(!diag.add_edge(2, 2, "self".into()));
        assert_eq!(diag.edges.len(), start_edges);

        // Delete node 3 ("Edit Locally", id=3); edges touching 3 must be gone.
        let idx = diag.nodes.iter().position(|n| n.id == 3).unwrap();
        diag.delete_node(idx);
        assert!(!diag.edges.iter().any(|e| e.from == 3 || e.to == 3));
    }

    #[test]
    fn svg_and_pdf_include_shapes_labels_and_creator() {
        let diag = Diagram::template("flowchart");
        let svg = diag.to_svg();
        assert!(svg.contains("<polygon")); // Decision diamond + arrowheads
        assert!(svg.contains("<ellipse")); // Database cylinder
        assert!(svg.contains("<circle")); // Actor head
        assert!(svg.contains("check")); // Edge label

        let bytes = diag.to_pdf().to_bytes().expect("pdf bytes");
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.starts_with("%PDF-1.4"));
        assert!(pdf.contains("/Creator (Vellum Flow)"));
        assert!(pdf.contains("check"));
    }

    #[test]
    fn svg_import_matches_text_labels_and_lines() {
        let svg = svg_document(
            500.0,
            300.0,
            r##"
            <rect x="20" y="40" width="120" height="50" fill="#FFFFFF" stroke="#0284C7"/>
            <text x="80" y="68">Alpha</text>
            <rect x="240" y="40" width="120" height="50" fill="#E0F2FE" stroke="#0284C7"/>
            <text x="300" y="68">Beta</text>
            <line x1="140" y1="65" x2="240" y2="65" stroke="#475569"/>
            "##,
        );
        let (diag, rep) = Diagram::from_svg_with_report(&svg);
        assert_eq!(rep.nodes_imported, 2);
        assert_eq!(rep.labels_matched, 2);
        assert_eq!(rep.edges_imported, 1);
        assert_eq!(diag.nodes[0].label, "Alpha");
        assert_eq!(diag.nodes[1].label, "Beta");
        assert_eq!(diag.edges.len(), 1);
    }
}
