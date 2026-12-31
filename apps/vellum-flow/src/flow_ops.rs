//! Headless diagramming operations for Vellum Flow:
//! - Multi-select alignment, distribution, grouping, and z-order management
//! - Obstacle-avoiding orthogonal Manhattan connector routing
//! - Cell-based spatial hash grid for fast viewport and hit-test queries
//! - BPMN and Network stencil packs
//! - Curved SVG `<path>` Bezier parser & flattener
//! - Zero-dependency pure-Rust RGBA -> valid PNG encoder

use std::collections::{BTreeSet, HashMap, HashSet};
use vellum_core::ColorRgba;

/// Axis-aligned rectangle used by spatial indexing, alignment, routing, and raster export.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect2D {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect2D {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn cx(&self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn cy(&self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn expanded(&self, pad: f32) -> Self {
        Self {
            x: self.x - pad,
            y: self.y - pad,
            w: (self.w + pad * 2.0).max(0.0),
            h: (self.h + pad * 2.0).max(0.0),
        }
    }

    pub fn contains_point(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    pub fn intersects(&self, other: &Self) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}

/// Alignment modes for multi-selected shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowAlignMode {
    Left,
    CenterX,
    Right,
    Top,
    CenterY,
    Bottom,
}

/// Distribution modes for multi-selected shapes (requires 3+ shapes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowDistributeMode {
    Horizontal,
    Vertical,
}

/// Aligns a slice of `(id, Rect2D)` entries to the bounding edge or center of the group.
pub fn align_rects(rects: &mut [(u64, Rect2D)], mode: FlowAlignMode) {
    if rects.len() < 2 {
        return;
    }
    let min_x = rects.iter().map(|(_, r)| r.x).fold(f32::INFINITY, f32::min);
    let max_x = rects
        .iter()
        .map(|(_, r)| r.right())
        .fold(f32::NEG_INFINITY, f32::max);
    let min_y = rects.iter().map(|(_, r)| r.y).fold(f32::INFINITY, f32::min);
    let max_y = rects
        .iter()
        .map(|(_, r)| r.bottom())
        .fold(f32::NEG_INFINITY, f32::max);
    let mid_x = (min_x + max_x) * 0.5;
    let mid_y = (min_y + max_y) * 0.5;

    for (_, r) in rects.iter_mut() {
        match mode {
            FlowAlignMode::Left => r.x = min_x,
            FlowAlignMode::CenterX => r.x = mid_x - r.w * 0.5,
            FlowAlignMode::Right => r.x = max_x - r.w,
            FlowAlignMode::Top => r.y = min_y,
            FlowAlignMode::CenterY => r.y = mid_y - r.h * 0.5,
            FlowAlignMode::Bottom => r.y = max_y - r.h,
        }
    }
}

/// Evenly distributes the edge-to-edge gap between 3+ rectangles while keeping
/// the outermost two shapes anchored in place.
pub fn distribute_rects(rects: &mut [(u64, Rect2D)], mode: FlowDistributeMode) {
    if rects.len() < 3 {
        return;
    }
    let mut order: Vec<usize> = (0..rects.len()).collect();
    match mode {
        FlowDistributeMode::Horizontal => {
            order.sort_by(|&a, &b| rects[a].1.x.total_cmp(&rects[b].1.x));
            let first = rects[order[0]].1.x;
            let last_right = rects[*order.last().unwrap()].1.right();
            let total_w: f32 = order.iter().map(|&i| rects[i].1.w).sum();
            let gap = ((last_right - first) - total_w) / (order.len() - 1) as f32;
            let mut cursor = first;
            for idx in order {
                rects[idx].1.x = cursor;
                cursor += rects[idx].1.w + gap;
            }
        }
        FlowDistributeMode::Vertical => {
            order.sort_by(|&a, &b| rects[a].1.y.total_cmp(&rects[b].1.y));
            let first = rects[order[0]].1.y;
            let last_bottom = rects[*order.last().unwrap()].1.bottom();
            let total_h: f32 = order.iter().map(|&i| rects[i].1.h).sum();
            let gap = ((last_bottom - first) - total_h) / (order.len() - 1) as f32;
            let mut cursor = first;
            for idx in order {
                rects[idx].1.y = cursor;
                cursor += rects[idx].1.h + gap;
            }
        }
    }
}

/// Bidirectional group registry mapping group IDs to member node IDs.
#[derive(Debug, Clone, Default)]
pub struct GroupMap {
    next_group_id: u64,
    groups: HashMap<u64, BTreeSet<u64>>,
    node_to_group: HashMap<u64, u64>,
}

impl GroupMap {
    pub fn new() -> Self {
        Self {
            next_group_id: 1,
            groups: HashMap::new(),
            node_to_group: HashMap::new(),
        }
    }

    /// Creates a new group containing `node_ids` (moving nodes out of any prior group).
    /// Returns `None` if fewer than 2 unique nodes are supplied.
    pub fn create_group(&mut self, node_ids: &[u64]) -> Option<u64> {
        let unique: BTreeSet<u64> = node_ids.iter().copied().collect();
        if unique.len() < 2 {
            return None;
        }
        for &nid in &unique {
            self.remove_node(nid);
        }
        let gid = self.next_group_id;
        self.next_group_id += 1;
        for &nid in &unique {
            self.node_to_group.insert(nid, gid);
        }
        self.groups.insert(gid, unique);
        Some(gid)
    }

    pub fn ungroup(&mut self, group_id: u64) -> Option<Vec<u64>> {
        let members = self.groups.remove(&group_id)?;
        for &nid in &members {
            if self.node_to_group.get(&nid) == Some(&group_id) {
                self.node_to_group.remove(&nid);
            }
        }
        Some(members.into_iter().collect())
    }

    pub fn group_of(&self, node_id: u64) -> Option<u64> {
        self.node_to_group.get(&node_id).copied()
    }

    pub fn members_of(&self, group_id: u64) -> Vec<u64> {
        self.groups
            .get(&group_id)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Expands a selection so selecting any member includes its entire group.
    pub fn expand_selection(&self, selected: &[u64]) -> Vec<u64> {
        let mut out = BTreeSet::new();
        for &nid in selected {
            if let Some(gid) = self.group_of(nid) {
                if let Some(members) = self.groups.get(&gid) {
                    out.extend(members.iter().copied());
                }
            } else {
                out.insert(nid);
            }
        }
        out.into_iter().collect()
    }

    pub fn remove_node(&mut self, node_id: u64) {
        if let Some(gid) = self.node_to_group.remove(&node_id)
            && let Some(members) = self.groups.get_mut(&gid)
        {
            members.remove(&node_id);
            if members.len() < 2 {
                let remaining: Vec<u64> = members.iter().copied().collect();
                self.groups.remove(&gid);
                for rem in remaining {
                    self.node_to_group.remove(&rem);
                }
            }
        }
    }
}

/// Z-order operations (index 0 = back, last index = front).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZOrderAction {
    BringToFront,
    SendToBack,
    BringForward,
    SendBackward,
}

/// Reorders `target` within `ids` according to `action`. Returns `true` if order changed.
pub fn reorder_z_index(ids: &mut Vec<u64>, target: u64, action: ZOrderAction) -> bool {
    let Some(pos) = ids.iter().position(|&id| id == target) else {
        return false;
    };
    let last = ids.len() - 1;
    match action {
        ZOrderAction::BringToFront if pos < last => {
            let item = ids.remove(pos);
            ids.push(item);
            true
        }
        ZOrderAction::SendToBack if pos > 0 => {
            let item = ids.remove(pos);
            ids.insert(0, item);
            true
        }
        ZOrderAction::BringForward if pos < last => {
            ids.swap(pos, pos + 1);
            true
        }
        ZOrderAction::SendBackward if pos > 0 => {
            ids.swap(pos, pos - 1);
            true
        }
        _ => false,
    }
}

fn segment_hits_rect(a: (f32, f32), b: (f32, f32), r: &Rect2D) -> bool {
    let eps = 1e-3f32;
    let min_x = a.0.min(b.0);
    let max_x = a.0.max(b.0);
    let min_y = a.1.min(b.1);
    let max_y = a.1.max(b.1);

    // Horizontal segment
    if (a.1 - b.1).abs() <= eps {
        let y = a.1;
        return y > r.y + eps
            && y < r.bottom() - eps
            && max_x > r.x + eps
            && min_x < r.right() - eps;
    }
    // Vertical segment
    if (a.0 - b.0).abs() <= eps {
        let x = a.0;
        return x > r.x + eps
            && x < r.right() - eps
            && max_y > r.y + eps
            && min_y < r.bottom() - eps;
    }
    // Fallback bounding-box test for any non-axis-aligned segment
    max_x > r.x + eps && min_x < r.right() - eps && max_y > r.y + eps && min_y < r.bottom() - eps
}

fn path_clear(pts: &[(f32, f32)], obstacles: &[Rect2D]) -> bool {
    pts.windows(2)
        .all(|w| !obstacles.iter().any(|o| segment_hits_rect(w[0], w[1], o)))
}

fn polyline_len(pts: &[(f32, f32)]) -> f32 {
    pts.windows(2)
        .map(|w| (w[1].0 - w[0].0).abs() + (w[1].1 - w[0].1).abs())
        .sum()
}

fn simplify_orthogonal(pts: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::with_capacity(pts.len());
    for p in pts {
        if let Some(&last) = out.last()
            && (last.0 - p.0).abs() < 1e-3
            && (last.1 - p.1).abs() < 1e-3
        {
            continue;
        }
        out.push(p);
        while out.len() >= 3 {
            let n = out.len();
            let (a, b, c) = (out[n - 3], out[n - 2], out[n - 1]);
            let same_x = (a.0 - b.0).abs() < 1e-3 && (b.0 - c.0).abs() < 1e-3;
            let same_y = (a.1 - b.1).abs() < 1e-3 && (b.1 - c.1).abs() < 1e-3;
            if same_x || same_y {
                out.remove(n - 2);
            } else {
                break;
            }
        }
    }
    out
}

/// Computes an orthogonal Manhattan polyline from `from` to `to` that routes around
/// `obstacles` inflated by `pad` whenever a direct L- or Z-bend collides.
pub fn route_orthogonal_avoiding(
    from: (f32, f32),
    to: (f32, f32),
    obstacles: &[Rect2D],
    pad: f32,
) -> Vec<(f32, f32)> {
    let inflated: Vec<Rect2D> = obstacles.iter().map(|r| r.expanded(pad.max(0.0))).collect();
    let mid_x = (from.0 + to.0) * 0.5;
    let mid_y = (from.1 + to.1) * 0.5;

    let mut candidates = vec![
        vec![from, (mid_x, from.1), (mid_x, to.1), to],
        vec![from, (from.0, mid_y), (to.0, mid_y), to],
        vec![from, (to.0, from.1), to],
        vec![from, (from.0, to.1), to],
    ];

    if let Some(best_direct) = candidates
        .drain(..)
        .map(simplify_orthogonal)
        .filter(|p| path_clear(p, &inflated))
        .min_by(|a, b| polyline_len(a).total_cmp(&polyline_len(b)))
    {
        return best_direct;
    }

    // Generate detour channels around every obstacle (plus the aggregate envelope).
    let mut x_channels = Vec::new();
    let mut y_channels = Vec::new();
    let mut min_x = from.0.min(to.0);
    let mut max_x = from.0.max(to.0);
    let mut min_y = from.1.min(to.1);
    let mut max_y = from.1.max(to.1);
    for o in &inflated {
        min_x = min_x.min(o.x);
        max_x = max_x.max(o.right());
        min_y = min_y.min(o.y);
        max_y = max_y.max(o.bottom());
        x_channels.push(o.x - 1.0);
        x_channels.push(o.right() + 1.0);
        y_channels.push(o.y - 1.0);
        y_channels.push(o.bottom() + 1.0);
    }
    x_channels.push(min_x - 8.0);
    x_channels.push(max_x + 8.0);
    y_channels.push(min_y - 8.0);
    y_channels.push(max_y + 8.0);

    let mut detours: Vec<Vec<(f32, f32)>> = Vec::new();
    for &yc in &y_channels {
        detours.push(simplify_orthogonal(vec![
            from,
            (from.0, yc),
            (to.0, yc),
            to,
        ]));
    }
    for &xc in &x_channels {
        detours.push(simplify_orthogonal(vec![
            from,
            (xc, from.1),
            (xc, to.1),
            to,
        ]));
    }
    // 5-segment escape corridors combining both x and y channels
    for &xc in &[min_x - 8.0, max_x + 8.0] {
        for &yc in &y_channels {
            detours.push(simplify_orthogonal(vec![
                from,
                (xc, from.1),
                (xc, yc),
                (to.0, yc),
                to,
            ]));
        }
    }

    if let Some(best_detour) = detours
        .into_iter()
        .filter(|p| path_clear(p, &inflated))
        .min_by(|a, b| polyline_len(a).total_cmp(&polyline_len(b)))
    {
        return best_detour;
    }

    // Fallback: standard orthogonal midpoint jog if endpoints are completely enclosed.
    simplify_orthogonal(vec![from, (mid_x, from.1), (mid_x, to.1), to])
}

/// Cell-based spatial hash grid for fast viewport culling and point hit-testing on large diagrams.
#[derive(Debug, Clone)]
pub struct SpatialGrid {
    cell_size: f32,
    cells: HashMap<(i32, i32), Vec<u64>>,
    bounds: HashMap<u64, Rect2D>,
}

impl SpatialGrid {
    pub fn new(cell_size: f32) -> Self {
        Self {
            cell_size: cell_size.max(8.0),
            cells: HashMap::new(),
            bounds: HashMap::new(),
        }
    }

    fn cell_coord(&self, v: f32) -> i32 {
        (v / self.cell_size).floor() as i32
    }

    fn cell_range(&self, r: &Rect2D) -> (i32, i32, i32, i32) {
        (
            self.cell_coord(r.x),
            self.cell_coord(r.right()),
            self.cell_coord(r.y),
            self.cell_coord(r.bottom()),
        )
    }

    pub fn insert(&mut self, id: u64, rect: Rect2D) {
        self.remove(id);
        let (x0, x1, y0, y1) = self.cell_range(&rect);
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                self.cells.entry((cx, cy)).or_default().push(id);
            }
        }
        self.bounds.insert(id, rect);
    }

    pub fn update(&mut self, id: u64, rect: Rect2D) {
        self.insert(id, rect);
    }

    pub fn remove(&mut self, id: u64) {
        let Some(old) = self.bounds.remove(&id) else {
            return;
        };
        let (x0, x1, y0, y1) = self.cell_range(&old);
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                if let Some(bucket) = self.cells.get_mut(&(cx, cy)) {
                    bucket.retain(|&bid| bid != id);
                    if bucket.is_empty() {
                        self.cells.remove(&(cx, cy));
                    }
                }
            }
        }
    }

    pub fn query_rect(&self, viewport: Rect2D) -> Vec<u64> {
        let (x0, x1, y0, y1) = self.cell_range(&viewport);
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                if let Some(bucket) = self.cells.get(&(cx, cy)) {
                    for &id in bucket {
                        if seen.insert(id)
                            && let Some(r) = self.bounds.get(&id)
                            && r.intersects(&viewport)
                        {
                            out.push(id);
                        }
                    }
                }
            }
        }
        out.sort_unstable();
        out
    }

    pub fn hit_test(&self, px: f32, py: f32) -> Vec<u64> {
        let cx = self.cell_coord(px);
        let cy = self.cell_coord(py);
        let mut out = Vec::new();
        if let Some(bucket) = self.cells.get(&(cx, cy)) {
            for &id in bucket {
                if let Some(r) = self.bounds.get(&id)
                    && r.contains_point(px, py)
                {
                    out.push(id);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    pub fn len(&self) -> usize {
        self.bounds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bounds.is_empty()
    }

    pub fn clear(&mut self) {
        self.cells.clear();
        self.bounds.clear();
    }
}

/// Ready-to-insert stencil descriptor for diagram shape libraries.
#[derive(Debug, Clone, PartialEq)]
pub struct StencilDescriptor {
    pub name: &'static str,
    pub category: &'static str,
    pub shape_hint: &'static str,
    pub default_w: f32,
    pub default_h: f32,
    pub fill: ColorRgba,
    pub layer: &'static str,
}

/// BPMN 2.0 stencil pack descriptors.
pub fn stencil_pack_bpmn() -> Vec<StencilDescriptor> {
    vec![
        StencilDescriptor {
            name: "Start Event",
            category: "BPMN",
            shape_hint: "start_end",
            default_w: 64.0,
            default_h: 64.0,
            fill: ColorRgba::rgb(220, 252, 231),
            layer: "BPMN",
        },
        StencilDescriptor {
            name: "User Task",
            category: "BPMN",
            shape_hint: "process",
            default_w: 144.0,
            default_h: 64.0,
            fill: ColorRgba::rgb(224, 242, 254),
            layer: "BPMN",
        },
        StencilDescriptor {
            name: "Sub-Process",
            category: "BPMN",
            shape_hint: "process",
            default_w: 168.0,
            default_h: 76.0,
            fill: ColorRgba::rgb(237, 233, 254),
            layer: "BPMN",
        },
        StencilDescriptor {
            name: "Exclusive Gateway",
            category: "BPMN",
            shape_hint: "decision",
            default_w: 76.0,
            default_h: 76.0,
            fill: ColorRgba::rgb(254, 243, 199),
            layer: "BPMN",
        },
        StencilDescriptor {
            name: "Parallel Gateway",
            category: "BPMN",
            shape_hint: "decision",
            default_w: 76.0,
            default_h: 76.0,
            fill: ColorRgba::rgb(254, 249, 195),
            layer: "BPMN",
        },
        StencilDescriptor {
            name: "Data Store",
            category: "BPMN",
            shape_hint: "database",
            default_w: 112.0,
            default_h: 64.0,
            fill: ColorRgba::rgb(241, 245, 249),
            layer: "Data",
        },
        StencilDescriptor {
            name: "Participant Pool",
            category: "BPMN",
            shape_hint: "actor",
            default_w: 84.0,
            default_h: 92.0,
            fill: ColorRgba::rgb(224, 242, 254),
            layer: "Pools",
        },
        StencilDescriptor {
            name: "End Event",
            category: "BPMN",
            shape_hint: "start_end",
            default_w: 64.0,
            default_h: 64.0,
            fill: ColorRgba::rgb(255, 228, 230),
            layer: "BPMN",
        },
    ]
}

/// Network topology stencil pack descriptors.
pub fn stencil_pack_network() -> Vec<StencilDescriptor> {
    vec![
        StencilDescriptor {
            name: "Cloud Gateway",
            category: "Network",
            shape_hint: "start_end",
            default_w: 140.0,
            default_h: 58.0,
            fill: ColorRgba::rgb(224, 242, 254),
            layer: "Edge",
        },
        StencilDescriptor {
            name: "Firewall",
            category: "Network",
            shape_hint: "decision",
            default_w: 112.0,
            default_h: 72.0,
            fill: ColorRgba::rgb(255, 228, 230),
            layer: "Security",
        },
        StencilDescriptor {
            name: "Load Balancer",
            category: "Network",
            shape_hint: "process",
            default_w: 140.0,
            default_h: 56.0,
            fill: ColorRgba::rgb(254, 243, 199),
            layer: "Edge",
        },
        StencilDescriptor {
            name: "Core Router",
            category: "Network",
            shape_hint: "process",
            default_w: 128.0,
            default_h: 56.0,
            fill: ColorRgba::rgb(237, 233, 254),
            layer: "Core",
        },
        StencilDescriptor {
            name: "L2/L3 Switch",
            category: "Network",
            shape_hint: "process",
            default_w: 128.0,
            default_h: 48.0,
            fill: ColorRgba::rgb(241, 245, 249),
            layer: "Access",
        },
        StencilDescriptor {
            name: "App Server",
            category: "Network",
            shape_hint: "process",
            default_w: 132.0,
            default_h: 62.0,
            fill: ColorRgba::WHITE,
            layer: "Compute",
        },
        StencilDescriptor {
            name: "Database Cluster",
            category: "Network",
            shape_hint: "database",
            default_w: 136.0,
            default_h: 68.0,
            fill: ColorRgba::rgb(220, 252, 231),
            layer: "Data",
        },
        StencilDescriptor {
            name: "Workstation",
            category: "Network",
            shape_hint: "actor",
            default_w: 84.0,
            default_h: 88.0,
            fill: ColorRgba::rgb(241, 245, 249),
            layer: "Clients",
        },
    ]
}

/// Parsed SVG `<path d="...">` command normalized to absolute coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SvgPathCommand {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    CubicTo {
        c1: (f32, f32),
        c2: (f32, f32),
        to: (f32, f32),
    },
    QuadTo {
        ctrl: (f32, f32),
        to: (f32, f32),
    },
    Close,
}

enum PathToken {
    Cmd(char),
    Num(f32),
}

fn tokenize_svg_path(d: &str) -> Vec<PathToken> {
    let bytes = d.as_bytes();
    let mut i = 0;
    let mut tokens = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() || b == b',' {
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() {
            tokens.push(PathToken::Cmd(b as char));
            i += 1;
            continue;
        }
        let start = i;
        if b == b'-' || b == b'+' {
            i += 1;
        }
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
            i += 1;
            if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i > start {
            if let Ok(val) = d[start..i].parse::<f32>() {
                tokens.push(PathToken::Num(val));
            }
        } else {
            i += 1;
        }
    }
    tokens
}

/// Parses an SVG `<path d="...">` attribute supporting `M/m`, `L/l`, `H/h`, `V/v`,
/// `C/c`, `Q/q`, and `Z/z` commands into normalized absolute commands.
pub fn parse_svg_path_curves(d: &str) -> Vec<SvgPathCommand> {
    let tokens = tokenize_svg_path(d);
    let mut cmds = Vec::new();
    let mut i = 0;
    let mut active_cmd: Option<char> = None;
    let mut cur = (0.0f32, 0.0f32);
    let mut start = (0.0f32, 0.0f32);

    let take_num = |idx: &mut usize| -> Option<f32> {
        match tokens.get(*idx) {
            Some(PathToken::Num(v)) => {
                *idx += 1;
                Some(*v)
            }
            _ => None,
        }
    };

    while i < tokens.len() {
        if let PathToken::Cmd(c) = tokens[i] {
            active_cmd = Some(c);
            i += 1;
        }
        let Some(cmd) = active_cmd else {
            break;
        };
        match cmd {
            'M' | 'm' => {
                if let (Some(x), Some(y)) = (take_num(&mut i), take_num(&mut i)) {
                    let pt = if cmd == 'm' {
                        (cur.0 + x, cur.1 + y)
                    } else {
                        (x, y)
                    };
                    cmds.push(SvgPathCommand::MoveTo(pt.0, pt.1));
                    cur = pt;
                    start = pt;
                    // Per SVG spec, subsequent coordinate pairs after M/m are implicit L/l.
                    active_cmd = Some(if cmd == 'm' { 'l' } else { 'L' });
                } else {
                    break;
                }
            }
            'L' | 'l' => {
                if let (Some(x), Some(y)) = (take_num(&mut i), take_num(&mut i)) {
                    let pt = if cmd == 'l' {
                        (cur.0 + x, cur.1 + y)
                    } else {
                        (x, y)
                    };
                    cmds.push(SvgPathCommand::LineTo(pt.0, pt.1));
                    cur = pt;
                } else {
                    break;
                }
            }
            'H' | 'h' => {
                if let Some(x) = take_num(&mut i) {
                    let nx = if cmd == 'h' { cur.0 + x } else { x };
                    cur = (nx, cur.1);
                    cmds.push(SvgPathCommand::LineTo(cur.0, cur.1));
                } else {
                    break;
                }
            }
            'V' | 'v' => {
                if let Some(y) = take_num(&mut i) {
                    let ny = if cmd == 'v' { cur.1 + y } else { y };
                    cur = (cur.0, ny);
                    cmds.push(SvgPathCommand::LineTo(cur.0, cur.1));
                } else {
                    break;
                }
            }
            'C' | 'c' => {
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    take_num(&mut i),
                    take_num(&mut i),
                    take_num(&mut i),
                    take_num(&mut i),
                    take_num(&mut i),
                    take_num(&mut i),
                ) else {
                    break;
                };
                let (c1, c2, to) = if cmd == 'c' {
                    (
                        (cur.0 + x1, cur.1 + y1),
                        (cur.0 + x2, cur.1 + y2),
                        (cur.0 + x, cur.1 + y),
                    )
                } else {
                    ((x1, y1), (x2, y2), (x, y))
                };
                cmds.push(SvgPathCommand::CubicTo { c1, c2, to });
                cur = to;
            }
            'Q' | 'q' => {
                let (Some(x1), Some(y1), Some(x), Some(y)) = (
                    take_num(&mut i),
                    take_num(&mut i),
                    take_num(&mut i),
                    take_num(&mut i),
                ) else {
                    break;
                };
                let (ctrl, to) = if cmd == 'q' {
                    ((cur.0 + x1, cur.1 + y1), (cur.0 + x, cur.1 + y))
                } else {
                    ((x1, y1), (x, y))
                };
                cmds.push(SvgPathCommand::QuadTo { ctrl, to });
                cur = to;
            }
            'Z' | 'z' => {
                cmds.push(SvgPathCommand::Close);
                cur = start;
                active_cmd = None;
            }
            _ => {
                active_cmd = None;
            }
        }
    }
    cmds
}

/// Samples parsed SVG path commands into polylines (one `Vec` per subpath).
pub fn flatten_svg_path(cmds: &[SvgPathCommand], steps_per_curve: usize) -> Vec<Vec<(f32, f32)>> {
    let steps = steps_per_curve.max(1);
    let mut subpaths = Vec::new();
    let mut cur_path: Vec<(f32, f32)> = Vec::new();
    let mut cur = (0.0f32, 0.0f32);
    for &cmd in cmds {
        match cmd {
            SvgPathCommand::MoveTo(x, y) => {
                if !cur_path.is_empty() {
                    subpaths.push(std::mem::take(&mut cur_path));
                }
                cur = (x, y);
                cur_path.push(cur);
            }
            SvgPathCommand::LineTo(x, y) => {
                cur = (x, y);
                cur_path.push(cur);
            }
            SvgPathCommand::CubicTo { c1, c2, to } => {
                let p0 = cur;
                for s in 1..=steps {
                    let t = s as f32 / steps as f32;
                    let mt = 1.0 - t;
                    let x = mt * mt * mt * p0.0
                        + 3.0 * mt * mt * t * c1.0
                        + 3.0 * mt * t * t * c2.0
                        + t * t * t * to.0;
                    let y = mt * mt * mt * p0.1
                        + 3.0 * mt * mt * t * c1.1
                        + 3.0 * mt * t * t * c2.1
                        + t * t * t * to.1;
                    cur_path.push((x, y));
                }
                cur = to;
            }
            SvgPathCommand::QuadTo { ctrl, to } => {
                let p0 = cur;
                for s in 1..=steps {
                    let t = s as f32 / steps as f32;
                    let mt = 1.0 - t;
                    let x = mt * mt * p0.0 + 2.0 * mt * t * ctrl.0 + t * t * to.0;
                    let y = mt * mt * p0.1 + 2.0 * mt * t * ctrl.1 + t * t * to.1;
                    cur_path.push((x, y));
                }
                cur = to;
            }
            SvgPathCommand::Close => {
                if let Some(&first) = cur_path.first() {
                    cur_path.push(first);
                    cur = first;
                }
                if !cur_path.is_empty() {
                    subpaths.push(std::mem::take(&mut cur_path));
                }
            }
        }
    }
    if !cur_path.is_empty() {
        subpaths.push(cur_path);
    }
    subpaths
}

/// Standard IEEE CRC-32 used by PNG chunks.
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Adler-32 checksum used by the zlib trailer inside PNG `IDAT` streams.
pub fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}

/// Wraps raw bytes in a valid zlib stream using uncompressed DEFLATE stored blocks (`BTYPE=00`).
pub fn zlib_store_compress(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 16);
    // zlib header: CMF=0x78 (deflate, 32K window), FLG=0x01 (FCHECK makes header % 31 == 0)
    out.push(0x78);
    out.push(0x01);

    let max_block = 65_535usize;
    if raw.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    } else {
        let mut offset = 0usize;
        while offset < raw.len() {
            let remaining = raw.len() - offset;
            let len = remaining.min(max_block);
            let is_final = offset + len == raw.len();
            out.push(u8::from(is_final)); // BFINAL | BTYPE=00
            let len16 = len as u16;
            let nlen16 = !len16;
            out.extend_from_slice(&len16.to_le_bytes());
            out.extend_from_slice(&nlen16.to_le_bytes());
            out.extend_from_slice(&raw[offset..offset + len]);
            offset += len;
        }
    }

    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(&chunk_type);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc_input);
    out.extend_from_slice(&crc32_ieee(&crc_input).to_be_bytes());
}

/// Encodes an RGBA8 image buffer into a valid PNG byte stream (pure Rust, zero dependencies).
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("PNG dimensions must be positive".into());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "PNG dimensions overflow".to_string())?;
    if rgba.len() != expected {
        return Err(format!(
            "Expected {expected} RGBA bytes for {width}x{height}, got {}",
            rgba.len()
        ));
    }

    let stride = (width as usize) * 4;
    let mut scanlines = Vec::with_capacity((stride + 1) * height as usize);
    for y in 0..height as usize {
        scanlines.push(0u8); // Filter type 0 (None)
        let row_start = y * stride;
        scanlines.extend_from_slice(&rgba[row_start..row_start + stride]);
    }

    let idat_payload = zlib_store_compress(&scanlines);

    let mut png = Vec::with_capacity(idat_payload.len() + 64);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]); // PNG signature

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // color type RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    push_png_chunk(&mut png, *b"IHDR", &ihdr);
    push_png_chunk(&mut png, *b"IDAT", &idat_payload);
    push_png_chunk(&mut png, *b"IEND", &[]);
    Ok(png)
}

/// Software RGBA rasterizer that renders filled rectangles with 1px borders and encodes to PNG.
pub fn export_diagram_png_bytes(
    width: u32,
    height: u32,
    bg: ColorRgba,
    nodes: &[(Rect2D, ColorRgba, ColorRgba)],
) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("Canvas dimensions must be positive".into());
    }
    let px_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "Canvas dimensions overflow".to_string())?;
    let mut buf = vec![0u8; px_count * 4];
    for px in buf.chunks_exact_mut(4) {
        px[0] = bg.r;
        px[1] = bg.g;
        px[2] = bg.b;
        px[3] = bg.a;
    }

    let w_i = width as i32;
    let h_i = height as i32;
    for &(rect, fill, border) in nodes {
        let x0 = rect.x.floor() as i32;
        let y0 = rect.y.floor() as i32;
        let x1 = rect.right().ceil() as i32;
        let y1 = rect.bottom().ceil() as i32;
        let cx0 = x0.max(0);
        let cy0 = y0.max(0);
        let cx1 = x1.min(w_i);
        let cy1 = y1.min(h_i);
        for y in cy0..cy1 {
            for x in cx0..cx1 {
                let on_border = x == x0 || x == x1 - 1 || y == y0 || y == y1 - 1;
                let c = if on_border { border } else { fill };
                let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
                buf[idx] = c.r;
                buf[idx + 1] = c.g;
                buf[idx + 2] = c.b;
                buf[idx + 3] = c.a;
            }
        }
    }

    encode_rgba_png(width, height, &buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_rects_exact_edges_and_centers() {
        let mut items = vec![
            (1, Rect2D::new(10.0, 20.0, 40.0, 30.0)),
            (2, Rect2D::new(70.0, 60.0, 60.0, 50.0)),
            (3, Rect2D::new(30.0, 100.0, 20.0, 20.0)),
        ];
        align_rects(&mut items, FlowAlignMode::Left);
        assert!(items.iter().all(|(_, r)| (r.x - 10.0).abs() < 1e-4));

        align_rects(&mut items, FlowAlignMode::Right);
        // Max right edge after Left align is 10 + 60 = 70
        assert!(items.iter().all(|(_, r)| (r.right() - 70.0).abs() < 1e-4));

        align_rects(&mut items, FlowAlignMode::CenterY);
        // Vertical bounds: [20, 120] => center 70
        assert!(items.iter().all(|(_, r)| (r.cy() - 70.0).abs() < 1e-4));
    }

    #[test]
    fn distribute_rects_even_horizontal_and_vertical_gaps() {
        let mut items = vec![
            (1, Rect2D::new(0.0, 0.0, 20.0, 10.0)),
            (2, Rect2D::new(25.0, 5.0, 20.0, 10.0)),
            (3, Rect2D::new(100.0, 90.0, 20.0, 10.0)),
        ];
        distribute_rects(&mut items, FlowDistributeMode::Horizontal);
        // Total span 0..120, total width 60, two gaps => 30 each
        assert!((items[0].1.x - 0.0).abs() < 1e-4);
        assert!((items[1].1.x - 50.0).abs() < 1e-4);
        assert!((items[2].1.x - 100.0).abs() < 1e-4);

        distribute_rects(&mut items, FlowDistributeMode::Vertical);
        // Total span 0..100, total height 30, two gaps => 35 each
        assert!((items[0].1.y - 0.0).abs() < 1e-4);
        assert!((items[1].1.y - 45.0).abs() < 1e-4);
        assert!((items[2].1.y - 90.0).abs() < 1e-4);
    }

    #[test]
    fn grouping_expands_selection_and_dissolves_singleton() {
        let mut gm = GroupMap::new();
        assert!(gm.create_group(&[1]).is_none());
        let gid = gm.create_group(&[10, 20]).expect("group created");
        assert_eq!(gm.group_of(10), Some(gid));
        assert_eq!(gm.expand_selection(&[10, 99]), vec![10, 20, 99]);

        // Removing one member leaves a singleton, which auto-dissolves the group.
        gm.remove_node(10);
        assert_eq!(gm.group_of(20), None);
        assert!(gm.members_of(gid).is_empty());

        let gid2 = gm.create_group(&[1, 2, 3]).unwrap();
        assert_eq!(gm.ungroup(gid2), Some(vec![1, 2, 3]));
        assert_eq!(gm.group_of(2), None);
    }

    #[test]
    fn z_order_reordering_operations() {
        let mut z = vec![1, 2, 3, 4];
        assert!(reorder_z_index(&mut z, 1, ZOrderAction::BringToFront));
        assert_eq!(z, vec![2, 3, 4, 1]);
        assert!(reorder_z_index(&mut z, 1, ZOrderAction::SendToBack));
        assert_eq!(z, vec![1, 2, 3, 4]);
        assert!(reorder_z_index(&mut z, 2, ZOrderAction::BringForward));
        assert_eq!(z, vec![1, 3, 2, 4]);
        assert!(reorder_z_index(&mut z, 2, ZOrderAction::SendBackward));
        assert_eq!(z, vec![1, 2, 3, 4]);
        assert!(!reorder_z_index(&mut z, 99, ZOrderAction::BringToFront));
    }

    #[test]
    fn orthogonal_router_avoids_blocking_obstacle() {
        let from = (0.0, 100.0);
        let to = (300.0, 100.0);
        let obstacle = Rect2D::new(110.0, 60.0, 80.0, 80.0);
        let pad = 10.0;
        let path = route_orthogonal_avoiding(from, to, &[obstacle], pad);
        assert_eq!(path.first().copied(), Some(from));
        assert_eq!(path.last().copied(), Some(to));
        // Every segment must be strictly orthogonal and clear the padded obstacle.
        let inflated = obstacle.expanded(pad);
        for w in path.windows(2) {
            let ortho = (w[0].0 - w[1].0).abs() < 1e-3 || (w[0].1 - w[1].1).abs() < 1e-3;
            assert!(ortho, "Non-orthogonal segment: {:?} -> {:?}", w[0], w[1]);
            assert!(
                !segment_hits_rect(w[0], w[1], &inflated),
                "Segment {:?} -> {:?} intersects {:?}",
                w[0],
                w[1],
                inflated
            );
        }
    }

    #[test]
    fn spatial_grid_500_node_viewport_and_hit_test() {
        let mut grid = SpatialGrid::new(64.0);
        for i in 0..500u64 {
            let col = (i % 25) as f32;
            let row = (i / 25) as f32;
            grid.insert(i, Rect2D::new(col * 100.0, row * 80.0, 60.0, 40.0));
        }
        assert_eq!(grid.len(), 500);

        // Node 0 is at (0..60, 0..40)
        assert_eq!(grid.hit_test(30.0, 20.0), vec![0]);
        assert!(grid.hit_test(75.0, 20.0).is_empty());

        // Viewport covers first two columns and first two rows: ids 0, 1, 25, 26
        let visible = grid.query_rect(Rect2D::new(0.0, 0.0, 170.0, 130.0));
        assert_eq!(visible, vec![0, 1, 25, 26]);

        // Update node 0 out of viewport and confirm removal from query
        grid.update(0, Rect2D::new(5000.0, 5000.0, 60.0, 40.0));
        assert_eq!(
            grid.query_rect(Rect2D::new(0.0, 0.0, 170.0, 130.0)),
            vec![1, 25, 26]
        );
        grid.remove(0);
        assert_eq!(grid.len(), 499);
    }

    #[test]
    fn bpmn_and_network_stencil_packs_are_well_formed() {
        let bpmn = stencil_pack_bpmn();
        let net = stencil_pack_network();
        assert!(bpmn.len() >= 6);
        assert!(net.len() >= 6);
        assert!(bpmn.iter().any(|s| s.name == "Exclusive Gateway"));
        assert!(bpmn.iter().any(|s| s.name == "Start Event"));
        assert!(net.iter().any(|s| s.name == "Firewall"));
        assert!(net.iter().any(|s| s.name == "Database Cluster"));
        for s in bpmn.iter().chain(net.iter()) {
            assert!(s.default_w >= 48.0 && s.default_h >= 36.0);
            assert!(!s.layer.is_empty());
        }
    }

    #[test]
    fn svg_path_bezier_parser_handles_abs_and_rel_curves() {
        let d = "M 10,20 C 30,0 70,0 90,20 c 10,20 30,20 40,0 L 150 20 Q 160 40 170 20 Z";
        let cmds = parse_svg_path_curves(d);
        assert_eq!(cmds.len(), 6);
        assert_eq!(cmds[0], SvgPathCommand::MoveTo(10.0, 20.0));
        assert_eq!(
            cmds[1],
            SvgPathCommand::CubicTo {
                c1: (30.0, 0.0),
                c2: (70.0, 0.0),
                to: (90.0, 20.0),
            }
        );
        // Relative cubic starts at (90, 20)
        assert_eq!(
            cmds[2],
            SvgPathCommand::CubicTo {
                c1: (100.0, 40.0),
                c2: (120.0, 40.0),
                to: (130.0, 20.0),
            }
        );
        assert_eq!(cmds[3], SvgPathCommand::LineTo(150.0, 20.0));
        assert_eq!(
            cmds[4],
            SvgPathCommand::QuadTo {
                ctrl: (160.0, 40.0),
                to: (170.0, 20.0),
            }
        );
        assert_eq!(cmds[5], SvgPathCommand::Close);

        let subpaths = flatten_svg_path(&cmds, 8);
        assert_eq!(subpaths.len(), 1);
        assert!(subpaths[0].len() > 20);
        assert_eq!(subpaths[0].first(), subpaths[0].last());
    }

    #[test]
    fn png_encoder_produces_valid_signature_and_chunk_crcs() {
        let nodes = vec![
            (
                Rect2D::new(2.0, 2.0, 8.0, 6.0),
                ColorRgba::rgb(224, 242, 254),
                ColorRgba::rgb(2, 132, 199),
            ),
            (
                Rect2D::new(6.0, 5.0, 8.0, 6.0),
                ColorRgba::rgb(254, 243, 199),
                ColorRgba::rgb(217, 119, 6),
            ),
        ];
        let png = export_diagram_png_bytes(16, 12, ColorRgba::WHITE, &nodes).expect("valid png");
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);

        let mut offset = 8usize;
        let mut chunk_names = Vec::new();
        while offset + 8 <= png.len() {
            let len = u32::from_be_bytes(png[offset..offset + 4].try_into().unwrap()) as usize;
            let ctype = &png[offset + 4..offset + 8];
            let data = &png[offset + 8..offset + 8 + len];
            let stored_crc =
                u32::from_be_bytes(png[offset + 8 + len..offset + 12 + len].try_into().unwrap());
            let mut crc_buf = Vec::with_capacity(4 + len);
            crc_buf.extend_from_slice(ctype);
            crc_buf.extend_from_slice(data);
            assert_eq!(
                crc32_ieee(&crc_buf),
                stored_crc,
                "CRC mismatch in {:?}",
                std::str::from_utf8(ctype)
            );
            chunk_names.push(ctype.to_vec());
            if ctype == b"IHDR" {
                assert_eq!(u32::from_be_bytes(data[0..4].try_into().unwrap()), 16);
                assert_eq!(u32::from_be_bytes(data[4..8].try_into().unwrap()), 12);
                assert_eq!(data[8], 8); // bit depth
                assert_eq!(data[9], 6); // RGBA
            }
            offset += 12 + len;
        }
        assert_eq!(
            chunk_names,
            vec![b"IHDR".to_vec(), b"IDAT".to_vec(), b"IEND".to_vec()]
        );
        assert_eq!(offset, png.len());
    }

    #[test]
    fn png_encoder_rejects_invalid_inputs() {
        assert!(encode_rgba_png(0, 10, &[]).is_err());
        assert!(encode_rgba_png(4, 4, &[0u8; 10]).is_err());
    }
}
